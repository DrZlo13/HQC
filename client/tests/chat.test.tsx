// @vitest-environment happy-dom
// T26: the chat screen — the header (state pill, worker, path, model and cost of the
// session, "Stop", "More"), the composer in one row, the VS Code strip in its place, the
// request's hotkeys through the chat, and the phone's bottom sheet with the text answer.

import { afterEach, describe, expect, it, vi } from 'vitest';
import { options, render } from 'preact';
import { act } from 'preact/test-utils';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { Api, ApiError, type SessionPatch } from '../src/api';
import type { AppState } from '../src/app';
import {
  parseEvent,
  type HqcEvent,
  type OpenRequest,
  type EventOf,
  type SessionInfo,
  type SessionState,
  type SlashCommand,
  type SubagentHistory,
} from '../src/proto';
import { ALLOW_ALL_CONFIRM, AUTO_CONFIRM, formatCost, formatDay, formatTokens, modelName, shownModel } from '../src/ui/labels';
import { limitNotice, noticeStep } from '../src/ui/limits';
import { Timeline } from '../src/timeline';
import type { SessionSubscriber } from '../src/ws';
import { Chat, Composer, matchCommands, withQuote } from '../src/ui/Chat';
import { FeedBlocks } from '../src/ui/cards';
import { firstSentences } from '../src/ui/selection';
import { LiveSubagents } from '../src/ui/LiveSubagents';
import { WEB_SEARCHES } from '../src/websearch';
import { renderChat, setupChat, type ChatSetupOptions } from './chat-harness';

const WIRE = join(import.meta.dirname, '../../crates/hqc-proto/examples/wire');
const ev = (name: string, seq: number, patch: (e: any) => void = () => {}): HqcEvent => {
  const e = JSON.parse(readFileSync(join(WIRE, `${name}.json`), 'utf8'));
  e.seq = seq;
  e.session_id = 's1';
  patch(e);
  return parseEvent(e);
};

let root: HTMLElement;
afterEach(() => {
  if (root) render(null, root);
  document.body.innerHTML = '';
  // Drafts stay on the device (`hqc.drafts`), from one test to the next too.
  localStorage.clear();
});

/** The Copy button, not the other buttons of the strip, which have the class too. */
const COPY = '.btn-copy:not(.btn-to-quick):not(.btn-fork)';

const HISTORY = [
  ev('event.user.message', 1, (e) => (e.payload.artifact_ids = [])),
  ev('event.agent.message', 2),
  ev('event.usage', 3, (e) => (e.payload = { input_tokens: 2, output_tokens: 555, cost_usd: 0.05, model: 'claude-opus-5-5' })),
  ev('event.user.message', 4, (e) => ((e.event_id = '0199f3a2-7c10-7000-8000-0000000001c4'), (e.payload.artifact_ids = []))),
  ev('event.tool.call', 5, (e) => (e.payload.args_preview = '{"command":"ls /"}')),
  ev('event.approval.request', 6, (e) => {
    e.ts = new Date(Date.now() - 42_000).toISOString();
    e.payload.description = 'List root directory\nls /';
    delete e.payload.expires_at;
  }),
  ev('event.usage', 7, (e) => (e.payload = { input_tokens: 1, output_tokens: 2, cost_usd: 0.02 })),
];

/** The open chat's subscription: what the hub sends it over the socket. */
let subscriber: SessionSubscriber | undefined;

/** The chat harness with this file's history by default, its subscription kept in `subscriber`. */
function setup(state: SessionState, opts: ChatSetupOptions = {}) {
  return setupChat(state, { ...opts, history: opts.history ?? HISTORY }, (sub) => (subscriber = sub));
}

async function mount(app: AppState, phone = false) {
  root = document.createElement('div');
  document.body.appendChild(root);
  await renderChat(app, root, { phone });
}

const $ = (sel: string) => root.querySelector<HTMLElement>(sel);
const button = (text: string) => [...root.querySelectorAll<HTMLButtonElement>('button')].find((b) => b.textContent?.trim() === text);

// T38: the session's permission mode in the header, a pill whose menu switches it.
describe('permission mode', () => {
  const mark = () => ({ auto: $('.perm-auto')?.textContent, ask: $('.perm-ask')?.textContent });
  /** The mode pill pressed: the switch's buttons over the menu's items. */
  const menu = async () => {
    await act(async () => $('.btn-mode-pill')!.click());
    return [...root.querySelectorAll<HTMLButtonElement>('.ctx-menu .mode-switch button')];
  };
  const pressed = () => [...root.querySelectorAll('.ctx-menu .mode-switch [aria-pressed="true"]')].map((b) => b.textContent);

  it('marks Auto, shows Ask, and what the worker runs over what was asked', async () => {
    let { app } = setup('idle', { permission_mode: 'auto', effective_permission_mode: 'auto' });
    await mount(app);
    expect(mark()).toEqual({ auto: 'Auto', ask: undefined });
    expect($('.perm-auto')!.getAttribute('title')).toContain('deny list');
    render(null, root);

    // Asked for auto, the worker runs ask (allow_auto = false, or not started again yet).
    ({ app } = setup('idle', { permission_mode: 'auto', effective_permission_mode: 'ask' }));
    await mount(app);
    expect(mark()).toEqual({ auto: undefined, ask: 'Ask (Auto asked)' });
    render(null, root);

    ({ app } = setup('idle', { effective_permission_mode: 'ask' }));
    await mount(app);
    expect(mark()).toEqual({ auto: undefined, ask: 'Ask' });
    render(null, root);

    // Nothing known yet: no mark.
    ({ app } = setup('idle'));
    await mount(app);
    expect(mark()).toEqual({ auto: undefined, ask: undefined });
  });

  it('offers no Auto on a session on a model provider, and says why it runs Ask (#194)', async () => {
    const provider = { id: 'p1', label: 'Qwen (local)' };
    const { app, api } = setup('idle', { permission_mode: 'auto', effective_permission_mode: 'ask', provider });
    await mount(app);
    expect(mark().ask).toBe('Ask (Auto asked)');
    expect($('.perm-ask')!.getAttribute('title')).toContain('safety check runs on Anthropic');
    render(null, root);
    const s = setup('idle', { effective_permission_mode: 'ask', provider });
    await mount(s.app);
    const items = await menu();
    const auto = items.find((b) => b.textContent === 'Auto')!;
    expect(auto.disabled).toBe(true);
    expect(auto.title).toContain('does not work on a model provider');
    expect(items.find((b) => b.textContent === 'Allow all')!.disabled).toBe(false);
    expect(api.patchSession).not.toHaveBeenCalled();
  });

  it("says what a mode means in the session's runtime: Claude Code, Codex, an ACP agent", async () => {
    const confirm = vi.fn((_line: string) => false);
    vi.stubGlobal('confirm', confirm);
    try {
      for (const [extra, says, not] of [
        [{}, "Claude Code's classifier", 'sandbox'],
        [{ runtime: 'codex' }, 'Codex', 'classifier'],
        [{ runtime: 'acp', acp_agent: 'agy' }, "agent's own auto mode", 'Claude'],
      ] as const) {
        if (root) render(null, root);
        document.body.innerHTML = '';
        const { app } = setup('idle', { effective_permission_mode: 'auto', ...extra });
        await mount(app);
        expect($('.perm-auto')!.getAttribute('title')).toContain(says);
        expect($('.perm-auto')!.getAttribute('title')).not.toContain(not);
        const items = await menu();
        expect(items.find((b) => b.textContent === 'Auto')!.title).toContain(says);
        const all = items.find((b) => b.textContent === 'Allow all')!;
        await act(async () => all.click());
        const line = confirm.mock.calls.at(-1)![0];
        expect(line.startsWith('Switch to Allow all?')).toBe(true);
        if ('runtime' in extra) expect(line).not.toContain('Claude');
        else expect(line).toBe(ALLOW_ALL_CONFIRM);
      }
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it('switches to Auto after a one-line confirmation and back to Ask without one', async () => {
    const { app, api } = setup('idle', { effective_permission_mode: 'ask' });
    await mount(app);
    const confirm = vi.fn(() => false);
    vi.stubGlobal('confirm', confirm);
    try {
      let items = await menu();
      expect(items.map((b) => b.textContent)).toEqual(['Ask', 'Auto', 'Allow all', 'Approver…']);
      expect(pressed()).toEqual(['Ask']);
      await act(async () => items.find((b) => b.textContent === 'Auto')!.click());
      expect(confirm).toHaveBeenCalledWith(AUTO_CONFIRM);
      expect(AUTO_CONFIRM).toContain("deny list is the only limit");
      expect(AUTO_CONFIRM.includes('\n')).toBe(false);
      expect(api.patchSession).not.toHaveBeenCalled();
      expect($('.ctx-menu')).toBeNull();

      confirm.mockReturnValue(true);
      items = await menu();
      await act(async () => {
        items.find((b) => b.textContent === 'Auto')!.click();
        await new Promise((r) => setTimeout(r, 10));
      });
      expect(api.patchSession).toHaveBeenCalledWith('s1', { permission_mode: 'auto' });
      expect(mark().auto).toBe('Auto');

      confirm.mockClear();
      items = await menu();
      expect(pressed()).toEqual(['Auto']);
      await act(async () => {
        items.find((b) => b.textContent === 'Ask')!.click();
        await new Promise((r) => setTimeout(r, 10));
      });
      expect(confirm).not.toHaveBeenCalled();
      expect(api.patchSession).toHaveBeenLastCalledWith('s1', { permission_mode: 'ask' });
      expect(mark()).toEqual({ auto: undefined, ask: 'Ask' });
    } finally {
      vi.unstubAllGlobals();
    }
  });

  // SPEC 0.129: Allow all stands out like Auto; asked but not run yet it says so.
  it('marks Allow all and what the worker runs below it', async () => {
    const all = () => $('.perm-allow-all')?.textContent;
    let { app } = setup('idle', { permission_mode: 'allow_all', effective_permission_mode: 'allow_all' });
    await mount(app);
    expect(all()).toBe('Allow all');
    expect(mark()).toEqual({ auto: undefined, ask: undefined });
    expect($('.perm-allow-all')!.getAttribute('title')).toContain('deny list');
    render(null, root);

    ({ app } = setup('idle', { permission_mode: 'allow_all', effective_permission_mode: 'auto' }));
    await mount(app);
    expect(mark()).toEqual({ auto: 'Auto (Allow all asked)', ask: undefined });
    render(null, root);

    ({ app } = setup('idle', { permission_mode: 'allow_all', effective_permission_mode: 'ask' }));
    await mount(app);
    expect(mark()).toEqual({ auto: undefined, ask: 'Ask (Allow all asked)' });
  });

  it('switches to Allow all after its own one-line confirmation', async () => {
    const { app, api } = setup('idle', { permission_mode: 'auto', effective_permission_mode: 'auto' });
    await mount(app);
    const confirm = vi.fn(() => false);
    vi.stubGlobal('confirm', confirm);
    try {
      let items = await menu();
      expect(pressed()).toEqual(['Auto']);
      await act(async () => items.find((b) => b.textContent === 'Allow all')!.click());
      expect(confirm).toHaveBeenCalledWith(ALLOW_ALL_CONFIRM);
      expect(ALLOW_ALL_CONFIRM.includes('\n')).toBe(false);
      expect(api.patchSession).not.toHaveBeenCalled();

      confirm.mockReturnValue(true);
      items = await menu();
      await act(async () => {
        items.find((b) => b.textContent === 'Allow all')!.click();
        await new Promise((r) => setTimeout(r, 10));
      });
      expect(api.patchSession).toHaveBeenCalledWith('s1', { permission_mode: 'allow_all' });
      expect($('.perm-allow-all')!.textContent).toBe('Allow all');
      await menu();
      expect(pressed()).toEqual(['Allow all']);
      // The pressed one only closes the menu.
      confirm.mockClear();
      await act(async () => root.querySelector<HTMLButtonElement>('.ctx-menu .btn-mode-allow_all')!.click());
      expect($('.ctx-menu')).toBeNull();
      expect(confirm).not.toHaveBeenCalled();
      expect(api.patchSession).toHaveBeenCalledTimes(1);
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it('follows the mode a summary brings', async () => {
    const { app } = setup('idle', { permission_mode: 'auto', effective_permission_mode: 'ask' });
    await mount(app);
    const s = app.sessions.get('s1')!;
    await act(async () =>
      app.mergeSummary([
        {
          session_id: 's1',
          project_id: 'p1',
          title: s.title,
          state: 'idle',
          queue_len: 0,
          unread: 0,
          last_seq: 7,
          last_read_seq: 7,
          permission_mode: 'auto',
          effective_permission_mode: 'auto',
        },
      ]),
    );
    expect(mark().auto).toBe('Auto');
  });

  it('is a round pill with a chevron that opens its menu under it; with no mode known it says Default; archived, the mark alone', async () => {
    let { app } = setup('idle', { permission_mode: 'auto', effective_permission_mode: 'auto' });
    await mount(app);
    const pill = $('.chat-meta button.btn-mode-pill')!;
    expect(pill.classList.contains('perm-auto')).toBe(true);
    expect(pill.classList.contains('pill')).toBe(false);
    expect(pill.getAttribute('aria-label')).toBe('Permission mode: Auto');
    expect(pill.getAttribute('aria-haspopup')).toBe('menu');
    expect(pill.querySelector('svg')).not.toBeNull();
    await act(async () => pill.click());
    expect($('.ctx-menu')!.getAttribute('aria-label')).toBe('Permission mode');
    expect(pill.getAttribute('aria-expanded')).toBe('true');
    // The switch stands over the items, the session's own mode pressed and focused.
    expect($('.ctx-menu > .menu-top .mode-switch')).not.toBeNull();
    expect(document.activeElement).toBe($('.ctx-menu .btn-mode-auto'));
    await act(async () => pill.click());
    expect($('.ctx-menu')).toBeNull();
    render(null, root);

    ({ app } = setup('idle'));
    await mount(app);
    expect($('.btn-mode-pill')!.textContent).toBe('Default');
    await act(async () => $('.btn-mode-pill')!.click());
    expect(root.querySelectorAll('.ctx-menu .mode-switch [aria-pressed="true"]')).toHaveLength(0);
    render(null, root);

    ({ app } = setup('idle', { permission_mode: 'auto', effective_permission_mode: 'auto' }));
    app.sessions.set('s1', { ...app.sessions.get('s1')!, archived: true, state: 'archived' });
    await mount(app);
    expect($('button.btn-mode-pill')).toBeNull();
    expect($('span.btn-mode-pill.perm-auto')!.textContent).toBe('Auto');
    expect($('span.btn-mode-pill svg')).toBeNull();
  });
});

// The session's model in the header's model pill: a pick PATCHes at once, a typed name on
// Enter; `null` goes back to the runtime's default.
describe('model', () => {
  const open = () => act(async () => $('.btn-model-pill')!.click());
  /** The menu's own items, not its flyout's. */
  const items = () => [...root.querySelector('.ctx-menu')!.querySelectorAll<HTMLElement>(':scope > .menu-item')];
  const labels = () => items().map((i) => i.querySelector('.menu-label')!.textContent);
  const item = (sel: string) => root.querySelector<HTMLButtonElement>(`.ctx-menu ${sel}`)!;
  const pick = (sel: string) =>
    act(async () => {
      item(sel).click();
      await new Promise((r) => setTimeout(r, 10));
    });
  /** The mouse on a family: its versions in a flyout. */
  const hover = (sel: string) => act(async () => void item(sel).dispatchEvent(new MouseEvent('mouseenter')));
  const flyout = () => [...root.querySelectorAll('.ctx-flyout .menu-item')].map((i) => i.querySelector('.menu-label')!.textContent);
  const name = () => root.querySelector<HTMLInputElement>('.ctx-menu input[name=model_name]');
  const type = (value: string) =>
    act(async () => {
      name()!.value = value;
      name()!.dispatchEvent(new Event('input', { bubbles: true }));
      name()!.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }));
      await new Promise((r) => setTimeout(r, 10));
    });

  it('switches the model from its pill: a family picks its alias, a version from its submenu, another name on Enter, the default as null', async () => {
    const { app, api } = setup('running');
    await mount(app);
    // The model of the last turn, as the header named it.
    const pill = $('.chat-meta button.btn-model-pill')!;
    expect(pill.textContent).toBe('Opus 5.5');
    expect(pill.getAttribute('aria-label')).toBe('Model: Opus 5.5');
    expect(pill.classList.contains('pill')).toBe(false);
    await open();
    expect($('.ctx-menu')!.getAttribute('aria-label')).toBe('Model');
    // A family each, its versions in its submenu; no flat list of versions.
    expect(labels()).toEqual(["Claude Code's default", 'Opus', 'Sonnet', 'Haiku', 'Fable', 'Another model…']);
    expect(item('.btn-model-default').getAttribute('aria-checked')).toBe('true');
    expect($('.ctx-menu .btn-model-claude-opus-4-8')).toBeNull();
    await hover('.btn-model-sonnet');
    expect(flyout()).toEqual(['Sonnet 5.6', 'Sonnet 5.5', 'Sonnet 5', 'Sonnet 4.6']);
    await pick('.btn-model-sonnet');
    expect(api.patchSession).toHaveBeenLastCalledWith('s1', { model: 'sonnet' });
    expect(app.sessions.get('s1')!.model).toBe('sonnet');
    expect($('.ctx-menu')).toBeNull();
    expect($('.btn-model-pill')!.textContent).toBe('Sonnet');

    await open();
    await hover('.btn-model-opus');
    expect(flyout()).toEqual(['Opus 5.6', 'Opus 5.5', 'Opus 5', 'Opus 4.8', 'Opus 4.7', 'Opus 4.6']);
    await pick('.btn-model-claude-opus-4-8');
    expect(api.patchSession).toHaveBeenLastCalledWith('s1', { model: 'claude-opus-4-8' });
    expect($('.btn-model-pill')!.textContent).toBe('Opus 4.8');

    await open();
    await pick('.btn-model-custom');
    expect(api.patchSession).toHaveBeenCalledTimes(2);
    // An empty name does nothing; one typed goes on Enter, trimmed.
    await type('  ');
    expect(api.patchSession).toHaveBeenCalledTimes(2);
    expect(name()).not.toBeNull();
    await type(' claude-opus-4-1 ');
    expect(api.patchSession).toHaveBeenLastCalledWith('s1', { model: 'claude-opus-4-1' });
    expect($('.ctx-menu')).toBeNull();

    await open();
    await pick('.btn-model-default');
    expect(api.patchSession).toHaveBeenLastCalledWith('s1', { model: null });
  });

  it('marks the family of the model, with the version on it; another name typed is "Another model…"; the entry the session has only closes the menu, a family checked for a version picks its alias', async () => {
    let { app, api } = setup('idle', { model: 'claude-opus-4-8' });
    await mount(app);
    await open();
    expect(item('.btn-model-opus').getAttribute('aria-checked')).toBe('true');
    expect(item('.btn-model-opus .menu-detail').textContent).toBe('4.8');
    expect(item('.btn-model-sonnet').getAttribute('aria-checked')).toBe('false');
    expect(item('.btn-model-sonnet .menu-detail')).toBeNull();
    await hover('.btn-model-opus');
    expect(item('.ctx-flyout .btn-model-claude-opus-4-8').getAttribute('aria-checked')).toBe('true');
    await pick('.ctx-flyout .btn-model-claude-opus-4-8');
    expect($('.ctx-menu')).toBeNull();
    expect(api.patchSession).not.toHaveBeenCalled();
    // The family itself, checked for its version, is its alias.
    await open();
    await pick('.btn-model-opus');
    expect(api.patchSession).toHaveBeenLastCalledWith('s1', { model: 'opus' });
    render(null, root);

    // The alias checks its family without a version; picked again, it only closes the menu.
    ({ app, api } = setup('idle', { model: 'fable' }));
    await mount(app);
    await open();
    expect(item('.btn-model-fable').getAttribute('aria-checked')).toBe('true');
    expect(item('.btn-model-fable .menu-detail')).toBeNull();
    await pick('.btn-model-fable');
    expect($('.ctx-menu')).toBeNull();
    expect(api.patchSession).not.toHaveBeenCalled();
    render(null, root);

    ({ app } = setup('idle', { model: 'claude-sonnet-4-5' }));
    await mount(app);
    expect($('.btn-model-pill')!.textContent).toBe('Sonnet 4.5');
    await open();
    expect(item('.btn-model-custom').getAttribute('aria-checked')).toBe('true');
    expect(items().filter((i) => i.getAttribute('aria-checked') === 'true')).toHaveLength(1);
    await pick('.btn-model-custom');
    expect(name()!.value).toBe('claude-sonnet-4-5');
  });

  it('lists the user\'s own model names between Fable and "Another model…"; one picked is sent as typed, and a session on it checks it and not "Another model…"', async () => {
    let { app, api } = setup('idle');
    app.me = { ...app.me!, models: ['neon', 'carbon'] };
    await mount(app);
    await open();
    expect(labels()).toEqual(["Claude Code's default", 'Opus', 'Sonnet', 'Haiku', 'Fable', 'neon', 'carbon', 'Another model…']);
    expect(items().filter((i) => i.getAttribute('aria-checked') === 'true').map((i) => i.querySelector('.menu-label')!.textContent)).toEqual(["Claude Code's default"]);
    await pick('.btn-model-listed');
    expect(api.patchSession).toHaveBeenLastCalledWith('s1', { model: 'neon' });
    expect(app.sessions.get('s1')!.model).toBe('neon');
    expect($('.ctx-menu')).toBeNull();

    await open();
    expect(items().filter((i) => i.getAttribute('aria-checked') === 'true').map((i) => i.querySelector('.menu-label')!.textContent)).toEqual(['neon']);
    expect(item('.btn-model-custom').getAttribute('aria-checked')).toBe('false');
    render(null, root);

    // Without the name in the list the same model is a typed one.
    ({ app } = setup('idle', { model: 'neon' }));
    await mount(app);
    await open();
    expect(item('.btn-model-custom').getAttribute('aria-checked')).toBe('true');
    expect($('.ctx-menu .btn-model-listed')).toBeNull();
  });

  it('switches to a provider, after a confirmation, and back to a Claude model', async () => {
    const { app, api } = setup('running');
    app.providers = [
      { id: 'pr1', name: 'qwen-local', label: 'Qwen 3.8 (local)', base_url: 'http://192.168.1.229:8082', model: 'qwen3.8-27b' },
      { id: 'pr2', name: 'zai', label: 'GLM', base_url: 'https://api.z.ai/api/anthropic', model: 'glm-5' },
    ];
    const confirm = vi.fn(() => false);
    vi.stubGlobal('confirm', confirm);
    await mount(app);
    await open();
    // Every provider, under the Claude models (SPEC 0.370).
    expect(labels().slice(-2)).toEqual(['Qwen 3.8 (local)', 'GLM']);
    // Declined: nothing changes.
    await pick('.btn-model-provider');
    expect(confirm).toHaveBeenCalledTimes(1);
    expect(api.patchSession).not.toHaveBeenCalled();
    confirm.mockReturnValue(true);
    await open();
    await pick('.btn-model-provider');
    expect(api.patchSession).toHaveBeenLastCalledWith('s1', { provider_id: 'pr1' });
    expect(app.sessions.get('s1')!.provider?.label).toBe('Qwen 3.8 (local)');
    // The pill names the provider, and the header shows no cost.
    expect($('.btn-model-pill')!.textContent).toBe('Qwen 3.8 (local)');
    expect($('.chat-cost')).toBeNull();
    await open();
    expect(item('.btn-model-provider').getAttribute('aria-checked')).toBe('true');
    expect(item('.btn-model-opus').getAttribute('aria-checked')).toBe('false');
    // A Claude model leaves the provider in the same PATCH.
    await pick('.btn-model-opus');
    expect(api.patchSession).toHaveBeenLastCalledWith('s1', { provider_id: null, model: 'opus' });
    expect(app.sessions.get('s1')!.provider).toBeUndefined();
    vi.unstubAllGlobals();
  });

  it('gives the agent the browser from the mode pill\'s menu after a confirmation and takes it away, only on a worker that gives one', async () => {
    const { app, api } = setup('running', { effective_permission_mode: 'ask' });
    const confirm = vi.fn(() => false);
    vi.stubGlobal('confirm', confirm);
    const modeMenu = () => act(async () => $('.btn-mode-pill')!.click());
    // A worker without `browser`: no item, the switch alone.
    await mount(app);
    await modeMenu();
    expect($('.ctx-menu .mode-switch')).not.toBeNull();
    expect($('.btn-browser')).toBeNull();
    await modeMenu();
    // GET /api/workers: this worker's worker.toml has `browser = true`.
    Object.assign(api, { workers: vi.fn(async () => [{ id: 'wk1', name: 'drzlo-mac', browser: true }]) });
    await act(() => app.loadWorkers());
    await modeMenu();
    expect($('.ctx-menu .btn-browser-on')!.textContent).toBe('Browser: off · Give the browser');
    expect($('.ctx-menu .btn-browser-on')!.getAttribute('title')).toBe('The agent restarts with your Chrome on its worker');
    // Declined: nothing changes.
    await act(async () => $('.btn-browser-on')!.click());
    expect(confirm).toHaveBeenCalledTimes(1);
    expect(String((confirm.mock.calls[0] as unknown[])[0])).toContain('Give the agent your browser?');
    expect(api.patchSession).not.toHaveBeenCalled();
    confirm.mockReturnValue(true);
    await modeMenu();
    await act(async () => $('.btn-browser-on')!.click());
    expect(api.patchSession).toHaveBeenLastCalledWith('s1', { browser: true });
    expect(app.sessions.get('s1')!.browser).toBe(true);
    // The header says the agent has it.
    expect($('.chat-browser')!.textContent).toBe('Browser');
    expect($('.chat-browser')!.getAttribute('title')).toContain('The agent has your Chrome on');
    // And off again.
    await modeMenu();
    expect($('.btn-browser-off')!.textContent).toBe('Browser: on · Turn off');
    await act(async () => $('.btn-browser-off')!.click());
    expect(String((confirm.mock.calls.at(-1) as unknown[])[0])).toBe('The agent restarts without the browser.');
    expect(api.patchSession).toHaveBeenLastCalledWith('s1', { browser: false });
    expect($('.chat-browser')).toBeNull();
    vi.unstubAllGlobals();
  });

  it('the pill names a model switched to since the last turn at once', async () => {
    const { app } = setup('running', { model: 'fable' });
    await mount(app);
    expect($('.btn-model-pill')!.textContent).toBe('Fable');
    expect(shownModel('opus', 'claude-opus-5-5')).toBe('claude-opus-5-5');
    expect(shownModel('claude-fable-5-1', 'claude-fable-5-1')).toBe('claude-fable-5-1');
    expect(shownModel(undefined, 'claude-opus-5-5')).toBe('claude-opus-5-5');
    expect(shownModel('claude-fable-5-1', 'claude-opus-5-5')).toBe('claude-fable-5-1');
    expect(shownModel('sonnet', undefined)).toBe('sonnet');
    expect(modelName('sonnet')).toBe('Sonnet');
    expect(modelName('qwen3.8-27b:q4_K')).toBe('qwen3.8-27b:q4_K');
  });

  it('says Default before any turn named a model; archived, it is the name alone; a room and the service session have no pills', async () => {
    let { app } = setup('idle', { history: [HISTORY[0]] });
    await mount(app);
    expect($('.btn-model-pill')!.textContent).toBe('Default');
    render(null, root);

    ({ app } = setup('idle'));
    app.sessions.set('s1', { ...app.sessions.get('s1')!, archived: true, state: 'archived' });
    await mount(app);
    expect($('button.btn-model-pill')).toBeNull();
    expect($('span.btn-model-pill')!.textContent).toBe('Opus 5.5');
    expect($('span.btn-model-pill svg')).toBeNull();
    render(null, root);

    ({ app } = setup('idle', { room_mode: 'council', commands: [], history: [HISTORY[0]] }));
    await mount(app);
    expect($('.btn-model-pill, .btn-mode-pill')).toBeNull();
    render(null, root);

    root = document.createElement('div');
    document.body.appendChild(root);
    await act(async () => {
      render(<Chat app={setup('idle').app} sessionId="sys" />, root);
      await new Promise((r) => setTimeout(r, 50));
    });
    expect($('.chat-system-note')).not.toBeNull();
    expect($('.btn-model-pill, .btn-mode-pill')).toBeNull();
    render(null, root);

    // On a phone neither has a line of pills.
    root = document.createElement('div');
    document.body.appendChild(root);
    await act(async () => {
      render(<Chat app={setup('idle').app} sessionId="sys" phone />, root);
      await new Promise((r) => setTimeout(r, 50));
    });
    expect($('.chat-system-note')).not.toBeNull();
    expect($('.chat-pills')).toBeNull();
  });

  it('shows the model the runtime kept once it refused a switch (SPEC 0.179)', async () => {
    const { app, api } = setup('idle', { model: 'claude-nope' });
    await mount(app);
    expect($('.btn-model-pill')!.textContent).toBe('claude-nope');
    // GET /api/sessions/{id}: the model the hub took from the line.
    api.session.mockImplementation(async () => ({ ...app.sessions.get('s1')!, model: 'claude-opus-5-5', commands: undefined }));
    const fetched = api.session.mock.calls.length;
    await act(async () => {
      subscriber!.onEvent(ev('event.system.model_not_switched', 8));
      await new Promise((r) => setTimeout(r, 10));
    });
    expect(api.session).toHaveBeenCalledTimes(fetched + 1);
    expect($('.btn-model-pill')!.textContent).toBe('Opus 5.5');
  });

  it('shows the usage limits of the session\'s worker under the model menu\'s items', async () => {
    const { app, api } = setup('idle');
    const soon = Math.floor(Date.now() / 1000) + 2 * 3600;
    (api as any).workers = vi.fn(async () => [
      { id: 'other', name: 'x', limits: { five_hour: { utilization: 0.99, resets_at: soon }, reported_at: '' } },
      {
        id: 'wk1',
        name: 'drzlo-mac',
        limits: {
          five_hour: { utilization: 0.39, resets_at: soon },
          seven_day: { utilization: 0.934, resets_at: soon + 3 * 86400 },
          reported_at: '2026-11-08T12:00:00Z',
        },
      },
    ]);
    await mount(app);
    await open();
    await act(async () => new Promise((r) => setTimeout(r, 10)));
    const rows = [...root.querySelectorAll('.ctx-menu > .menu-bottom .limit-row')].map((r) => [
      r.querySelector('.limit-name')!.textContent,
      r.querySelector('.limit-pct')!.textContent,
    ]);
    expect(rows).toEqual([
      ['Session', '39%'],
      ['Week', '93%'],
    ]);
    expect(root.querySelectorAll('.limit-high')).toHaveLength(1);
    const week = root.querySelectorAll('.limit-reset')[1].textContent!;
    expect(week).toMatch(/^resets \S+ \d/);
    // Under the items: the last thing in the menu.
    expect($('.ctx-menu')!.lastElementChild!.classList.contains('menu-bottom')).toBe(true);
  });

  it('shows no limits while the worker has reported none', async () => {
    const { app, api } = setup('idle');
    (api as any).workers = vi.fn(async () => [{ id: 'wk1', name: 'drzlo-mac' }]);
    await mount(app);
    await open();
    await act(async () => new Promise((r) => setTimeout(r, 10)));
    expect(root.querySelector('.limits')).toBeNull();
  });

  it('shows a bar above the input at 70 % of a window and when a limit is hit (SPEC 0.179)', async () => {
    const { app, api } = setup('idle');
    const soon = Math.floor(Date.now() / 1000) + 2 * 3600;
    let limits: object = { five_hour: { utilization: 0.39, resets_at: soon }, reported_at: '' };
    (api as any).workers = vi.fn(async () => [{ id: 'wk1', name: 'drzlo-mac', limits }]);
    await mount(app);
    expect($('.limit-notice')).toBeNull();
    // Each change of the session's state reads the limits again.
    const state = async (s: SessionState) => {
      const info = app.sessions.get('s1')!;
      await act(async () =>
        app.mergeSummary([
          { session_id: 's1', project_id: 'p1', title: info.title, state: s, queue_len: 0, unread: 0, last_seq: 7, last_read_seq: 7 },
        ]),
      );
      await act(async () => new Promise((r) => setTimeout(r, 10)));
    };
    limits = {
      five_hour: { utilization: 0.72, resets_at: soon },
      seven_day: { utilization: 0.934, resets_at: soon + 3 * 86400 },
      reported_at: '',
    };
    await state('running');
    expect($('.limit-notice')!.textContent).toMatch(/^You've used 93% of your weekly limit · resets \S+ \d/);
    limits = { ...limits, status: 'rejected', rate_limit_type: 'five_hour', resets_at: soon };
    await state('idle');
    expect($('.limit-notice')!.textContent).toMatch(/^You've hit your 5-hour limit · resets \d/);
    expect($('.limit-notice-hit')).not.toBeNull();
    // Above the subagents, which stay right above the input.
    expect($('.limit-notice + .composer-wrap')).not.toBeNull();
  });

  it("takes the bar's threshold from the hub (SPEC 0.190)", async () => {
    const { app, api } = setup('idle');
    const soon = Math.floor(Date.now() / 1000) + 2 * 3600;
    const limits = { five_hour: { utilization: 0.85, resets_at: soon }, reported_at: '' };
    const workers = vi.fn(async () => [{ id: 'wk1', name: 'drzlo-mac', limits }]);
    (api as any).workers = workers;
    // At 90 % a window at 85 % says nothing.
    app.me = { ...app.me!, limit_notice_percent: 90 };
    await mount(app);
    await act(async () => new Promise((r) => setTimeout(r, 10)));
    expect($('.limit-notice')).toBeNull();
    expect(limitNotice({ ...limits, status: 'rejected', rate_limit_type: 'five_hour', resets_at: soon }, Date.now(), 90)).toMatch(
      /^You've hit your 5-hour limit/,
    );
    expect(limitNotice({ five_hour: { utilization: 0.6, resets_at: soon }, reported_at: '' }, Date.now(), 50)).toMatch(
      /^You've used 60% of your 5-hour limit/,
    );
  });

  it('hides the limit bar with its × until the next 5 %, 98 % or 99 %; a hit limit has no × (SPEC 0.284)', async () => {
    expect([69, 70, 74, 75, 79, 80, 94, 95, 97, 98, 99, 100].map((p) => noticeStep(p / 100, 70))).toEqual([
      undefined, 70, 70, 75, 75, 80, 90, 95, 95, 98, 99, 99,
    ]);
    localStorage.clear();
    const { app, api } = setup('idle');
    const soon = Math.floor(Date.now() / 1000) + 2 * 3600;
    let limits: any = { seven_day: { utilization: 0.76, resets_at: soon }, reported_at: '' };
    (api as any).workers = vi.fn(async () => [{ id: 'wk1', name: 'drzlo-mac', limits }]);
    await mount(app);
    await act(async () => new Promise((r) => setTimeout(r, 10)));
    expect($('.limit-notice')!.textContent).toContain('76% of your weekly limit');
    await act(async () => $('.limit-notice-close')!.click());
    expect($('.limit-notice')).toBeNull();
    // 79 %: the same step, still hidden; 80 %: the next step, back.
    for (const [u, shown] of [[0.79, false], [0.8, true]] as const) {
      limits = { seven_day: { utilization: u, resets_at: soon }, reported_at: '' };
      render(null, root);
      await mount(app);
      await act(async () => new Promise((r) => setTimeout(r, 10)));
      expect(!!$('.limit-notice')).toBe(shown);
    }
    // A hit limit: no ×.
    limits = { status: 'rejected', rate_limit_type: 'seven_day', resets_at: soon, reported_at: '' };
    render(null, root);
    await mount(app);
    await act(async () => new Promise((r) => setTimeout(r, 10)));
    expect($('.limit-notice-hit')).not.toBeNull();
    expect($('.limit-notice-close')).toBeNull();
    // An ACP agent's session runs on another account: no bar.
    render(null, root);
    const acp = setup('idle', { runtime: 'acp', acp_agent: 'agy' });
    (acp.api as any).workers = vi.fn(async () => [{ id: 'wk1', name: 'drzlo-mac', limits }]);
    await mount(acp.app);
    await act(async () => new Promise((r) => setTimeout(r, 10)));
    expect($('.limit-notice')).toBeNull();
  });

  it("shows a Codex session the bar of the worker's Codex account, dismissed apart from Claude's (SPEC 0.345)", async () => {
    localStorage.clear();
    const soon = Math.floor(Date.now() / 1000) + 2 * 3600;
    const workers = vi.fn(async () => [
      {
        id: 'wk1',
        name: 'drzlo-mac',
        limits: { five_hour: { utilization: 0.91, resets_at: soon }, reported_at: '' },
        codex_limits: { seven_day: { utilization: 0.76, resets_at: soon + 86400 }, reported_at: '' },
      },
    ]);
    const codex = setup('idle', { runtime: 'codex' });
    (codex.api as any).workers = workers;
    await mount(codex.app);
    await act(async () => new Promise((r) => setTimeout(r, 10)));
    expect($('.limit-notice')!.textContent).toMatch(/^You've used 76% of your weekly limit/);
    await act(async () => $('.limit-notice-close')!.click());
    expect($('.limit-notice')).toBeNull();
    // A Claude Code session on the same worker: its own account's bar, not dismissed.
    render(null, root);
    const claude = setup('idle');
    (claude.api as any).workers = workers;
    await mount(claude.app);
    await act(async () => new Promise((r) => setTimeout(r, 10)));
    expect($('.limit-notice')!.textContent).toMatch(/^You've used 91% of your 5-hour limit/);
    // Its dismissal leaves the Codex bar's.
    await act(async () => $('.limit-notice-close')!.click());
    render(null, root);
    const again = setup('idle', { runtime: 'codex' });
    (again.api as any).workers = workers;
    await mount(again.app);
    await act(async () => new Promise((r) => setTimeout(r, 10)));
    expect($('.limit-notice')).toBeNull();
  });

  it('shows no limit bar on a hub with HQC_LIMIT_NOTICE_PERCENT=0, not even a hit limit (SPEC 0.190)', async () => {
    const { app, api } = setup('idle');
    const soon = Math.floor(Date.now() / 1000) + 2 * 3600;
    const limits = { status: 'rejected', rate_limit_type: 'five_hour', resets_at: soon, reported_at: '' };
    const workers = vi.fn(async () => [{ id: 'wk1', name: 'drzlo-mac', limits }]);
    (api as any).workers = workers;
    app.me = { ...app.me!, limit_notice_percent: 0 };
    await mount(app);
    await act(async () => new Promise((r) => setTimeout(r, 10)));
    expect($('.limit-notice')).toBeNull();
  });

  it('shows no limit bar in a session on a provider, whose model is not on the subscription (SPEC 0.179)', async () => {
    const { app, api } = setup('idle');
    const soon = Math.floor(Date.now() / 1000) + 2 * 3600;
    const limits = { status: 'rejected', rate_limit_type: 'five_hour', resets_at: soon, reported_at: '' };
    (api as any).workers = vi.fn(async () => [{ id: 'wk1', name: 'drzlo-mac', limits }]);
    // On the session object the hub serves too: the chat fetches it again on opening.
    app.sessions.get('s1')!.provider = { id: 'pr1', label: 'GLM' };
    await mount(app);
    await act(async () => new Promise((r) => setTimeout(r, 10)));
    expect($('.limit-notice')).toBeNull();
  });

  it('says nothing of a limit or a window that has reset since it was reported (SPEC 0.179)', () => {
    const now = Date.UTC(2026, 10, 13, 12);
    const past = now / 1000 - 60;
    const soon = now / 1000 + 3600;
    expect(limitNotice({ status: 'rejected', rate_limit_type: 'five_hour', resets_at: past, reported_at: '' }, now)).toBeUndefined();
    expect(limitNotice({ five_hour: { utilization: 0.95, resets_at: past }, reported_at: '' }, now)).toBeUndefined();
    expect(
      limitNotice({ five_hour: { utilization: 0.95, resets_at: past }, seven_day: { utilization: 0.8, resets_at: soon }, reported_at: '' }, now),
    ).toMatch(/^You've used 80% of your weekly limit · resets /);
    // Without a reset time the limit is as current as its report.
    expect(limitNotice({ status: 'rejected', rate_limit_type: 'seven_day_overage_included', reported_at: '' }, now)).toBe(
      "You've hit your Fable limit",
    );
  });

});

// SPEC 0.416: "Reconnect" in the line of the MCP servers that are not connected.
describe('a failed MCP server', () => {
  const line = (seq: number, servers?: Array<[string, string]>, code = 'mcp_not_connected') =>
    ev('event.system', seq, (e) => {
      e.event_id = `0199f3a2-7c10-7000-8000-0000000009${seq}`;
      e.payload = {
        code,
        text: code === 'mcp_not_connected' ? 'MCP servers not connected: gworkspace (failed), github (needs-auth)' : 'gworkspace reconnected',
        ...(servers && { mcp_servers: servers.map(([name, status]) => ({ name, status })) }),
      };
    });
  const down = (seq: number) =>
    line(seq, [
      ['gworkspace', 'failed'],
      ['github', 'needs-auth'],
    ]);
  const lines = () => [...root.querySelectorAll<HTMLElement>('.line')];
  const buttons = () => [...root.querySelectorAll<HTMLButtonElement>('.line button')];
  const names = () => buttons().map((b) => b.textContent);

  it('has a button after the line for each failed server, one reconnect at a time, with the error after them, gone once the server is connected', async () => {
    const { api, app } = setup('running', {
      history: [
        line(1, [
          ['gworkspace', 'failed'],
          ['linear', 'failed'],
          ['github', 'needs-auth'],
        ]),
      ],
    });
    await mount(app);
    expect(names()).toEqual(['Reconnect gworkspace', 'Reconnect linear']);
    expect($('.line [data-rx-text="1"]')!.textContent).toBe('MCP servers not connected: gworkspace (failed), github (needs-auth)');

    let fail = (_: Error) => {};
    api.mcpReconnect.mockImplementationOnce(() => new Promise<void>((_, reject) => (fail = reject)));
    await act(async () => buttons()[0].click());
    expect(api.mcpReconnect).toHaveBeenCalledWith('s1', 'gworkspace');
    expect(names()).toEqual(['Reconnecting gworkspace…', 'Reconnect linear']);
    expect(buttons().map((b) => b.disabled)).toEqual([true, true]);
    await act(async () => buttons()[1].click());
    expect(api.mcpReconnect).toHaveBeenCalledTimes(1);
    await act(async () => {
      fail(new Error('Connection closed'));
      await new Promise((r) => setTimeout(r, 0));
    });
    expect(names()).toEqual(['Reconnect gworkspace', 'Reconnect linear']);
    expect(buttons().map((b) => b.disabled)).toEqual([false, false]);
    expect($('.line-mcp-error')!.textContent).toBe('Connection closed');

    await act(async () => subscriber!.onEvent(line(2, [['gworkspace', 'connected']], 'mcp_server_status')));
    expect(names()).toEqual(['Reconnect linear']);
    expect($('.line-mcp-error')).toBeNull();
  });

  it('has buttons only on the newest line of the servers not connected', async () => {
    const both = line(1, [
      ['gworkspace', 'failed'],
      ['linear', 'failed'],
    ]);
    const { app } = setup('idle', { history: [both, line(2, [['linear', 'failed']])] });
    await mount(app);
    expect(lines().map((l) => [...l.querySelectorAll('button')].map((b) => b.textContent))).toEqual([[], ['Reconnect linear']]);
  });

  it('takes reactions on the line with buttons and shows them', async () => {
    const reacted = ev('event.user.message', 2, (e) => {
      e.payload.artifact_ids = [];
      e.payload.reaction = { seq: 1, emoji: '👍', quote: 'gworkspace', at: 22, len: 10 };
    });
    const { app } = setup('idle', { history: [down(1), reacted] });
    await mount(app);
    expect(names()).toEqual(['Reconnect gworkspace']);
    expect($('.line[data-rx-seq="1"] .rx-tint')!.textContent).toBe('gworkspace');
    expect($('.line[data-rx-seq="1"] .rx-chip')!.textContent).toBe('👍');
  });

  it('has no button on a line of an older worker, in an archived session, nor while VS Code holds it', async () => {
    for (const [state, history] of [
      ['idle', [line(1)]],
      ['locked_vscode', [down(1)]],
    ] as const) {
      const { app } = setup(state, { history: [...history] });
      await mount(app);
      expect(root.textContent).toContain('MCP servers not connected');
      expect(buttons()).toEqual([]);
      render(null, root);
    }
    const { app } = setup('idle', { history: [down(1)] });
    app.sessions.set('s1', { ...app.sessions.get('s1')!, archived: true, state: 'archived' });
    await mount(app);
    expect(buttons()).toEqual([]);
  });

  it('sends it as POST /api/sessions/{id}/mcp/reconnect', async () => {
    const fetchImpl = vi.fn(async (_url: string, _init?: RequestInit) => new Response(JSON.stringify({ server: 'gworkspace', status: 'connected' })));
    await new Api('', fetchImpl as never).mcpReconnect('s1', 'gworkspace');
    expect(fetchImpl).toHaveBeenCalledWith('/api/sessions/s1/mcp/reconnect', expect.objectContaining({ method: 'POST', body: '{"server":"gworkspace"}' }));
  });
});

// SPEC 0.168: the runtime's reply to a model refusal offers another model while no message of the
// user came after it; the choice switches the session as the model pill does.
describe('a refusal of the model', () => {
  const REFUSAL =
    "API Error: Opus 5.5's safeguards flagged this session. Claude Code can't respond to your last message with Opus 5.5. Try rephrasing the request in a new session or change your model.";
  const reply = (seq: number, refusal = true) =>
    ev('event.agent.message', seq, (e) => (e.payload = { text: REFUSAL, final: true, runtime: true, refusal }));
  const offer = () => $('.line-refusal .btn-switch-model');
  /** The mouse on Opus: its versions in a flyout beside it. */
  const opusVersions = () =>
    act(async () => void root.querySelector('.ctx-menu .btn-model-opus')!.dispatchEvent(new MouseEvent('mouseenter')));

  it('offers "Switch model" under the last one; a version picked switches the session and the line says so', async () => {
    const { app, api } = setup('idle', { history: [HISTORY[0], reply(2)] });
    await mount(app);
    expect($('.line-refusal')!.textContent).toBe(`${REFUSAL}Switch model`);
    await act(async () => offer()!.click());
    const items = [...root.querySelectorAll<HTMLButtonElement>('.ctx-menu .menu-item')].map((b) => b.textContent);
    // The families, each with its versions in a submenu.
    expect(items).toEqual(['Opus', 'Sonnet', 'Haiku', 'Fable', 'Another model…']);
    // A running agent is not switched to the default: it is not offered.
    expect(items).not.toContain("Claude Code's default");
    await opusVersions();
    expect([...root.querySelectorAll('.ctx-flyout .menu-item')].map((b) => b.textContent)).toContain('Opus 4.8');
    await act(async () => {
      root.querySelector<HTMLButtonElement>('.ctx-menu .btn-model-claude-opus-4-8')!.click();
      await new Promise((r) => setTimeout(r, 10));
    });
    expect(api.patchSession).toHaveBeenLastCalledWith('s1', { model: 'claude-opus-4-8' });
    expect($('.ctx-menu')).toBeNull();
    expect(offer()).toBeNull();
    expect($('.line-refusal .refusal-offer')!.textContent).toBe('Switched to Opus 4.8. Send the message again.');
  });

  it('lists the user\'s own model names in "Switch model", and one picked switches the session', async () => {
    const { app, api } = setup('idle', { history: [HISTORY[0], reply(2)] });
    app.me = { ...app.me!, models: ['neon'] };
    await mount(app);
    await act(async () => offer()!.click());
    const items = [...root.querySelectorAll<HTMLButtonElement>('.ctx-menu .menu-item')].map((b) => b.textContent);
    expect(items).toEqual(['Opus', 'Sonnet', 'Haiku', 'Fable', 'neon', 'Another model…']);
    await act(async () => {
      root.querySelector<HTMLButtonElement>('.ctx-menu .btn-model-listed')!.click();
      await new Promise((r) => setTimeout(r, 10));
    });
    expect(api.patchSession).toHaveBeenLastCalledWith('s1', { model: 'neon' });
    expect($('.refusal-offer')!.textContent).toBe('Switched to Neon. Send the message again.');
  });

  it('a switch the runtime refused brings the offer back (SPEC 0.179)', async () => {
    const { app } = setup('idle', { history: [HISTORY[0], reply(2)] });
    await mount(app);
    await act(async () => offer()!.click());
    await opusVersions();
    await act(async () => {
      root.querySelector<HTMLButtonElement>('.ctx-menu .btn-model-claude-opus-4-8')!.click();
      await new Promise((r) => setTimeout(r, 10));
    });
    expect($('.line-refusal .refusal-offer')!.textContent).toBe('Switched to Opus 4.8. Send the message again.');
    // The CLI kept its model: the line says so, and the refusal offers another one again.
    await act(async () => {
      subscriber!.onEvent(ev('event.system.model_not_switched', 3));
      await new Promise((r) => setTimeout(r, 10));
    });
    expect(offer()).not.toBeNull();
  });

  it('a refused switch keeps the offer', async () => {
    const { app, api } = setup('idle', { history: [HISTORY[0], reply(2)] });
    api.patchSession.mockRejectedValueOnce(new Error('session is archived'));
    await mount(app);
    await act(async () => offer()!.click());
    await act(async () => {
      root.querySelector<HTMLButtonElement>('.ctx-menu .btn-model-sonnet')!.click();
      await new Promise((r) => setTimeout(r, 10));
    });
    expect($('.notice')!.textContent).toBe('Not changed: session is archived');
    expect(offer()).not.toBeNull();
  });

  it('"Another model…" switches to the name typed; an empty one does nothing', async () => {
    const { app, api } = setup('idle', { history: [HISTORY[0], reply(2)] });
    await mount(app);
    await act(async () => offer()!.click());
    await act(async () => root.querySelector<HTMLButtonElement>('.ctx-menu .btn-model-custom')!.click());
    const name = () => root.querySelector<HTMLInputElement>('.ctx-menu input[name=model_name]');
    const enter = (value: string) =>
      act(async () => {
        name()!.value = value;
        name()!.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }));
        await new Promise((r) => setTimeout(r, 10));
      });
    await enter('  ');
    expect(api.patchSession).not.toHaveBeenCalled();
    expect(name()).not.toBeNull();
    await enter(' claude-sonnet-4-5 ');
    expect(api.patchSession).toHaveBeenLastCalledWith('s1', { model: 'claude-sonnet-4-5' });
    expect($('.ctx-menu')).toBeNull();
    expect($('.refusal-offer')!.textContent).toBe('Switched to Sonnet 4.5. Send the message again.');
  });

  it('a provider switches the session to it after the confirmation, and the line names it', async () => {
    const { app, api } = setup('idle', { history: [HISTORY[0], reply(2)] });
    app.providers = [
      { id: 'pr1', name: 'qwen-local', label: 'Qwen 3.8 (local)', base_url: 'http://192.168.1.229:8082', model: 'qwen3.8-27b' },
    ];
    vi.stubGlobal('confirm', vi.fn(() => true));
    try {
      await mount(app);
      await act(async () => offer()!.click());
      await act(async () => {
        root.querySelector<HTMLButtonElement>('.ctx-menu .btn-model-provider')!.click();
        await new Promise((r) => setTimeout(r, 10));
      });
      expect(api.patchSession).toHaveBeenLastCalledWith('s1', { provider_id: 'pr1' });
      expect($('.refusal-offer')!.textContent).toBe('Switched to Qwen 3.8 (local). Send the message again.');
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it('the session\'s model is checked, and picking it only closes the menu', async () => {
    const { app, api } = setup('idle', { history: [HISTORY[0], reply(2)], model: 'claude-opus-4-8' });
    await mount(app);
    await act(async () => offer()!.click());
    expect(root.querySelector('.ctx-menu .btn-model-opus')!.getAttribute('aria-checked')).toBe('true');
    await opusVersions();
    const checked = root.querySelector<HTMLButtonElement>('.ctx-menu .btn-model-claude-opus-4-8')!;
    expect(checked.getAttribute('aria-checked')).toBe('true');
    await act(async () => {
      checked.click();
      await new Promise((r) => setTimeout(r, 10));
    });
    expect(api.patchSession).not.toHaveBeenCalled();
    expect($('.ctx-menu')).toBeNull();
    expect(offer()).not.toBeNull();
  });

  it('none while VS Code holds the session; once it is taken over, the offer is there', async () => {
    const { app } = setup('locked_vscode', { history: [HISTORY[0], reply(2)] });
    await mount(app);
    expect($('.line-runtime')!.textContent).toBe(REFUSAL);
    expect(offer()).toBeNull();
    await act(async () =>
      app.mergeSummary([
        { session_id: 's1', project_id: 'p1', title: 'test 12', state: 'idle', queue_len: 0, unread: 0, last_seq: 7, last_read_seq: 7 },
      ]),
    );
    expect(offer()).not.toBeNull();
  });

  it('the offer goes once the user writes after it; a runtime reply that is no refusal has none', async () => {
    const { app } = setup('idle', { history: [HISTORY[0], reply(2), reply(3, false)] });
    await mount(app);
    const lines = () => [...root.querySelectorAll('.line-runtime')].map((l) => [l.textContent, !!l.querySelector('.btn-switch-model')]);
    expect(lines()).toEqual([
      [`${REFUSAL}Switch model`, true],
      [REFUSAL, false],
    ]);
    await act(async () => subscriber!.onEvent(HISTORY[3]));
    expect(lines()).toEqual([
      [REFUSAL, false],
      [REFUSAL, false],
    ]);
  });

  it('none over a message that waited through the refused turn: it stands under the line', async () => {
    const waited = ev('event.user.message', 2, (e) => {
      e.event_id = '0199f3a2-7c10-7000-8000-000000000330';
      e.client_op_id = 'op-2';
      e.payload = { text: 'sent meanwhile', artifact_ids: [] };
      e.delivery = 'pending';
      delete e.delivered_at;
    });
    const refused = ev('event.agent.message', 3, (e) => {
      e.payload = { text: REFUSAL, final: true, runtime: true, refusal: true, in_reply_to: HISTORY[0].event_id };
    });
    const { app } = setup('running', { history: [HISTORY[0], waited, refused] });
    await mount(app);
    const line = $('.line-runtime')!;
    const message = [...root.querySelectorAll('.msg-user')].find((m) => m.textContent?.includes('sent meanwhile'))!;
    expect(line.compareDocumentPosition(message) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(line.textContent).toBe(REFUSAL);
    expect(offer()).toBeNull();
  });
});

describe("`#123` in the owner's message", () => {
  it('reads anew a list loaded before the worker named the repository', async () => {
    const { api, app } = setup('idle', { history: [ev('event.user.message', 1, (e) => (e.payload = { text: 'see #12', artifact_ids: [] }))] });
    const [folder] = await api.workspaces();
    app.workspaces.set('p1', [folder] as never);
    api.workspaces.mockImplementation(async () => [{ ...folder, repository: 'https://git.example/a/one' }]);
    await mount(app);
    expect($('.msg-user .msg-text a')?.getAttribute('href')).toBe('https://git.example/a/one/issues/12');
  });

  it('links into the repository of the folder, also after a move within the project', async () => {
    const { api, app } = setup('idle', { history: [ev('event.user.message', 1, (e) => (e.payload = { text: 'see #12', artifact_ids: [] }))] });
    const [folder] = await api.workspaces();
    api.workspaces.mockImplementation(async () => [
      { ...folder, repository: 'https://git.example/a/one' },
      { ...folder, id: 'w2', path: '/Users/me/work/two', repository: 'https://git.example/a/two' },
    ]);
    await mount(app);
    const link = () => $('.msg-user .msg-text a')?.getAttribute('href');
    expect(link()).toBe('https://git.example/a/one/issues/12');

    // The render that follows a change asks for the list; the next one has it.
    const dropped = async () => {
      app.workspaces.delete('p1');
      await act(async () => (app as unknown as { changed(): void }).changed());
      await act(async () => void (await new Promise((r) => setTimeout(r, 20))));
    };
    // As `AppState.moveSession` leaves it: another folder, the project's list dropped.
    app.sessions.set('s1', { ...app.sessions.get('s1')!, workspace_id: 'w2' });
    await dropped();
    expect(link()).toBe('https://git.example/a/two/issues/12');

    // Another session moved into the project: its list is dropped, this folder is the same.
    await dropped();
    expect(link()).toBe('https://git.example/a/two/issues/12');
  });
});

describe('header', () => {
  it('shows the subagents running next to the state, only while there are any', async () => {
    let { app } = setup('running', { subagents: 2 });
    await mount(app);
    expect($('.chat-agents')!.textContent).toBe('2 agents');
    expect($('.pill + .chat-agents')).not.toBeNull();
    const s = app.sessions.get('s1')!;
    const summary = (subagents?: number) =>
      app.mergeSummary([
        { session_id: 's1', project_id: 'p1', title: s.title, state: 'running', queue_len: 0, unread: 0, last_seq: 7, last_read_seq: 7, subagents },
      ]);
    await act(async () => summary(1));
    expect($('.chat-agents')!.textContent).toBe('1 agent');
    await act(async () => summary(undefined));
    expect($('.chat-agents')).toBeNull();
    render(null, root);

    ({ app } = setup('running', { subagents: 0 }));
    await mount(app);
    expect($('.chat-agents')).toBeNull();
  });

  it('says Running while a background subagent works after the turn ended', async () => {
    let { app } = setup('idle', { subagents: 1 });
    await mount(app);
    expect($('.pill')!.textContent).toBe('Running');
    expect($('.pill.state-running .pulse')).not.toBeNull();
    // No turn for Stop to stop, and Stop spares the subagent; Pause ends it with the process.
    expect(button('Stop')).toBeUndefined();
    expect($('.btn-pause')).not.toBeNull();
    render(null, root);

    ({ app } = setup('idle', { subagents: 0 }));
    await mount(app);
    expect($('.pill')!.textContent).toBe('Idle');
    expect($('.pill .pulse')).toBeNull();
    expect($('.btn-pause')).toBeNull();
  });

  it('says "Pausing" while a paused session\'s turn runs, Paused once it is paused', async () => {
    let { app } = setup('running', { paused_at: '2026-11-15T09:00:00Z' });
    await mount(app);
    expect($('.pill')!.textContent).toBe('Pausing');
    render(null, root);

    ({ app } = setup('paused', { paused_at: '2026-11-15T09:00:00Z' }));
    await mount(app);
    expect($('.pill')!.textContent).toBe('Paused');
  });

  it('says Running while a background task runs after the turn ended, Idle once it ends', async () => {
    const { app } = setup('idle', { background_tasks: 1 });
    await mount(app);
    expect($('.pill')!.textContent).toBe('Running');
    expect($('.chat-agents')).toBeNull();
    expect($('.btn-pause')).not.toBeNull();
    const s = app.sessions.get('s1')!;
    await act(async () =>
      app.mergeSummary([
        { session_id: 's1', project_id: 'p1', title: s.title, state: 'idle', queue_len: 0, unread: 0, last_seq: 7, last_read_seq: 7 },
      ]),
    );
    expect($('.pill')!.textContent).toBe('Idle');
    expect($('.btn-pause')).toBeNull();
  });

  it('offers "Run in background" for a running call the worker reports in the foreground', async () => {
    // SPEC 0.125: the running `ls /` is `toolu_01`; a summary without it takes the button away.
    const { api, app } = setup('running', { history: HISTORY.slice(0, 5), foreground_calls: ['toolu_01'] });
    await mount(app);
    await act(async () => $('button[aria-label="Run in background"]')!.click());
    expect(api.background).toHaveBeenCalledWith('s1', 'toolu_01');
    const s = app.sessions.get('s1')!;
    await act(async () =>
      app.mergeSummary([
        { session_id: 's1', project_id: 'p1', title: s.title, state: 'running', queue_len: 0, unread: 0, last_seq: 7, last_read_seq: 7 },
      ]),
    );
    expect($('button[aria-label="Run in background"]')).toBeNull();
  });

  it("shows what the agent waits on from the session's summary, until a summary without it", async () => {
    // SPEC 0.179: `activity` comes and goes with the summaries the hub pushes.
    const { app } = setup('running', { history: [] });
    await mount(app);
    expect($('.live-agents-row')!.textContent).toBe('Main agent: Working');
    const s = app.sessions.get('s1')!;
    const summary = { session_id: 's1', project_id: 'p1', title: s.title, state: 'running' as const, queue_len: 0, unread: 0, last_seq: 7, last_read_seq: 7 };
    await act(async () =>
      app.mergeSummary([
        { ...summary, activity: { kind: 'retrying', attempt: 2, max_retries: 10, retry_delay_ms: 4000, error_status: 529 } },
      ]),
    );
    expect($('.live-agents-row')!.textContent).toBe('Main agent: Retrying 2/10 (529), next in 4 s');
    await act(async () => app.mergeSummary([summary]));
    expect($('.live-agents-row')!.textContent).toBe('Main agent: Working');
  });

  it('shows the state, the mode and model pills, the worker, path and cost of the session, "Stop" and "More"', async () => {
    const { app } = setup('waiting', { effective_permission_mode: 'ask' });
    await mount(app);
    expect($('.chat-title')!.textContent).toBe('test 12');
    expect($('.pill')!.textContent).toBe('Waiting for permission');
    expect($('.pill .pulse')).toBeNull();
    // The pills next to the state; the worker after them reads as where the session runs.
    expect([...$('.chat-meta')!.children].map((c) => c.classList[0])).toEqual([
      'state',
      'btn-mode-pill',
      'btn-model-pill',
      'chat-worker',
      'sep',
      'chat-path',
      'sep',
      'chat-cost',
    ]);
    expect($('.chat-worker')!.textContent).toBe('on drzlo-mac');
    expect($('.chat-path .mono')!.textContent).toBe('~/work/hqc');
    // The row is one line and the path may end in an ellipsis: the whole of it on hover.
    expect($('.chat-path .mono')!.getAttribute('title')).toBe('~/work/hqc');
    expect($('.chat-path button')!.getAttribute('aria-label')).toBe('Copy path');
    // SPEC 0.267: VS Code opens the folder shown.
    const code = $('.chat-path a.btn-vscode')!;
    expect(code.getAttribute('title')).toBe('Open in VS Code');
    expect(code.getAttribute('href')).toBe('vscode://file/Users/me/work/hqc/');
    // The model of the last usage that names one, in its pill; the sum of cost_usd.
    expect($('.btn-mode-pill')!.textContent).toBe('Ask');
    expect($('.btn-model-pill')!.textContent).toBe('Opus 5.5');
    expect($('.chat-cost')!.textContent).toBe('$0.07 this session');
    expect(button('Stop')).toBeDefined();
    await act(async () => $('.btn-more')!.click());
    // T50: archiving is on the list's rows, not in the header; the title is renamed in place, the
    // mode and the model have their pills.
    expect([...root.querySelectorAll('.menu-item')].map((b) => b.textContent)).toEqual([
      'Schedules',
      'Move to project…',
      'Folder rules',
      'Restart session',
      'Files in this session',
    ]);
  });

  it("shows a worktree workspace's own path, then where the agent moved to, and copies and opens what it shows", async () => {
    const { api, app } = setup('running');
    // A session in a worktree workspace of hqc (T46): that workspace's path and the session's cwd.
    const own = await api.workspaces();
    api.workspaces.mockImplementation(async () => [
      ...own,
      {
        ...own[0],
        id: 'w2',
        path: '/Users/me/work/hqc-review',
        kind: 'worktree',
      },
    ]);
    const s = app.sessions.get('s1')!;
    app.sessions.set('s1', { ...s, workspace_id: 'w2', cwd: 'client' });
    await mount(app);
    expect($('.chat-path .mono')!.textContent).toBe('~/work/hqc-review/client');
    // SPEC 0.267: the agent entered a worktree of its own; the summary says where it works now.
    const summary = { session_id: 's1', project_id: 'p1', title: s.title, state: 'running' as const, queue_len: 0, unread: 0, last_seq: 7, last_read_seq: 7 };
    const tree = '/Users/me/work/hqc-review/.claude/worktrees/fix #1';
    await act(async () => app.mergeSummary([{ ...summary, agent_cwd: tree }]));
    expect($('.chat-path .mono')!.textContent).toBe('~/work/hqc-review/.claude/worktrees/fix #1');
    expect($('.chat-path a.btn-vscode')!.getAttribute('href')).toBe('vscode://file/Users/me/work/hqc-review/.claude/worktrees/fix%20%231/');
    const write = vi.fn(async (_: string) => {});
    Object.defineProperty(navigator, 'clipboard', { value: { writeText: write }, configurable: true });
    await act(async () => $('.chat-path button')!.click());
    expect(write).toHaveBeenCalledWith(tree);
    // Back in the session's folder: a summary without it.
    await act(async () => app.mergeSummary([summary]));
    expect($('.chat-path .mono')!.textContent).toBe('~/work/hqc-review/client');
  });

  it('shows an archived session read-only: the chip, the band with the time, a dimmed feed, no input (T50)', async () => {
    const { app } = setup('idle');
    const at = new Date();
    at.setHours(23, 45, 0, 0);
    app.sessions.set('s1', { ...app.sessions.get('s1')!, archived: true, state: 'archived', archived_at: at.toISOString() });
    await mount(app);
    expect($('.pill')!.textContent).toBe('Archived');
    expect($('.archived-band')!.textContent).toBe(
      'Archived today at 23:45 · read-only. Restore or delete it from the list on the left.',
    );
    expect($('.chat.chat-archived .feed')).not.toBeNull();
    expect($('.chat textarea')).toBeNull();
    await act(async () => $('.btn-more')!.click());
    expect([...root.querySelectorAll('.menu-item')].map((b) => b.textContent)).toEqual(['Schedules', 'Folder rules', 'Files in this session']);
    // Read-only: its title is not renamed.
    expect($('.btn-rename-title')).toBeNull();
    render(null, root);

    // Archived before the hub kept the time: no time.
    app.sessions.set('s1', { ...app.sessions.get('s1')!, archived_at: undefined });
    await mount(app, true);
    expect($('.archived-band')!.textContent).toBe('Archived · read-only. Restore or delete it from the archive.');
  });

  it('links to the session that started it with hqc_spawn (T34)', async () => {
    let { app } = setup('idle');
    await mount(app);
    expect($('.chat-spawned')).toBeNull();
    render(null, root);
    ({ app } = setup('idle', { spawned_by: { session_id: 's0', address: 'hqc/planner' } }));
    await mount(app);
    expect($('.chat-spawned')!.textContent).toBe('started by hqc/planner');
    expect($('.chat-spawned a')!.getAttribute('href')).toBe('#/s/s0');
    expect($('.chat-spawned a')!.getAttribute('title')).toBe('hqc/planner');
    expect($('.chat-meta .chat-spawned'), 'in the meta row on a computer').not.toBeNull();
    // "started by <address> on <worker>": the machine after the address says where it runs.
    expect($('.chat-meta .chat-spawned + .chat-worker')!.textContent).toBe('on drzlo-mac');
  });

  it('on a phone "started by" stands after the pills, on their line, not in the meta row nor on a line of its own', async () => {
    let { app } = setup('running', { spawned_by: { session_id: 's0', address: 'mpv-sendspin/session-4' } });
    await mount(app, true);
    expect($('.chat-meta .chat-spawned')).toBeNull();
    expect($('.chat-head > .chat-spawned')).toBeNull();
    expect([...$('.chat-head')!.children].map((c) => c.classList[0])).toEqual(['chat-head-top', 'chat-meta', 'chat-pills']);
    expect([...$('.chat-pills')!.children].map((c) => c.classList[0])).toEqual(['btn-mode-pill', 'btn-model-pill', 'chat-spawned']);
    const by = $('.chat-pills > .chat-spawned')!;
    expect(by.textContent).toBe('started by mpv-sendspin/session-4');
    expect(by.querySelector('a')!.getAttribute('href')).toBe('#/s/s0');
    render(null, root);

    // Without pills (a room an agent made) "started by" is the line alone, under the room's
    // agents, which stay right under its state.
    ({ app } = setup('idle', { room_mode: 'council', commands: [], history: [HISTORY[0]], spawned_by: { session_id: 's0', address: 'hqc/planner' } }));
    const room = app.sessions.get('s1')!;
    app.sessions.set('m1', { ...room, id: 'm1', title: 'Opus', slug: 'opus', room_mode: undefined, spawned_by: undefined, room_id: 's1', state: 'idle' });
    await mount(app, true);
    expect([...$('.chat-head')!.children].map((c) => c.classList[0])).toEqual(['chat-head-top', 'chat-meta', 'chat-room-agents', 'chat-pills']);
    expect([...$('.chat-pills')!.children].map((c) => c.classList[0])).toEqual(['chat-spawned']);
  });

  it('a room: its mode in place of the pills, its agents linked with their states, an agent\'s post as its message; no model or permission switch', async () => {
    const post = ev('event.peer.message', 2, (e) => {
      e.payload = { from_session_id: 'm1', from: 'glazes/opus', mode: 'send', text: 'Cone 6 is **fine**' };
      delete e.chain;
    });
    const second = ev('event.peer.message', 3, (e) => {
      e.payload = { from_session_id: 'm2', from: 'glazes/sonnet', mode: 'send', text: 'Agreed' };
      delete e.chain;
    });
    const { app } = setup('idle', { room_mode: 'council', commands: [], history: [HISTORY[0], post, second] });
    app.projects.set('p1', { id: 'p1', name: 'Glazes', slug: 'glazes', description: '', is_personal: false, color: 'blue', quick_messages: [], created_at: '2026-10-20T10:00:00Z' });
    const room = app.sessions.get('s1')!;
    const member = (id: string, title: string, more: Partial<SessionInfo>) =>
      app.sessions.set(id, { ...room, id, title, slug: title.toLowerCase(), room_mode: undefined, room_id: 's1', ...more });
    member('m1', 'Opus', { state: 'waiting', model: 'claude-opus-5-5' });
    member('m2', 'Sonnet', { state: 'idle', subagents: 1, model: 'claude-sonnet-5-5' });
    member('m9', 'Elsewhere', { room_id: 'r9' });
    await mount(app);
    expect($('.chat-room')!.textContent).toBe('Room · Council');
    expect($('.btn-mode-pill, .btn-model-pill')).toBeNull();
    expect([...root.querySelectorAll('.chat-room-agent')].map((a) => [a.textContent, a.getAttribute('href')])).toEqual([
      ['Opus · Waiting for reply', '#/s/m1'],
      ['Sonnet · Running', '#/s/m2'],
    ]);
    // The agent's post in the room: a message from its session, linked. The first chat of a
    // run renders its history later than the 50 ms `mount` waits.
    for (let i = 0; i < 20 && !$('.room-post'); i++) await act(async () => void (await new Promise((r) => setTimeout(r, 10))));
    // A chat message of the agent, not a relay from another session.
    expect($('.relay')).toBeNull();
    for (let i = 0; i < 20 && root.querySelectorAll('.room-post').length < 2; i++) await act(async () => void (await new Promise((r) => setTimeout(r, 10))));
    const names = [...root.querySelectorAll<HTMLElement>('.room-post-name')];
    expect(names.map((n) => n.textContent)).toEqual(['Opus', 'Sonnet']);
    // Each agent has a color of its own; the model is muted beside the name, if it has one.
    expect(names[0].style.color).not.toBe('');
    expect(names[0].style.color).not.toBe(names[1].style.color);
    expect([...root.querySelectorAll('.room-post-model')].map((m) => m.textContent)).toEqual(['Opus 5.5', 'Sonnet 5.5']);
    expect($('.room-post .text strong')!.textContent).toBe('fine');
    // No "More": no schedules or move for a room, and its title is renamed in place.
    expect($('.btn-more')).toBeNull();
    expect($('.btn-rename-title')).not.toBeNull();
    render(null, root);

    // A phone's header says the same: the room's mode on the state's line, no line of pills, its
    // agents' line.
    await mount(app, true);
    expect($('.chat-meta > .chat-room')!.textContent).toBe('Room · Council');
    expect([...$('.chat-head')!.children].map((c) => c.classList[0])).toEqual(['chat-head-top', 'chat-meta', 'chat-room-agents']);
    expect($('.chat-pills')).toBeNull();
    expect(root.querySelectorAll('.chat-room-agent')).toHaveLength(2);
  });

  it("a room's pill has its agents' state, as the list does; Stop stops them while one runs or waits", async () => {
    const { app, api } = setup('idle', { room_mode: 'conversation', commands: [], history: [HISTORY[0]] });
    const room = app.sessions.get('s1')!;
    const member = (id: string, state: SessionState) =>
      app.sessions.set(id, { ...room, id, title: id, slug: id, room_mode: undefined, room_id: 's1', state });
    member('m1', 'running');
    member('m2', 'idle');
    await mount(app);
    expect($('.pill')!.textContent).toBe('Running');
    expect($('.pill')!.classList.contains('state-running')).toBe(true);
    // The room's own state is idle; the agents' decide.
    expect(app.sessions.get('s1')!.state).toBe('idle');
    await act(async () => $('.btn-stop')!.click());
    expect(api.stop).toHaveBeenCalledWith('s1');
    render(null, root);
    // One of them waits for the owner: the room does.
    member('m2', 'waiting');
    await mount(app);
    expect($('.pill')!.textContent).toBe('Waiting for reply');
    expect($('.btn-stop')).not.toBeNull();
    render(null, root);
    // Nobody works: nothing to stop.
    member('m1', 'idle');
    member('m2', 'idle');
    await mount(app);
    expect($('.btn-stop')).toBeNull();
  });

  it("a room's live block has a row for each agent at work, in the agents' order, with the command it runs", async () => {
    const { app, api } = setup('idle', { room_mode: 'conversation', commands: [], history: [HISTORY[0]] });
    const room = app.sessions.get('s1')!;
    const member = (id: string, title: string, state: SessionState) =>
      app.sessions.set(id, { ...room, id, title, slug: id, room_mode: undefined, room_id: 's1', state });
    // Registered out of order: the lines go by id.
    member('m3', 'Haiku', 'queued');
    member('m2', 'Sonnet', 'running');
    member('m1', 'Opus', 'running');
    member('m4', 'Fable', 'idle');
    // Opus runs a command (for a minute); the others have no call open.
    // Opus has a long history: more than the newest page.
    const own = (id: string) => (id === 'm1' ? [...Array.from({ length: 150 }, (_, i) => ev('event.agent.message', i + 1)), ev('event.tool.call', 151, (e) => {
      e.ts = new Date(Date.now() - 60_000).toISOString();
      e.payload = { call_id: 'c1', tool: 'Bash', args_preview: '{"command":"make test"}' };
    })] : id === 's1' ? [HISTORY[0]] : []);
    const page = (id: string, after: number, before = Number.MAX_SAFE_INTEGER, limit = 200) => {
      const events = own(id).filter((e) => e.seq! > after && e.seq! < before).slice(-limit);
      const seqs = events.map((e) => e.seq!);
      return { events, invalid: [], maxSeq: Math.max(0, ...seqs), minSeq: seqs[0], count: events.length };
    };
    api.events.mockImplementation(async (id: string, after: number) => page(id, after));
    api.eventsBefore.mockImplementation(async (id: string, before?: number, limit?: number) => page(id, 0, before, limit));
    await mount(app);
    const lead = () => [...root.querySelectorAll('.live-agents-row[role="status"]')];
    // The rows come from the sessions' states, Opus's command from its chat's page.
    for (let i = 0; i < 20; i++) {
      await act(async () => void (await new Promise((r) => setTimeout(r, 10))));
      if (lead().length === 3 && app.chat('m1').loaded) break;
    }
    const lines = lead();
    expect(lines.map((l) => l.textContent!.replace(/\d+m \d+s$/, 'M:SS'))).toEqual(['Opus · Command: make testM:SS', 'Sonnet · Working', 'Haiku · Input queued']);
    // The room's own row is gone: it is never at work itself. The rows stand in the block, not the feed.
    expect(root.querySelectorAll('.feed .live-agents-row')).toHaveLength(0);
    // The agents' chats load the newest page only, not their older history.
    expect(api.eventsBefore.mock.calls.filter(([id]) => id === 'm1')).toHaveLength(1);
    // The agents' chats stay open while the room's does, and close with it.
    expect(app.chat('m1').isOpen).toBe(true);
    await act(async () => render(null, root));
    expect(app.chat('m1').isOpen).toBe(false);
  });

  it('a room has no "More" on a computer, nor on a phone with nothing to show; there Retry brings it; an archived room has none', async () => {
    const { app, api } = setup('idle', { room_mode: 'council', commands: [], history: [HISTORY[0]] });
    app.sessions.set('s1', { ...app.sessions.get('s1')!, workspace_id: undefined, worker_id: undefined });
    // The hub's answer about the session, which an idle one asks for, has no workspace either.
    api.session.mockImplementation(async () => ({ ...app.sessions.get('s1')! }));
    const items = () => [...root.querySelectorAll('.menu-item')].map((b) => b.textContent);
    await mount(app);
    expect($('.btn-more')).toBeNull();
    render(null, root);
    await mount(app, true);
    expect($('.btn-more')).toBeNull();
    render(null, root);
    app.sessions.set('s1', { ...app.sessions.get('s1')!, state: 'error' });
    await mount(app, true);
    await act(async () => $('.btn-more')!.click());
    expect(items()).toEqual(['Retry']);
    render(null, root);
    app.sessions.set('s1', { ...app.sessions.get('s1')!, archived: true, state: 'archived' });
    await mount(app);
    expect($('.btn-more')).toBeNull();
  });

  it('renames in place: the pencil after the title opens a field; Enter or a press away saves the name trimmed, Esc keeps the old one, an empty or unchanged one sends nothing; a refusal goes to the notice', async () => {
    const { app, api } = setup('idle');
    api.patchSession.mockImplementation(async (_id: string, patch: SessionPatch) => ({ ...app.sessions.get('s1')!, title: patch.title ?? '' }) as never);
    await mount(app);
    const pencil = () => $('.chat-title .btn-rename-title')!;
    const field = () => root.querySelector<HTMLInputElement>('.chat-title input.chat-title-input');
    const edit = async (value: string) => {
      await act(async () => pencil().click());
      await act(async () => {
        field()!.value = value;
        field()!.dispatchEvent(new Event('input', { bubbles: true }));
      });
    };
    const key = (k: string) =>
      act(async () => {
        const e = new KeyboardEvent('keydown', { key: k, bubbles: true, cancelable: true });
        field()!.dispatchEvent(e);
        // Handled by the field: a request's card in the chat skips a prevented Enter or Esc.
        expect(e.defaultPrevented).toBe(true);
        await new Promise((r) => setTimeout(r, 10));
      });
    expect(pencil().getAttribute('aria-label')).toBe('Rename');
    await act(async () => pencil().click());
    // The field in the title's place, with the title, selected for typing.
    expect(field()!.value).toBe('test 12');
    expect(document.activeElement).toBe(field());
    expect($('.chat-title .btn-rename-title')).toBeNull();
    await act(async () => {
      field()!.value = 'Other';
      field()!.dispatchEvent(new Event('input', { bubbles: true }));
    });
    await key('Escape');
    expect(field()).toBeNull();
    expect($('.chat-title')!.textContent).toBe('test 12');
    await edit('   ');
    await key('Enter');
    await edit('test 12 ');
    await key('Enter');
    expect(api.patchSession).not.toHaveBeenCalled();
    await edit('  Network sync ');
    await key('Enter');
    expect(api.patchSession).toHaveBeenCalledTimes(1);
    expect(api.patchSession).toHaveBeenCalledWith('s1', { title: 'Network sync' });
    expect(field()).toBeNull();
    expect($('.chat-title')!.textContent).toBe('Network sync');
    // A press away saves too, once.
    await edit('Net');
    await act(async () => {
      field()!.dispatchEvent(new FocusEvent('blur'));
      await new Promise((r) => setTimeout(r, 10));
    });
    expect(api.patchSession).toHaveBeenCalledTimes(2);
    expect(api.patchSession).toHaveBeenLastCalledWith('s1', { title: 'Net' });
    api.patchSession.mockRejectedValueOnce(new Error('the title is taken'));
    await edit('Other');
    await key('Enter');
    expect($('.notice')!.textContent).toBe('Not renamed: the title is taken');
    // A title that changes while the field is open (the agent names the session) is not put
    // back by a press away with the field unchanged.
    const calls = api.patchSession.mock.calls.length;
    await act(async () => pencil().click());
    expect(field()!.value).toBe('Net');
    await act(async () => {
      app.sessions.set('s1', { ...app.sessions.get('s1')!, title: 'Named by the agent' });
      (app as unknown as { changed(): void }).changed();
    });
    await act(async () => {
      field()!.dispatchEvent(new FocusEvent('blur'));
      await new Promise((r) => setTimeout(r, 10));
    });
    expect(api.patchSession).toHaveBeenCalledTimes(calls);
    expect($('.chat-title')!.textContent).toBe('Named by the agent');
    // Not in "More" any more.
    await act(async () => $('.btn-more')!.click());
    expect($('.menu .btn-rename')).toBeNull();
  });

  it("copies the session's address, not its title, with the button after the pencil; where it is not renamed too; on a phone after the title, a tap on it not renaming", async () => {
    const { app } = setup('idle');
    app.projects.set('p1', { id: 'p1', name: 'hqc', slug: 'hqc-dev', description: '', is_personal: false, color: 'teal', quick_messages: [], created_at: '2026-10-01T00:00:00Z' });
    await mount(app);
    const write = vi.fn(async (_: string) => {});
    Object.defineProperty(navigator, 'clipboard', { value: { writeText: write }, configurable: true });
    const copy = () => $('.chat-title .btn-copy');
    expect($('.chat-title .btn-rename-title + .btn-copy'), 'right after the pencil').toBe(copy());
    expect(copy()!.getAttribute('aria-label')).toBe('Copy the address hqc-dev/test-12');
    await act(async () => {
      copy()!.click();
      await new Promise((r) => setTimeout(r, 10));
    });
    expect(write).toHaveBeenCalledWith('hqc-dev/test-12');
    expect(copy()!.getAttribute('aria-label')).toBe('Copied');
    render(null, root);
    // Archived: no pencil, the address is still there to read the session by.
    app.sessions.set('s1', { ...app.sessions.get('s1')!, archived: true, state: 'archived' });
    await mount(app);
    expect($('.btn-rename-title')).toBeNull();
    expect(copy()!.getAttribute('aria-label')).toBe('Copy the address hqc-dev/test-12');
    render(null, root);
    // The worker's service session: no hub tool takes its address.
    app.sessions.set('s1', { ...app.sessions.get('s1')!, archived: false, state: 'idle', system: true });
    await mount(app);
    expect($('.chat-system-note'), 'the service session').not.toBeNull();
    expect(copy()).toBeNull();
    render(null, root);
    app.sessions.set('s1', { ...app.sessions.get('s1')!, system: false });
    // A phone: the button after the title, whose tap renames; the button's own tap copies only.
    write.mockClear();
    await mount(app, true);
    expect($('.chat-title .chat-title-text + .btn-copy'), 'right after the title').toBe(copy());
    await act(async () => {
      copy()!.click();
      await new Promise((r) => setTimeout(r, 10));
    });
    expect(write).toHaveBeenCalledWith('hqc-dev/test-12');
    expect($('.chat-title-input'), 'the tap on the button does not rename').toBeNull();
    await act(async () => $('.chat-title-text')!.click());
    expect($('.chat-title-input'), 'the tap on the title still does').not.toBeNull();
  });

  it('on a phone a tap on the title edits it; a room is renamed in place too', async () => {
    const { app, api } = setup('idle', { room_mode: 'council', commands: [], history: [HISTORY[0]] });
    api.patchSession.mockImplementation(async (_id: string, patch: SessionPatch) => ({ ...app.sessions.get('s1')!, title: patch.title ?? '' }) as never);
    await mount(app, true);
    // No pencil on a phone: the title itself takes the tap.
    expect($('.btn-rename-title')).toBeNull();
    await act(async () => $('.chat-title')!.click());
    const field = root.querySelector<HTMLInputElement>('.chat-title input.chat-title-input')!;
    expect(field.value).toBe('test 12');
    await act(async () => {
      field.value = ' Glaze review ';
      field.dispatchEvent(new Event('input', { bubbles: true }));
      field.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }));
      await new Promise((r) => setTimeout(r, 10));
    });
    expect(api.patchSession).toHaveBeenCalledWith('s1', { title: 'Glaze review' });
    expect($('.chat-title')!.textContent).toBe('Glaze review');
    render(null, root);

    // An archived one: a tap does nothing.
    app.sessions.set('s1', { ...app.sessions.get('s1')!, archived: true, state: 'archived' });
    await mount(app, true);
    await act(async () => $('.chat-title')!.click());
    expect($('.chat-title input')).toBeNull();
  });

  it("a room's header shows the sum of its agents' costs as \"this room\", not an agent on a provider's; a phone's state line too, after the room's mode", async () => {
    const { app, api } = setup('idle', { room_mode: 'council', commands: [], history: [HISTORY[0]] });
    const room = app.sessions.get('s1')!;
    const member = (id: string, more: Partial<SessionInfo> = {}) =>
      app.sessions.set(id, { ...room, id, title: id, slug: id, room_mode: undefined, room_id: 's1', ...more });
    member('m1');
    member('m2');
    member('m3', { provider: { id: 'pr1', label: 'Qwen' } });
    const spent = (id: string, usd: number) => [ev('event.usage', 1, (e) => ((e.session_id = id), (e.payload = { input_tokens: 1, output_tokens: 1, cost_usd: usd })))];
    const own = (id: string) => (id === 'm1' ? spent(id, 0.3) : id === 'm2' ? spent(id, 0.2) : id === 'm3' ? spent(id, 5) : id === 's1' ? [HISTORY[0]] : []);
    const page = (id: string) => {
      const events = own(id);
      return { events, invalid: [], maxSeq: events.length ? 1 : 0, minSeq: events.length ? 1 : 0, count: events.length };
    };
    api.events.mockImplementation(async (id: string) => page(id));
    api.eventsBefore.mockImplementation(async (id: string) => page(id));
    const waitCost = async () => {
      for (let i = 0; i < 20 && !$('.chat-cost'); i++) await act(async () => void (await new Promise((r) => setTimeout(r, 10))));
    };
    await mount(app);
    await waitCost();
    expect($('.chat-cost')!.textContent).toBe('$0.50 this room');
    render(null, root);
    await mount(app, true);
    await waitCost();
    expect($('.chat-meta .chat-cost')!.textContent).toBe('$0.50');
    expect([...$('.chat-meta')!.children].map((c) => c.classList[0])).toEqual(['state', 'chat-room', 'chat-cost']);
    await act(async () => $('.btn-more')!.click());
    expect($('.menu')!.textContent).not.toContain('$0.50');
  });

  it('pulses while a turn is on, no "Stop" when idle', async () => {
    let { app } = setup('running');
    await mount(app);
    expect($('.pill')!.textContent).toBe('Running');
    expect($('.pill .pulse')).not.toBeNull();
    render(null, root);
    ({ app } = setup('idle', { history: HISTORY.slice(0, 3) }));
    await mount(app);
    expect($('.pill')!.textContent).toBe('Idle');
    expect(button('Stop')).toBeUndefined();
  });

  it('offers Pause right before Stop while the agent works, on a computer and a phone; not when idle, archived or in a room', async () => {
    const wait = () => act(async () => void (await new Promise((r) => setTimeout(r, 10))));
    for (const state of ['running', 'waiting', 'queued'] as const) {
      const { app, api } = setup(state);
      await mount(app);
      const pause = $('.btn-pause')!;
      expect(pause.textContent).toBe('Pause');
      // The pause stops a running turn at once (SPEC 0.191), not after it.
      expect(pause.title).toBe('The agent stops now; messages wait for Resume');
      expect(pause.nextElementSibling!.classList.contains('btn-stop')).toBe(true);
      await act(async () => pause.click());
      expect(api.pauseSession).toHaveBeenCalledWith('s1');
      render(null, root);
      await mount(app, true);
      expect($('.btn-pause')!.getAttribute('aria-label')).toBe('Pause session');
      expect($('.btn-pause')!.nextElementSibling!.classList.contains('btn-stop')).toBe(true);
      render(null, root);
    }
    let { app, api } = setup('idle');
    await mount(app);
    expect($('.btn-pause')).toBeNull();
    render(null, root);
    ({ app } = setup('running', { room_mode: 'conversation', commands: [], history: [HISTORY[0]] }));
    await mount(app);
    expect($('.btn-pause')).toBeNull();
    render(null, root);
    ({ app } = setup('running'));
    app.sessions.set('s1', { ...app.sessions.get('s1')!, archived: true });
    await mount(app);
    expect($('.btn-pause')).toBeNull();
    render(null, root);

    // A refusal goes to the chat's notice.
    ({ app, api } = setup('running'));
    api.pauseSession.mockRejectedValueOnce(new Error('the worker is offline'));
    await mount(app);
    await act(async () => $('.btn-pause')!.click());
    await wait();
    expect($('.notice')!.textContent).toBe('Not paused: the worker is offline');
  });

  it("a paused session has Resume in Pause's place, before Stop while its turn still runs; not when archived", async () => {
    let { app, api } = setup('running', { paused_at: '2026-11-15T09:00:00Z' });
    await mount(app);
    expect($('.btn-pause')).toBeNull();
    const resume = $('.btn-resume')!;
    expect(resume.textContent).toBe('Resume');
    expect(resume.nextElementSibling!.classList.contains('btn-stop')).toBe(true);
    api.resumeSession.mockRejectedValueOnce(new Error('the session is not paused'));
    await act(async () => {
      resume.click();
      await new Promise((r) => setTimeout(r, 10));
    });
    expect(api.resumeSession).toHaveBeenCalledWith('s1');
    expect($('.notice')!.textContent).toBe('Not resumed: the session is not paused');
    render(null, root);

    ({ app, api } = setup('paused', { paused_at: '2026-11-15T09:00:00Z' }));
    await mount(app, true);
    expect($('.btn-resume')!.getAttribute('aria-label')).toBe('Resume');
    expect($('.btn-stop')).toBeNull();
    await act(async () => $('.btn-resume')!.click());
    expect(api.resumeSession).toHaveBeenCalledWith('s1');
    render(null, root);

    app.sessions.set('s1', { ...app.sessions.get('s1')!, archived: true, state: 'archived' });
    await mount(app);
    expect($('.btn-resume')).toBeNull();
    expect($('.btn-pause')).toBeNull();
  });

  it('"Restart session" in "More" restarts the agent, a refusal to the notice; not for a paused session or one VS Code holds', async () => {
    let { app, api } = setup('idle');
    await mount(app);
    const items = () => [...root.querySelectorAll('.menu-item')].map((b) => b.textContent);
    await act(async () => $('.btn-more')!.click());
    expect(items()).toContain('Restart session');
    await act(async () => $('.menu .btn-restart')!.click());
    expect(api.restartSession).toHaveBeenCalledWith('s1');
    expect($('.menu')).toBeNull();
    api.restartSession.mockRejectedValueOnce(new Error('the worker is offline'));
    await act(async () => $('.btn-more')!.click());
    await act(async () => {
      $('.menu .btn-restart')!.click();
      await new Promise((r) => setTimeout(r, 10));
    });
    expect($('.notice')!.textContent).toBe('Not restarted: the worker is offline');
    render(null, root);

    ({ app } = setup('paused', { paused_at: '2026-11-15T09:00:00Z' }));
    await mount(app);
    await act(async () => $('.btn-more')!.click());
    expect(items()).not.toContain('Restart session');
    render(null, root);

    ({ app } = setup('locked_vscode', { held_by: { entrypoint: 'claude-vscode', status: 'idle' } }));
    await mount(app);
    await act(async () => $('.btn-more')!.click());
    expect(items()).not.toContain('Restart session');
  });

  it('"Folder rules" is a link in "More" to the rules of the session\'s folder, not a button of the header', async () => {
    const { app } = setup('idle');
    await mount(app);
    expect(root.querySelector('.btn-folder-rules')).toBeNull();
    await act(async () => $('.btn-more')!.click());
    const link = root.querySelector<HTMLAnchorElement>('.menu a.btn-folder-rules')!;
    expect(link.textContent).toBe('Folder rules');
    expect(link.getAttribute('href')).toBe('#/p/p1/rules/w1?session=s1');
    expect(link.getAttribute('title')).toBe('Rules for ~/work/hqc');
  });

  it('on a phone the header is three lines: "‹", the title and the buttons, the state, the pills; "More" says where the session runs, "<worker> · <folder>" with the copy button', async () => {
    const { app } = setup('running', { effective_permission_mode: 'allow_all', subagents: 2, model: 'claude-haiku-5-5' });
    await mount(app, true);
    expect([...$('.chat-head')!.children].map((c) => c.classList[0])).toEqual(['chat-head-top', 'chat-meta', 'chat-pills']);
    expect($('.chat-head-main')).toBeNull();
    // Line 1: the buttons on the title's line, after it.
    expect([...$('.chat-head-top')!.children].map((c) => c.getAttribute('aria-label') ?? c.classList[0])).toEqual([
      'Back to sessions',
      'chat-title',
      'Pause session',
      'Stop the agent',
      'menu-box',
    ]);
    // The state's line: the state at its full text, the subagents and the cost; no worker or
    // folder.
    expect([...$('.chat-meta')!.children].map((c) => c.classList[0])).toEqual(['state', 'chat-agents', 'chat-cost']);
    expect($('.chat-meta .state')!.textContent).toBe('Running');
    expect($('.chat-meta')!.textContent).not.toContain('drzlo-mac');
    // The pills' line: the mode, then the model, each with its chevron.
    const pills = [...$('.chat-pills')!.children];
    expect(pills.map((c) => [c.classList[0], c.textContent])).toEqual([
      ['btn-mode-pill', 'Allow all'],
      ['btn-model-pill', 'Haiku 5.5'],
    ]);
    expect(pills.every((p) => p.querySelector('svg'))).toBe(true);
    await act(async () => $('.btn-more')!.click());
    const place = $('.menu-info .menu-place')!;
    expect(place.querySelector('.mono')!.textContent).toBe('drzlo-mac · ~/work/hqc');
    expect(place.querySelector('button')!.getAttribute('aria-label')).toBe('Copy path');
    // Not on a phone: VS Code is a computer's.
    expect($('.btn-vscode')).toBeNull();
    expect([...$('.menu-info')!.children]).toEqual([place]);
  });

  it("on a phone the mode and model pills are on their own line, as pills of their own and not the state's", async () => {
    const { app } = setup('idle', { effective_permission_mode: 'auto', model: 'claude-sonnet-5-5' });
    await mount(app, true);
    const mode = $('.chat-pills > .btn-mode-pill')!;
    const model = $('.chat-pills > .btn-model-pill')!;
    expect(mode.textContent).toBe('Auto');
    expect(model.textContent).toBe('Sonnet 5.5');
    // `.chat-phone .pill` shrinks the state's pill; these are not it.
    expect(mode.classList.contains('pill')).toBe(false);
    expect(model.classList.contains('pill')).toBe(false);
    await act(async () => model.click());
    // The menu over a backdrop on a phone.
    expect($('.ctx-menu')).not.toBeNull();
  });
});

// The agent's task list: a row above the input while a task is not done, after the goal's (SPEC
// §6, since 0.223), from the stored `tasks` events, which are never feed items.
describe("the agent's task list", () => {
  // Mounted, and subscribed: the subscription of an earlier test is not this chat's.
  const open = async (app: AppState, phone = false) => {
    subscriber = undefined;
    await mount(app, phone);
    await act(async () => {
      for (let i = 0; i < 100 && !subscriber; i++) await new Promise((r) => setTimeout(r, 20));
    });
    expect(subscriber).toBeDefined();
  };
  const tasks = (seq: number, items: unknown[]) => ev('event.tasks', seq, (e) => (e.payload.items = items));
  const item = (subject: string, status: string, active_form?: string) => ({ subject, status, active_form });
  const first = () => $('.live-agents-list > li')!;
  const text = () => first().querySelector('.live-agents-opens')!.textContent;
  const marks = () => [...root.querySelectorAll('.live-agents-tasks > li')].map((li) => li.textContent);

  it('is the first row without a goal, "Tasks: 3 of 7 completed" and what the task in progress is doing, and opens with a mark per task', async () => {
    const { app } = setup('running', { subagents: 1 });
    await open(app);
    // The main agent's row and the subagents' come after it.
    await act(async () =>
      subscriber!.onEvent(
        ev('event.subagents.live', 0, (e) => {
          delete e.seq;
        }),
      ),
    );
    expect($('.live-agents-list')!.textContent).not.toContain('Tasks');
    await act(async () => subscriber!.onEvent(tasks(8, [
      item('Read the test', 'completed', 'Reading the test'),
      item('Fix the parser', 'in_progress', 'Fixing the parser'),
      item('Run the suite', 'pending'),
    ])));
    expect(text()).toBe('Tasks1/3 · Fixing the parser▸');
    expect($('.live-agents-list')!.children.length).toBeGreaterThan(1);
    // Never a feed item.
    expect(root.textContent).not.toContain('Run the suite');
    expect(marks()).toEqual([]);
    await act(async () => $('.live-agents-opens')!.click());
    expect(text()).toBe('Tasks1/3 · Fixing the parser▾');
    expect(marks()).toEqual(['✓Read the test', '◐Fixing the parser', '○Run the suite']);
    expect($('.live-agents-tasks > li')!.classList.contains('live-agents-task-completed')).toBe(true);
    // The status in words is the mark's alone: a tooltip of the whole row covers the next one.
    const titled = [...root.querySelectorAll('.live-agents-tasks, .live-agents-tasks *')].filter((e) => e.hasAttribute('title'));
    expect(titled.map((e) => `${e.className}: ${e.getAttribute('title')}`)).toEqual([
      'live-agents-mark: completed',
      'live-agents-mark: in progress',
      'live-agents-mark: pending',
    ]);
    await act(async () => $('.live-agents-opens')!.click());
    expect(marks()).toEqual([]);
  });

  it('draws a bar of a piece per task: done ones filled, the one in progress pulsing, the others plain, and names the row by its count', async () => {
    const { app } = setup('idle', {});
    await open(app);
    await act(async () =>
      subscriber!.onEvent(tasks(8, [item('Read', 'completed'), item('Fix', 'in_progress', 'Fixing'), item('Run', 'pending'), item('Ship', 'pending')])),
    );
    const bar = [...$('.live-agents-bar')!.children].map((i) => i.className);
    expect(bar).toEqual(['done', 'pulse doing', '', '']);
    expect($('.live-agents-bar')!.getAttribute('aria-hidden')).toBe('true');
    expect($('.live-agents-opens')!.getAttribute('aria-label')).toBe('Tasks: 1 of 4 completed · Fixing');
    const CSS = readFileSync(join(import.meta.dirname, '../src/styles.css'), 'utf8');
    expect(CSS).toMatch(/\.live-agents-bar i\.done \{[^}]*var\(--online\)/);
    expect(CSS).toMatch(/\.live-agents-bar i\.doing \{[^}]*var\(--accent\)/);
    // The pulsing piece never spills out of the bar.
    expect(CSS).toMatch(/\.live-agents-bar \{[^}]*overflow: hidden/);
  });

  it('is on a phone too, and without a task in progress says only the count', async () => {
    const { app } = setup('idle', {});
    await open(app, true);
    await act(async () => subscriber!.onEvent(tasks(8, [item('Read', 'completed'), item('Fix', 'pending')])));
    expect(text()).toBe('Tasks1/2▸');
  });

  it('is gone when the list is empty or every task is done', async () => {
    const { app } = setup('idle', {});
    await open(app);
    await act(async () => subscriber!.onEvent(tasks(8, [item('Read', 'completed'), item('Fix', 'pending')])));
    expect($('.live-agents')).not.toBeNull();
    await act(async () => subscriber!.onEvent(tasks(9, [item('Read', 'completed'), item('Fix', 'completed')])));
    expect($('.live-agents')).toBeNull();
    await act(async () => subscriber!.onEvent(tasks(10, [item('Again', 'pending')])));
    expect($('.live-agents')).not.toBeNull();
    await act(async () => subscriber!.onEvent(tasks(11, [])));
    expect($('.live-agents')).toBeNull();
  });

  it('is open or closed as it was left on this device: in a chat opened again, and for a list that comes after the row went away', async () => {
    const visit = async () => {
      await act(async () => {
        if (root) render(null, root);
      });
      const { app } = setup('idle', { subagents: 1 });
      await open(app);
      await act(async () => subscriber!.onEvent(tasks(8, [item('Read', 'pending')])));
    };
    await visit();
    expect(text()).toBe('Tasks0/1▸');
    await act(async () => $('.live-agents-opens')!.click());
    await visit();
    expect(text()).toBe('Tasks0/1▾');
    expect(marks()).toEqual(['○Read']);
    await act(async () => subscriber!.onEvent(tasks(9, [item('Read', 'completed')])));
    expect(root.textContent).not.toContain('Tasks');
    await act(async () => subscriber!.onEvent(tasks(10, [item('Again', 'pending')])));
    expect(marks()).toEqual(['○Again']);
    await act(async () => $('.live-agents-opens')!.click());
    await visit();
    expect(text()).toBe('Tasks0/1▸');
    expect(marks()).toEqual([]);
  });

  it('is the list of the latest event, also when the hub sends it after newer history, and an older one never replaces a newer', async () => {
    const { app } = setup('idle', {});
    await open(app);
    // The newest page ends at seq 7; the hub sends the list stored before it.
    await act(async () => subscriber!.onEvent(tasks(3, [item('Old list', 'pending')])));
    expect(text()).toBe('Tasks0/1▸');
    await act(async () => subscriber!.onEvent(tasks(9, [item('New list', 'pending'), item('More', 'pending')])));
    expect(text()).toBe('Tasks0/2▸');
    await act(async () => subscriber!.onEvent(tasks(4, [item('Older still', 'pending')])));
    expect(text()).toBe('Tasks0/2▸');
    // No gap, no feed item: the history is as it was.
    expect(root.textContent).not.toContain('Old list');
    expect(root.querySelectorAll('.feed-block[data-seq="3"]')).toHaveLength(0);
  });

  it('is kept apart from the stored history: no event, `lastSeq` not moved back, one it did not know of moves it on', () => {
    const t = new Timeline();
    t.apply(ev('event.agent.message', 7));
    t.apply(tasks(3, [item('Old list', 'pending')]));
    expect(t.tasks.map((x) => x.subject)).toEqual(['Old list']);
    expect(t.events().map((e) => e.seq)).toEqual([7]);
    expect(t.lastSeq).toBe(7);
    t.apply(tasks(8, []));
    expect(t.tasks).toEqual([]);
    expect(t.events().map((e) => e.seq)).toEqual([7]);
    expect(t.lastSeq).toBe(8);
  });
});

// The subagents running now, one line each, pinned above the input (SPEC §6, since 0.101).
describe('live subagents', () => {
  const live = (patch: (e: any) => void = () => {}) =>
    ev('event.subagents.live', 0, (e) => {
      delete e.seq;
      patch(e);
    });
  // The rows of the tasks: the main agent's row, `role="status"`, is looked at on its own.
  const rows = () =>
    [...root.querySelectorAll('.live-agents-row:not([role="status"])')].map((r) => [
      r.querySelector('.live-agents-what')!.textContent,
      r.querySelector('.live-agents-stats')!.textContent,
    ]);

  it('shows a row per subagent above the input, outside the feed, none with an empty list', async () => {
    const { app } = setup('running', { subagents: 2 });
    await mount(app);
    expect(rows()).toEqual([]);
    await act(async () => subscriber!.onEvent(live((e) => (e.payload.agents = e.payload.agents.slice(0, 2)))));
    expect(rows()).toEqual([
      [
        'Subagent: Fix schematic power nets in import: Running Verify the final sample runs are byte-identical',
        '155.3k tokens · 188 tools · 4m 13s',
      ],
      ['Subagent: Reply with number', '1s'],
    ]);
    // What a phone hides (styles.css, SPEC 0.205): the word "tokens" and the tool calls; the
    // count and the run time stay.
    expect([...root.querySelectorAll('.live-agents-stats :is(.stats-word, .stats-tools)')].map((s) => s.textContent)).toEqual([
      ' tokens',
      ' · 188 tools',
    ]);
    // Pinned: outside the feed's scroller, right above the input.
    expect($('.timeline .live-agents')).toBeNull();
    expect($('.live-agents + .composer-wrap')).not.toBeNull();
    await act(async () => subscriber!.onEvent(live((e) => (e.payload.agents = []))));
    expect(rows()).toEqual([]);
  });

  it('shows no empty block while the session idles and the list of its counted tasks has not come', async () => {
    const { app } = setup('idle', { subagents: 2 });
    await mount(app);
    expect($('.live-agents')).toBeNull();
    await act(async () => subscriber!.onEvent(live((e) => (e.payload.agents = e.payload.agents.slice(0, 1)))));
    expect(rows().length).toBe(1);
    await act(async () => subscriber!.onEvent(live((e) => (e.payload.agents = []))));
    expect($('.live-agents')).toBeNull();
  });

  it('shows a background command while no subagent runs: "Command:", its description and run time', async () => {
    const { app } = setup('idle', { subagents: 0, background_tasks: 1 });
    await mount(app);
    await act(async () =>
      subscriber!.onEvent(
        live(
          (e) =>
            (e.payload.agents = [
              {
                task_id: 'b2st7oc3z',
                description: 'Full run over 1000 boards on cirunner',
                duration_ms: 65_000,
                kind: 'command',
              },
            ]),
        ),
      ),
    );
    expect(rows()).toEqual([['Command: Full run over 1000 boards on cirunner', '1m 5s']]);
    // A row of an older worker has no `kind`, nor a word before its task.
    await act(async () =>
      subscriber!.onEvent(
        live((e) => (e.payload.agents = [{ task_id: 'bold', description: 'A command of an older worker', duration_ms: 1000 }])),
      ),
    );
    expect(rows()).toEqual([['A command of an older worker', '1s']]);
  });

  it("stops a subagent or a command from its row, the button off until the hub answers; a row without stoppable has none", async () => {
    // SPEC 0.161: the worker marks a subagent's row and a command's `stoppable`; an older
    // worker marks none.
    const { api, app } = setup('idle', { subagents: 1, background_tasks: 3 });
    await mount(app);
    await act(async () =>
      subscriber!.onEvent(
        live(
          (e) =>
            (e.payload.agents = [
              { task_id: 'a52af2b436ded4cea', description: 'Sleep and reply with number', duration_ms: 3000, stoppable: true },
              { task_id: 'b2st7oc3z', description: 'Full run over 1000 boards on cirunner', duration_ms: 65_000, stoppable: true },
              { task_id: 'bold', description: 'A command of an older worker', duration_ms: 1000 },
            ]),
        ),
      ),
    );
    const stops = () => [...root.querySelectorAll<HTMLElement>('.live-agents-row')].map((r) => r.querySelector<HTMLButtonElement>('.live-agents-stop'));
    expect(stops().map((b) => b !== null)).toEqual([true, true, false]);
    let answer = () => {};
    api.stopTask.mockImplementationOnce(() => new Promise<void>((r) => (answer = () => r())));
    await act(async () => stops()[0]!.click());
    expect(api.stopTask).toHaveBeenCalledWith('s1', 'a52af2b436ded4cea');
    expect(stops()[0]!.disabled).toBe(true);
    // The answer settles through the chat's notice handler first.
    await act(async () => {
      answer();
      await new Promise((r) => setTimeout(r, 0));
    });
    expect(stops()[0]!.disabled).toBe(false);
    await act(async () => stops()[1]!.click());
    expect(api.stopTask).toHaveBeenLastCalledWith('s1', 'b2st7oc3z');
  });

  it('sends the stop as POST /api/sessions/{id}/tasks/{task_id}/stop', async () => {
    const fetchImpl = vi.fn(async (_url: string, _init?: RequestInit) => new Response(JSON.stringify({ sent: true })));
    await new Api('', fetchImpl as never).stopTask('s1', 'a52af2b436ded4cea');
    expect(fetchImpl).toHaveBeenCalledWith('/api/sessions/s1/tasks/a52af2b436ded4cea/stop', expect.objectContaining({ method: 'POST' }));
  });

  it('turns the long-run notes of a task off and on from its row; a row without long_run_notes has no button', async () => {
    // SPEC 0.362: the worker sends `long_run_notes` only on the rows it sends notes about.
    const { api, app } = setup('idle', { subagents: 1, background_tasks: 2 });
    await mount(app);
    const agents = (notes: boolean | undefined) => [
      { task_id: 'b2st7oc3z', description: 'Full run over 1000 boards on cirunner', duration_ms: 65_000, stoppable: true, long_run_notes: notes },
      { task_id: 'bold', description: 'A command of an older worker', duration_ms: 1000, stoppable: true },
    ];
    await act(async () => subscriber!.onEvent(live((e) => (e.payload.agents = agents(true)))));
    const bells = () =>
      [...root.querySelectorAll<HTMLElement>('.live-agents-row')].map((r) => r.querySelector<HTMLButtonElement>('button[aria-pressed]'));
    expect(bells().map((b) => b !== null)).toEqual([true, false]);
    expect(bells()[0]!.getAttribute('aria-pressed')).toBe('false');
    expect(bells()[0]!.getAttribute('aria-label')).toBe("Don't remind the agent that this task runs long");
    expect(bells()[0]!.title).toBe("Don't remind the agent that this task runs long");
    let answer = () => {};
    api.longRunNotes.mockImplementationOnce(() => new Promise<void>((r) => (answer = () => r())));
    await act(async () => bells()[0]!.click());
    expect(api.longRunNotes).toHaveBeenCalledWith('s1', 'b2st7oc3z', false);
    expect(bells()[0]!.disabled).toBe(true);
    await act(async () => {
      answer();
      await new Promise((r) => setTimeout(r, 0));
    });
    expect(bells()[0]!.disabled).toBe(false);
    // The state comes with the next list; the label stays, the title says what a click does.
    await act(async () => subscriber!.onEvent(live((e) => (e.payload.agents = agents(false)))));
    expect(bells()[0]!.getAttribute('aria-pressed')).toBe('true');
    expect(bells()[0]!.getAttribute('aria-label')).toBe("Don't remind the agent that this task runs long");
    expect(bells()[0]!.title).toBe('Remind the agent that this task runs long');
    await act(async () => bells()[0]!.click());
    expect(api.longRunNotes).toHaveBeenLastCalledWith('s1', 'b2st7oc3z', true);
  });

  it('sends the choice as POST /api/sessions/{id}/tasks/{task_id}/long_run_notes', async () => {
    const fetchImpl = vi.fn(async (_url: string, _init?: RequestInit) => new Response(JSON.stringify({ sent: true })));
    await new Api('', fetchImpl as never).longRunNotes('s1', 'b2st7oc3z', false);
    expect(fetchImpl).toHaveBeenCalledWith(
      '/api/sessions/s1/tasks/b2st7oc3z/long_run_notes',
      expect.objectContaining({ method: 'POST', body: JSON.stringify({ on: false }) }),
    );
  });

  const schedulesLive = (patch: (e: any) => void = () => {}) =>
    ev('event.schedules.live', 0, (e) => {
      delete e.seq;
      patch(e);
    });

  it('shows the Monitor, Wakeup and Cron rows of the agent, the timers with a countdown and a still dot', async () => {
    // No subagent and no background task: the agent is idle, its timers wait.
    const { app } = setup('idle', { subagents: 0, background_tasks: 0 });
    await mount(app);
    await act(async () => subscriber!.onEvent(live((e) => (e.payload.agents = e.payload.agents.slice(2)))));
    const got = rows();
    expect(got.map((r) => r[0])).toEqual([
      "Monitor: Watch the run's log",
      'Wakeup: Check the build again',
      'Cron: Pull the CI status and report failures · Every 5 minutes',
    ]);
    // The watcher is a command: its run time; the timers count down to their fire.
    expect(got[0][1]).toMatch(/^1m \ds$/);
    expect(got[1][1]).toMatch(/^in 4m \d+s$/);
    expect(got[2][1]).toMatch(/^in 4\ds$/);
    const dots = [...root.querySelectorAll('.live-agents-dot')].map((d) => d.classList.contains('live-agents-dot-still'));
    expect(dots).toEqual([false, true, true]);
    // The watcher is a task the CLI stops alone; a timer is none.
    const stops = [...root.querySelectorAll('.live-agents-row')].map((r) => r.querySelector('.live-agents-stop') !== null);
    expect(stops).toEqual([true, false, false]);
    // Only a subagent's row opens its history: these are none.
    expect(root.querySelectorAll('button.live-agents-opens')).toHaveLength(0);
  });

  it('shows the block for the session\'s schedules alone: "Scheduled:", the message, the countdown; a click opens the schedules', async () => {
    const { api, app } = setup('idle', { subagents: 0, background_tasks: 0 });
    (api.schedules as ReturnType<typeof vi.fn>).mockResolvedValue([
      { id: 'sc1', session_id: 's1', message: 'Check the nightly build', enabled: true, timezone: 'UTC', cron: '0 9 * * *', catch_up: false },
    ]);
    await mount(app);
    expect($('.live-agents')).toBeNull();
    await act(async () => subscriber!.onEvent(schedulesLive()));
    expect(rows().map((r) => r[0])).toEqual([
      'Scheduled: Check the nightly build and report failures',
      "Scheduled: Summarize yesterday's commits",
    ]);
    expect(rows()[0][1]).toMatch(/^in 1[12]m \d+s$/);
    // 23 h exactly: the same millisecond as the event shows `23h 0m 0s`, any later one `22h 59m …`.
    expect(rows()[1][1]).toMatch(/^in (23h 0m 0s|22h 59m \d+s)$/);
    expect($('.live-agents-dot')!.classList.contains('live-agents-dot-still')).toBe(true);
    expect($('.live-schedules')).toBeNull();
    const toggles = () => [...root.querySelectorAll<HTMLElement>('.live-agents button.live-agents-opens')];
    expect(toggles().map((b) => b.getAttribute('aria-expanded'))).toEqual(['false', 'false']);
    await act(async () => toggles()[0].click());
    await act(async () => {});
    // The list opens in the block above the input, under the last schedule row; no panel under the header.
    expect($('.live-agents .live-schedules')).not.toBeNull();
    expect($('.live-agents-list > li:last-child .live-schedules')).not.toBeNull();
    expect($('.schedules')).toBeNull();
    expect(api.schedules).toHaveBeenCalledWith('s1');
    expect(api.subagentHistory).not.toHaveBeenCalled();
    expect(toggles().map((b) => b.getAttribute('aria-expanded'))).toEqual(['true', 'true']);
    await act(async () => toggles()[1].click());
    expect($('.live-schedules')).toBeNull();
    expect($('.live-agents')).not.toBeNull();
    // The list emptied: the block goes.
    await act(async () => subscriber!.onEvent(schedulesLive((e) => (e.payload.schedules = []))));
    expect($('.live-agents')).toBeNull();
  });

  it('opens the list from the menu\'s "Schedules"; an emptied list stays with "none waiting" until its row closes it', async () => {
    const list = [
      {
        id: 'sc1',
        session_id: 's1',
        message: 'Check the nightly build',
        enabled: true,
        timezone: 'UTC',
        cron: '0 9 * * *',
        next_run: new Date(Date.now() + 60_000).toISOString(),
        catch_up: false,
      },
    ];
    const { api, app } = setup('idle', { subagents: 0, background_tasks: 0 });
    (api.schedules as ReturnType<typeof vi.fn>).mockResolvedValue(list);
    await mount(app);
    await act(async () => subscriber!.onEvent(schedulesLive()));
    await act(async () => $('.btn-more')!.click());
    await act(async () => $('.btn-schedules')!.click());
    await act(async () => {});
    expect($('.schedules')).toBeNull();
    expect($('.live-agents .live-schedules .live-schedule-text')!.textContent).toBe('Check the nightly build');
    // Nothing is scheduled any more: the block stays for its list, on a row of its own.
    (api.schedules as ReturnType<typeof vi.fn>).mockResolvedValue([]);
    await act(async () => subscriber!.onEvent(schedulesLive((e) => (e.payload.schedules = []))));
    await act(async () => {});
    expect($('.live-agents')).not.toBeNull();
    expect($('.live-agents-list > li > .live-agents-row')!.textContent).toContain('Scheduled: none waiting');
    expect($('.live-agents .live-agents-note')!.textContent).toContain('None.');
    await act(async () => (root.querySelector('.live-agents button.live-agents-opens') as HTMLElement).click());
    expect($('.live-agents')).toBeNull();
  });

  it('keeps the open list in place while the last "Scheduled:" line goes, and reads it again', async () => {
    const one = (message: string) => ({
      id: 'sc1',
      session_id: 's1',
      message,
      enabled: true,
      timezone: 'UTC',
      cron: '0 9 * * *',
      next_run: new Date(Date.now() + 60_000).toISOString(),
      catch_up: false,
    });
    const { api, app } = setup('idle', { subagents: 0, background_tasks: 0 });
    (api.schedules as ReturnType<typeof vi.fn>).mockResolvedValue([one('Check the nightly build')]);
    await mount(app);
    await act(async () => subscriber!.onEvent(schedulesLive()));
    await act(async () => (root.querySelector('.live-agents button.live-agents-opens') as HTMLElement).click());
    await act(async () => {});
    const list = $('.live-schedules');
    expect(list).not.toBeNull();
    expect(api.schedules).toHaveBeenCalledTimes(1);
    // The hub's next list, a moment later, without the last line; the list's own read changed too.
    (api.schedules as ReturnType<typeof vi.fn>).mockResolvedValue([one('Check the nightly build twice')]);
    await new Promise((r) => setTimeout(r, 5));
    await act(async () => subscriber!.onEvent(schedulesLive((e) => (e.payload.schedules = e.payload.schedules.slice(0, 1)))));
    await act(async () => {});
    const lines = [...root.querySelectorAll('.live-agents-list > li > .live-agents-row .live-agents-what')];
    expect(lines.map((l) => l.textContent)).toEqual(['Scheduled: Check the nightly build and report failures']);
    // The same list, not one made anew under the line that is last now, and read again.
    expect($('.live-schedules')).toBe(list);
    expect(api.schedules).toHaveBeenCalledTimes(2);
    expect($('.live-schedule-text')!.textContent).toBe('Check the nightly build twice');
  });

  it('counts a timer down from the time its list came, "due" at 0, and the running rows up', async () => {
    root = document.createElement('div');
    document.body.appendChild(root);
    const agents = [
      { task_id: 'w', description: 'Check', duration_ms: 1000, kind: 'wakeup' as const, due_in_ms: 270_000 },
      { task_id: 'c', description: 'Poll', activity: 'Every 5 minutes', duration_ms: 1000, kind: 'cron' as const },
      { task_id: 'a', description: 'Fix', duration_ms: 1000, kind: 'agent' as const },
    ];
    const schedules = [{ schedule_id: 's', message: 'Ping', due_in_ms: 41_000, timezone: 'UTC' }];
    const at = async (ms: number) => {
      await act(async () =>
        render(
          <LiveSubagents agents={agents} receivedAt={1000} schedules={schedules} schedulesAt={1000} onSchedules={() => {}} now={() => 1000 + ms} />,
          root,
        ),
      );
      return rows().map((r) => r[1]);
    };
    // A cron job whose next fire is not known has no countdown.
    expect(await at(0)).toEqual(['in 4m 30s', '', '1s', 'in 41s']);
    expect(await at(41_000)).toEqual(['in 3m 49s', '', '42s', 'due']);
    expect(await at(300_000)).toEqual(['due', '', '5m 1s', 'due']);
  });

  it('an armed session has one row "Armed:" with its cron and next time, its dot still until a run is under way (SPEC 0.354)', async () => {
    const next = '2026-12-14T08:00:00Z';
    const { app } = setup('idle', { trigger: { kind: 'hook', cron: '0 9 * * 1-5', timezone: 'Europe/Berlin', next_run: next, running: false } });
    await mount(app);
    const lines = () =>
      [...root.querySelectorAll('.live-agents-row')].map((r) => [
        r.querySelector('.live-agents-what')!.textContent,
        r.querySelector('.live-agents-dot')!.classList.contains('live-agents-dot-still'),
      ]);
    expect(lines()).toEqual([[`Armed: webhook · cron 0 9 * * 1-5 · next ${formatDay(next, Date.now())}`, true]]);
    // A hook alone, with a run under way: no cron, and the dot pulses.
    render(null, root);
    await act(async () =>
      render(
        <LiveSubagents agents={[]} receivedAt={1000} schedules={[]} schedulesAt={1000} trigger={{ kind: 'hook', running: true }} onSchedules={() => {}} now={() => 1000} />,
        root,
      ),
    );
    expect(lines()).toEqual([['Armed: webhook', false]]);
  });

  describe('the buttons of the "Armed:" row', () => {
    const armed = () => setup('idle', { trigger: { kind: 'hook', running: false } });
    const row = () => $('.live-trigger')!;
    const button = (label: string) => row().querySelector<HTMLButtonElement>(`button[aria-label="${label}"]`)!;
    /** Pressed once the call before it has settled: a button is disabled while its call runs. */
    const press = async (label: string) => {
      await vi.waitFor(() => expect(button(label).disabled).toBe(false));
      await act(async () => button(label).click());
    };

    it('New URL shows the hub\'s new URL under the row with Copy; a path gets this page\'s address before it', async () => {
      const { app, api } = armed();
      await mount(app);
      expect([...row().querySelectorAll('button')].map((b) => b.getAttribute('aria-label'))).toEqual(['New URL', 'Disarm']);
      expect(row().querySelector('.live-trigger-url')).toBeNull();
      await press('New URL');
      expect(api.newTriggerUrl).toHaveBeenCalledWith('s1');
      expect(row().querySelector('.live-trigger-url code')!.textContent).toBe('https://hub.example.net/worker/hook/hqct_new');
      expect(row().querySelector('.live-trigger-url .btn-copy')!.textContent).toContain('Copy');
      // A worker that does not tell the hub's address: the hub answers the path alone.
      api.newTriggerUrl.mockResolvedValueOnce({ hook_url: '/worker/hook/hqct_path' });
      await press('New URL');
      await vi.waitFor(() =>
        expect(row().querySelector('.live-trigger-url code')!.textContent).toBe(`${location.origin}/worker/hook/hqct_path`),
      );
      expect(api.disarmTrigger).not.toHaveBeenCalled();
    });

    it('Disarm asks first, and calls the hub only after a yes', async () => {
      const { app, api } = armed();
      await mount(app);
      const confirm = vi.fn(() => false);
      vi.stubGlobal('confirm', confirm);
      try {
        await press('Disarm');
        expect(confirm).toHaveBeenCalledTimes(1);
        expect(api.disarmTrigger).not.toHaveBeenCalled();
        confirm.mockReturnValue(true);
        await press('Disarm');
        expect(api.disarmTrigger).toHaveBeenCalledWith('s1');
      } finally {
        vi.unstubAllGlobals();
      }
    });

    it('a refusal of the hub is said under the row, which stays', async () => {
      const { app, api } = armed();
      api.newTriggerUrl.mockRejectedValueOnce(new ApiError(404, 'not found', 'not_found'));
      await mount(app);
      await press('New URL');
      await vi.waitFor(() => expect(row().textContent).toContain('not found'));
      expect(row().querySelector('.live-trigger-url')).toBeNull();
      await vi.waitFor(() => expect(button('New URL').disabled).toBe(false));
    });
  });

  it('a subagent whose "what it does now" is its task says the task once', async () => {
    root = document.createElement('div');
    document.body.appendChild(root);
    // After a call of a tool without its own words (an MCP tool) the CLI sends the task itself.
    const agents = [
      { task_id: 'a', description: 'Review links, part A', activity: 'Review links, part A', duration_ms: 1000, kind: 'agent' as const },
      { task_id: 'b', description: 'Review links, part B', activity: 'Reading notes.md', duration_ms: 1000, kind: 'agent' as const },
    ];
    await act(async () =>
      render(<LiveSubagents agents={agents} receivedAt={1000} schedules={[]} schedulesAt={1000} onSchedules={() => {}} now={() => 1000} />, root),
    );
    expect(rows().map((r) => r[0])).toEqual(['Subagent: Review links, part A', 'Subagent: Review links, part B: Reading notes.md']);
  });

  it("says on a Workflow's row the phase it is in and how many agents ended, and stops it", async () => {
    root = document.createElement('div');
    document.body.appendChild(root);
    const e = live((e) => (e.payload.agents = JSON.parse(readFileSync(join(WIRE, 'event.subagents.live.workflow.json'), 'utf8')).payload.agents));
    const onStop = vi.fn(async () => {});
    await act(async () =>
      render(
        <LiveSubagents agents={(e as EventOf<'subagents.live'>).payload.agents} receivedAt={1000} schedules={[]} schedulesAt={1000} onSchedules={() => {}} onStop={onStop} now={() => 1000} />,
        root,
      ),
    );
    expect(rows()).toEqual([['Workflow: Review the changed files: Verify · 2 of 4 agents done', '248.4k tokens · 61 tools · 2m 40s']]);
    expect($('.live-agents-opens')).toBeNull();
    await act(async () => $('button[aria-label="Stop this task"]')!.click());
    expect(onStop).toHaveBeenCalledWith('wv9g57s71');
  });

  it('says on its row that a subagent retries a request to the model API (SPEC 0.179)', async () => {
    const { app } = setup('running', { subagents: 1 });
    await mount(app);
    await act(async () => subscriber!.onEvent(ev('event.subagents.live.retry', 0, (e) => delete e.seq)));
    expect(rows()).toEqual([['Reply with number: Retrying 2/10 (no response), next in 4 s', '9s']]);
  });

  it('the main agent has the first row of the block, which shows with no subagent, and the feed has no activity line', async () => {
    const { app } = setup('running', { history: [] });
    await mount(app);
    expect($('.timeline .live-agents-row')).toBeNull();
    expect($('.live-agents + .composer-wrap')).not.toBeNull();
    expect(root.querySelectorAll('.live-agents-row')).toHaveLength(1);
    await act(async () => subscriber!.onEvent(live((e) => (e.payload.agents = e.payload.agents.slice(0, 1)))));
    const all = [...root.querySelectorAll('.live-agents-row')];
    expect(all).toHaveLength(2);
    expect(all[0].textContent).toBe('Main agent: Working');
    expect(all[1].textContent).toContain('Subagent: ');
    render(null, root);
    const idle = setup('idle', { history: [] });
    await mount(idle.app);
    expect($('.live-agents')).toBeNull();
  });

  it('says a subagent waits for permission while a request names it', async () => {
    const { app } = setup('waiting', {
      subagents: 2,
      history: [...HISTORY.slice(0, 3), ev('event.approval.request.subagent', 4)],
    });
    await mount(app);
    await act(async () => subscriber!.onEvent(live((e) => (e.payload.agents = e.payload.agents.slice(0, 2)))));
    expect(rows().map((r) => r[0])).toEqual([
      'Subagent: Fix schematic power nets in import: waiting for permission',
      'Subagent: Reply with number',
    ]);
    await act(async () =>
      subscriber!.onEvent(ev('event.approval.response', 5, (e) => (e.payload.request_id = 'req-3'))),
    );
    expect(rows().map((r) => r[0])).toEqual([
      'Subagent: Fix schematic power nets in import: Running Verify the final sample runs are byte-identical',
      'Subagent: Reply with number',
    ]);
  });

  it("gives a Codex subagent's line no history to open", async () => {
    const { api, app } = setup('running', { runtime: 'codex', subagents: 1, history: HISTORY.slice(0, 3) });
    await mount(app);
    const subagent = { task_id: 'th-child', description: 'brain', duration_ms: 1000, call_id: 'call_1', stoppable: true };
    await act(async () => subscriber!.onEvent(live((e) => (e.payload.agents = [subagent]))));
    expect(rows()).toHaveLength(1);
    expect(root.querySelector('button.live-agents-opens')).toBeNull();
    expect(api.subagentHistory).not.toHaveBeenCalled();
  });

  // Since 0.181: what the subagent has done, under its line, as the feed draws it.
  it("opens a subagent's history under its line, fetches it again, closes it, and it goes with the line", async () => {
    // Its `Agent` call is not among the loaded events (a subagent's subagent, or one started
    // long ago): its line opens all the same.
    const { api, app } = setup('running', { subagents: 1, background_tasks: 1, history: HISTORY.slice(0, 3) });
    await mount(app);
    const step = (name: string, id: string, payload: unknown) =>
      ev(name, 0, (e) => {
        delete e.seq;
        e.event_id = `0199f3a2-7c10-7000-8000-0000000002${id}`;
        e.payload = payload;
      });
    const page = {
      events: [
        step('event.agent.thinking', 'e1', { text: 'The nets come from the netlist.' }),
        step('event.tool.call', 'e2', { call_id: 'toolu_s1', tool: 'Bash', args_preview: '{"command":"cargo test -p import"}' }),
        step('event.tool.result', 'e3', { call_id: 'toolu_s1', result_preview: 'test result: ok', error: false }),
      ],
      truncated: false,
    };
    // A new body each time, as parsed from the hub's answer.
    api.subagentHistory.mockImplementation(async () => ({ ...page }));
    const subagent = { task_id: 'a52af2b436ded4cea', description: 'Fix the nets', duration_ms: 1000, call_id: 'toolu_ag' };
    const command = { task_id: 'b2st7oc3z', description: 'Full run over 1000 boards', duration_ms: 65_000, call_id: 'toolu_bg', kind: 'command' as const };
    await act(async () => subscriber!.onEvent(live((e) => (e.payload.agents = [subagent, command]))));
    // The subagent's line opens; the command's is no button.
    const opens = [...root.querySelectorAll<HTMLButtonElement>('button.live-agents-opens')];
    expect(opens.map((b) => b.querySelector('.live-agents-task')!.textContent)).toEqual(['Fix the nets']);
    expect(rows()).toHaveLength(2);
    const panel = () => $('.live-agents li .live-agents-history');
    const flush = () => act(async () => void (await vi.advanceTimersByTimeAsync(0)));
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
    try {
      await act(async () => opens[0].click());
      await flush();
      expect(api.subagentHistory).toHaveBeenCalledWith('s1', 'a52af2b436ded4cea', undefined);
      expect(opens[0].getAttribute('aria-expanded')).toBe('true');
      expect(panel()!.querySelector('.thinking summary')!.textContent).toContain('The nets come from the netlist.');
      expect(panel()!.querySelector('.tool-group.tool-ok .tool-peek')!.textContent).toContain('cargo test -p import');
      expect(panel()!.querySelector('.msg-agent')).toBeNull();

      // Fetched again 2 s after the answer, the new step at the bottom.
      page.events = [...page.events, step('event.agent.message', 'e4', { text: 'The import keeps the power nets.', final: false })];
      await act(async () => void (await vi.advanceTimersByTimeAsync(2000)));
      expect(api.subagentHistory).toHaveBeenCalledTimes(2);
      expect(panel()!.querySelector('.feed-block:last-child .msg-agent')!.textContent).toContain('The import keeps the power nets.');

      // A second click closes it, and nothing is fetched any more.
      await act(async () => opens[0].click());
      expect(panel()).toBeNull();
      await act(async () => void (await vi.advanceTimersByTimeAsync(6000)));
      expect(api.subagentHistory).toHaveBeenCalledTimes(2);

      // Open again: the subagent ends, its line goes and the history with it.
      await act(async () => opens[0].click());
      await flush();
      expect(panel()).not.toBeNull();
      await act(async () => subscriber!.onEvent(live((e) => (e.payload.agents = [command]))));
      expect(panel()).toBeNull();
      expect(rows().map((r) => r[0])).toEqual(['Command: Full run over 1000 boards']);
      const calls = api.subagentHistory.mock.calls.length;
      await act(async () => void (await vi.advanceTimersByTimeAsync(6000)));
      expect(api.subagentHistory).toHaveBeenCalledTimes(calls);
      // Continued later under the same id, its line comes back closed.
      await act(async () => subscriber!.onEvent(live((e) => (e.payload.agents = [subagent, command]))));
      expect(root.querySelector('button.live-agents-opens')!.getAttribute('aria-expanded')).toBe('false');
      expect(panel()).toBeNull();
    } finally {
      vi.useRealTimers();
    }
  });

  it("a subagent's history is quotable too: the Quote button over the composer takes the selection there", async () => {
    const { api, app } = setup('running', { subagents: 1, background_tasks: 1, history: HISTORY.slice(0, 3) });
    await mount(app);
    api.subagentHistory.mockImplementation(async () => ({
      events: [
        ev('event.agent.message', 0, (e) => {
          delete e.seq;
          e.event_id = '0199f3a2-7c10-7000-8000-0000000002e4';
          e.payload = { text: 'The import keeps the power nets.', final: false };
        }),
      ],
      truncated: false,
      task: 'Check the power nets.',
    }));
    await act(async () => subscriber!.onEvent(live((e) => (e.payload.agents = [{ task_id: 'a52af2b436ded4cea', description: 'Fix the nets', duration_ms: 1000, call_id: 'toolu_ag' }]))));
    await act(async () => void root.querySelector<HTMLButtonElement>('button.live-agents-opens')!.click());
    await act(async () => void (await new Promise((r) => setTimeout(r, 0))));
    const panel = $('.live-agents-history')!;
    const text = document.createTreeWalker(panel, NodeFilter.SHOW_TEXT);
    let node: Node | null = text.nextNode();
    while (node && node.textContent !== 'The import keeps the power nets.') node = text.nextNode();
    expect($('.composer-row .btn-quote')).toBeNull();
    await act(async () => {
      const r = document.createRange();
      r.setStart(node!, 4);
      r.setEnd(node!, 10);
      document.getSelection()!.removeAllRanges();
      document.getSelection()!.addRange(r);
      document.dispatchEvent(new Event('selectionchange'));
    });
    // The message's own strip is Copy alone.
    expect([...panel.querySelectorAll('.msg-agent .msg-buttons button')].map((b) => b.getAttribute('aria-label'))).toEqual(['Copy']);
    await act(async () => void $('.composer-row .btn-quote')!.click());
    expect(($('.composer-input') as HTMLTextAreaElement).value).toBe('> import\n\n');
    // The prompt at the history's top is quoted as its steps are, without its "Prompt" label.
    const label = panel.querySelector('.live-agents-prompt > .live-agents-note')!;
    const prompt = panel.querySelector('.subagent-prompt p')!;
    await act(async () => {
      const r = document.createRange();
      r.setStart(label.firstChild!, 0);
      r.setEnd(prompt.firstChild!, prompt.firstChild!.textContent!.length);
      document.getSelection()!.removeAllRanges();
      document.getSelection()!.addRange(r);
      document.dispatchEvent(new Event('selectionchange'));
    });
    await act(async () => void $('.composer-row .btn-quote')!.click());
    const value = ($('.composer-input') as HTMLTextAreaElement).value;
    expect(value).toContain('> Check the power nets.');
    expect(value).not.toContain('Prompt');
  });

  it('fetches an open history again after its last event, appends what came since, and takes a whole page in its place', async () => {
    const { api, app } = setup('running', { subagents: 1 });
    await mount(app);
    const said = (id: string, text: string) =>
      ev('event.agent.message', 0, (e) => {
        delete e.seq;
        e.event_id = `0199f3a2-7c10-7000-8000-0000000002${id}`;
        e.payload = { text, final: false };
      });
    const replies: SubagentHistory[] = [
      { events: [said('e1', 'One.'), said('e2', 'Two.')], truncated: false },
      // What came after e2, with e2 again.
      { events: [said('e2', 'Two.'), said('e3', 'Three.')], truncated: false, continues: true },
      // Nothing new.
      { events: [], truncated: false, continues: true },
      // e3 is no longer in the worker's page: the whole page.
      { events: [said('e8', 'Eight.'), said('e9', 'Nine.')], truncated: true },
    ];
    api.subagentHistory.mockImplementation(async () => replies.shift()!);
    const subagent = { task_id: 'a52af2b436ded4cea', description: 'Fix the nets', duration_ms: 1000 };
    await act(async () => subscriber!.onEvent(live((e) => (e.payload.agents = [subagent]))));
    const panel = () => $('.live-agents li .live-agents-history')!;
    const texts = () => [...panel().querySelectorAll('.msg-agent > .text')].map((m) => m.textContent!.trim());
    const tick = (ms: number) => act(async () => void (await vi.advanceTimersByTimeAsync(ms)));
    // The `after` of the latest fetch.
    const after = () => api.subagentHistory.mock.lastCall![2];
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
    try {
      await act(async () => root.querySelector<HTMLButtonElement>('button.live-agents-opens')!.click());
      await tick(0);
      expect(after()).toBeUndefined();
      expect(texts()).toEqual(['One.', 'Two.']);
      await tick(2000);
      expect(after()).toBe('0199f3a2-7c10-7000-8000-0000000002e2');
      expect(texts()).toEqual(['One.', 'Two.', 'Three.']);
      const shown = panel().innerHTML;
      await tick(2000);
      expect(after()).toBe('0199f3a2-7c10-7000-8000-0000000002e3');
      expect(panel().innerHTML).toBe(shown);
      await tick(2000);
      expect(after()).toBe('0199f3a2-7c10-7000-8000-0000000002e3');
      expect(texts()).toEqual(['Eight.', 'Nine.']);
      expect(panel().querySelector('.live-agents-note')!.textContent).toBe('Earlier steps are not shown.');
    } finally {
      vi.useRealTimers();
    }
  });

  it('opens a history with the subagent\'s prompt first, and keeps it when a page that continues comes', async () => {
    const { api, app } = setup('running', { subagents: 1 });
    await mount(app);
    const said = (id: string, text: string) =>
      ev('event.agent.message', 0, (e) => {
        delete e.seq;
        e.event_id = `0199f3a2-7c10-7000-8000-0000000002${id}`;
        e.payload = { text, final: false };
      });
    const replies: SubagentHistory[] = [
      // A task and no event yet: no "Nothing yet.".
      { events: [], truncated: false, task: '## Plan\n\n- fix the nets' },
      { events: [said('e1', 'One.')], truncated: false, continues: true },
      { events: [said('e2', 'Two.')], truncated: false, continues: true },
    ];
    api.subagentHistory.mockImplementation(async () => replies.shift() ?? { events: [], truncated: false, continues: true });
    // The box shows 300 px of the 900 its prompt and steps take.
    vi.spyOn(HTMLElement.prototype, 'scrollHeight', 'get').mockImplementation(function (this: HTMLElement) {
      return this.classList.contains('live-agents-history') ? 900 : 0;
    });
    vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockImplementation(function (this: HTMLElement) {
      return this.classList.contains('live-agents-history') ? 300 : 0;
    });
    const subagent = { task_id: 'a52af2b436ded4cea', description: 'Fix the nets', duration_ms: 1000 };
    await act(async () => subscriber!.onEvent(live((e) => (e.payload.agents = [subagent]))));
    const panel = () => $('.live-agents li .live-agents-history')!;
    const tick = (ms: number) => act(async () => void (await vi.advanceTimersByTimeAsync(ms)));
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
    try {
      await act(async () => root.querySelector<HTMLButtonElement>('button.live-agents-opens')!.click());
      await tick(0);
      // In the feed, as the steps, so that it is quoted as they are.
      expect(panel().querySelector('.live-agents-feed > .live-agents-prompt > .live-agents-note')!.textContent).toBe('Prompt');
      expect(panel().querySelector('.subagent-prompt h2')!.textContent).toBe('Plan');
      expect(panel().querySelector('.subagent-prompt-cut')).toBeNull();
      expect(panel().textContent).not.toContain('Nothing yet.');
      // No step yet: the prompt shows from its start, not from its end.
      expect(panel().scrollTop).toBe(0);
      await tick(2000);
      expect(panel().querySelector('.msg-agent > .text')!.textContent!.trim()).toBe('One.');
      expect(panel().querySelector('.subagent-prompt li')!.textContent).toBe('fix the nets');
      expect(panel().textContent).not.toContain('Nothing yet.');
      // The first step does not take a prompt taller than the box away while it is read.
      expect(panel().scrollTop).toBe(0);
      // Scrolled to the bottom, the box follows the steps again.
      await act(async () => {
        panel().scrollTop = 600;
        panel().dispatchEvent(new Event('scroll'));
      });
      await tick(2000);
      expect([...panel().querySelectorAll('.msg-agent > .text')].map((t) => t.textContent!.trim())).toEqual(['One.', 'Two.']);
      expect(panel().scrollTop).toBe(900);
    } finally {
      vi.useRealTimers();
      vi.restoreAllMocks();
    }
  });

  it("goes to a history's bottom with the first step when its prompt fits in the box", async () => {
    const { api, app } = setup('running', { subagents: 1 });
    await mount(app);
    const replies: SubagentHistory[] = [
      { events: [], truncated: false, task: 'Fix the nets.' },
      {
        events: [
          ev('event.agent.message', 0, (e) => {
            delete e.seq;
            e.event_id = '0199f3a2-7c10-7000-8000-0000000002e1';
            e.payload = { text: 'One.', final: false };
          }),
        ],
        truncated: false,
        continues: true,
      },
    ];
    api.subagentHistory.mockImplementation(async () => replies.shift() ?? { events: [], truncated: false, continues: true });
    vi.spyOn(HTMLElement.prototype, 'scrollHeight', 'get').mockImplementation(function (this: HTMLElement) {
      return this.classList.contains('live-agents-history') ? (this.querySelector('.msg-agent') ? 400 : 200) : 0;
    });
    vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockImplementation(function (this: HTMLElement) {
      return this.classList.contains('live-agents-history') ? 300 : 0;
    });
    const subagent = { task_id: 'a52af2b436ded4cea', description: 'Fix the nets', duration_ms: 1000 };
    await act(async () => subscriber!.onEvent(live((e) => (e.payload.agents = [subagent]))));
    const panel = () => $('.live-agents li .live-agents-history')!;
    const tick = (ms: number) => act(async () => void (await vi.advanceTimersByTimeAsync(ms)));
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
    try {
      await act(async () => root.querySelector<HTMLButtonElement>('button.live-agents-opens')!.click());
      await tick(0);
      expect(panel().scrollTop).toBe(0);
      await tick(2000);
      expect(panel().scrollTop).toBe(400);
    } finally {
      vi.useRealTimers();
      vi.restoreAllMocks();
    }
  });

  it("follows the first steps when its prompt was read to the bottom before them", async () => {
    const { api, app } = setup('running', { subagents: 1 });
    await mount(app);
    const replies: SubagentHistory[] = [
      { events: [], truncated: false, task: '## Plan\n\n- fix the nets' },
      // Polls with no step yet are whole pages again.
      { events: [], truncated: false, task: '## Plan\n\n- fix the nets' },
      {
        events: [
          ev('event.agent.message', 0, (e) => {
            delete e.seq;
            e.event_id = '0199f3a2-7c10-7000-8000-0000000002e1';
            e.payload = { text: 'One.', final: false };
          }),
        ],
        truncated: false,
        task: '## Plan\n\n- fix the nets',
      },
    ];
    api.subagentHistory.mockImplementation(async () => replies.shift() ?? { events: [], truncated: false, continues: true });
    vi.spyOn(HTMLElement.prototype, 'scrollHeight', 'get').mockImplementation(function (this: HTMLElement) {
      return this.classList.contains('live-agents-history') ? 900 : 0;
    });
    vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockImplementation(function (this: HTMLElement) {
      return this.classList.contains('live-agents-history') ? 300 : 0;
    });
    const subagent = { task_id: 'a52af2b436ded4cea', description: 'Fix the nets', duration_ms: 1000 };
    await act(async () => subscriber!.onEvent(live((e) => (e.payload.agents = [subagent]))));
    const panel = () => $('.live-agents li .live-agents-history')!;
    const tick = (ms: number) => act(async () => void (await vi.advanceTimersByTimeAsync(ms)));
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
    try {
      await act(async () => root.querySelector<HTMLButtonElement>('button.live-agents-opens')!.click());
      await tick(0);
      expect(panel().scrollTop).toBe(0);
      await act(async () => {
        panel().scrollTop = 600;
        panel().dispatchEvent(new Event('scroll'));
      });
      await tick(2000);
      expect(panel().querySelector('.msg-agent')).toBeNull();
      await tick(2000);
      expect(panel().querySelector('.msg-agent > .text')!.textContent!.trim()).toBe('One.');
      expect(panel().scrollTop).toBe(900);
    } finally {
      vi.useRealTimers();
      vi.restoreAllMocks();
    }
  });

  it('shows a spinner and "Loading…" in an open history until its first page is in', async () => {
    const { api, app } = setup('running', { subagents: 1 });
    await mount(app);
    api.subagentHistory.mockImplementation(() => new Promise(() => {}) as never);
    const subagent = { task_id: 'a52af2b436ded4cea', description: 'Fix the nets', duration_ms: 1000 };
    await act(async () => subscriber!.onEvent(live((e) => (e.payload.agents = [subagent]))));
    await act(async () => root.querySelector<HTMLButtonElement>('button.live-agents-opens')!.click());
    const loading = $('.live-agents-history > .live-agents-note > .loading')!;
    expect(loading.getAttribute('role')).toBe('status');
    expect(loading.textContent).toBe('Loading…');
    expect(loading.querySelector('.spinner')).not.toBeNull();
  });

  it('keeps the newest 200 steps of an open history and says earlier ones are not shown', async () => {
    const { api, app } = setup('running', { subagents: 1 });
    await mount(app);
    const said = (n: number) =>
      ev('event.agent.message', 0, (e) => {
        delete e.seq;
        e.event_id = `0199f3a2-7c10-7000-8000-${n.toString().padStart(12, '0')}`;
        e.payload = { text: `Step ${n}.`, final: false };
      });
    const replies: SubagentHistory[] = [
      { events: Array.from({ length: 199 }, (_, i) => said(i + 1)), truncated: false },
      { events: [said(200), said(201), said(202)], truncated: false, continues: true },
    ];
    api.subagentHistory.mockImplementation(async () => replies.shift() ?? { events: [], truncated: false, continues: true });
    const subagent = { task_id: 'a52af2b436ded4cea', description: 'Fix the nets', duration_ms: 1000 };
    await act(async () => subscriber!.onEvent(live((e) => (e.payload.agents = [subagent]))));
    const panel = () => $('.live-agents li .live-agents-history')!;
    const texts = () => [...panel().querySelectorAll('.msg-agent > .text')].map((m) => m.textContent!.trim());
    const tick = (ms: number) => act(async () => void (await vi.advanceTimersByTimeAsync(ms)));
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
    try {
      await act(async () => root.querySelector<HTMLButtonElement>('button.live-agents-opens')!.click());
      await tick(0);
      expect(texts()).toHaveLength(199);
      expect(panel().querySelector('.live-agents-note')).toBeNull();
      await tick(2000);
      expect(texts()).toHaveLength(200);
      expect([texts()[0], texts()[199]]).toEqual(['Step 3.', 'Step 202.']);
      expect(panel().querySelector('.live-agents-note')!.textContent).toBe('Earlier steps are not shown.');
    } finally {
      vi.useRealTimers();
    }
  });

  it('fetches an open history again only while the page is shown, and at once when it is shown again', async () => {
    const { api, app } = setup('running', { subagents: 1 });
    await mount(app);
    api.subagentHistory.mockImplementation(async () => ({ events: [], truncated: false }));
    const subagent = { task_id: 'a52af2b436ded4cea', description: 'Fix the nets', duration_ms: 1000 };
    await act(async () => subscriber!.onEvent(live((e) => (e.payload.agents = [subagent]))));
    let hidden = false;
    Object.defineProperty(document, 'hidden', { configurable: true, get: () => hidden });
    const visibility = (h: boolean) => {
      hidden = h;
      document.dispatchEvent(new Event('visibilitychange'));
    };
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
    try {
      await act(async () => root.querySelector<HTMLButtonElement>('button.live-agents-opens')!.click());
      await act(async () => void (await vi.advanceTimersByTimeAsync(0)));
      expect(api.subagentHistory).toHaveBeenCalledTimes(1);
      await act(async () => visibility(true));
      await act(async () => void (await vi.advanceTimersByTimeAsync(10_000)));
      expect(api.subagentHistory).toHaveBeenCalledTimes(1);
      await act(async () => visibility(false));
      await act(async () => void (await vi.advanceTimersByTimeAsync(0)));
      expect(api.subagentHistory).toHaveBeenCalledTimes(2);
      // And on every 2 s again.
      await act(async () => void (await vi.advanceTimersByTimeAsync(2000)));
      expect(api.subagentHistory).toHaveBeenCalledTimes(3);
    } finally {
      vi.useRealTimers();
      delete (document as { hidden?: boolean }).hidden;
    }
  });
});

describe('the request card through the chat', () => {
  it('folds the tool call into the card, explains, and takes Enter', async () => {
    // Asked 42 s before this test, not before the file loaded: the tests ahead of it take time.
    const asked = new Date(Date.now() - 42_000).toISOString();
    const { api, app } = setup('waiting', { history: HISTORY.map((e) => (e.seq === 6 ? { ...e, ts: asked } : e)) });
    await mount(app);
    expect($('.tool-group')).toBeNull();
    expect($('.perm-what')!.textContent).toBe('$ ls /');
    expect($('.perm-note')!.textContent).toBe(
      'A worker rule allows Bash, but Claude Code asked anyway: the path / is outside the working folder ~/work/hqc.',
    );
    expect($('.perm-timer')!.textContent).toMatch(/^waiting 0:4\d$/);
    await act(async () => void document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true })));
    expect(api.approve.mock.calls[0].slice(0, 3)).toEqual(['s1', 'req-1', 'allow']);
  });
});

describe('the request card behind a modal dialog', () => {
  it('hears neither Enter nor Escape while a dialog (the Move session window) is open over the chat', async () => {
    const { api, app } = setup('waiting');
    await mount(app);
    const dialog = document.createElement('section');
    dialog.setAttribute('role', 'dialog');
    dialog.setAttribute('aria-modal', 'true');
    document.body.appendChild(dialog);
    try {
      for (const key of ['Enter', 'Escape']) {
        await act(async () => void document.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true })));
        await act(async () => void dialog.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true })));
      }
      expect(api.approve).not.toHaveBeenCalled();
    } finally {
      dialog.remove();
    }
    // The dialog gone, the card hears Enter again.
    await act(async () => void document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true })));
    expect(api.approve).toHaveBeenCalledTimes(1);
  });

  it('a request that arrives leaves the cursor in an empty field of the dialog', async () => {
    const dialog = document.createElement('section');
    dialog.setAttribute('role', 'dialog');
    dialog.setAttribute('aria-modal', 'true');
    const search = document.createElement('input');
    dialog.appendChild(search);
    document.body.appendChild(dialog);
    try {
      search.focus();
      const { app } = setup('waiting');
      await mount(app);
      expect(document.activeElement).toBe(search);
    } finally {
      dialog.remove();
    }
  });
});

describe("an answer of this client, before the hub's state and events come", () => {
  const enter = () => act(async () => void document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true })));
  const settle = () => act(async () => void (await new Promise((r) => setTimeout(r, 50))));

  it('the pill and the activity line do not wait for the closed request', async () => {
    const { app } = setup('waiting');
    await mount(app);
    await settle();
    expect($('.pill')!.textContent).toBe('Waiting for permission');
    await enter();
    await settle();
    expect($('.pill')!.textContent).toBe('Running');
    expect(root.textContent).not.toContain('Waiting for approval');
    // The call waited 42 s for the answer: it counts as running from the answer, so the line
    // does not name it at once (SPEC §17.1).
    expect($('.live-agents-row')!.textContent).toBe('Main agent: Working');
  });

  it('the Requests list drops a request answered in its chat', async () => {
    const { app } = setup('waiting');
    const asked = HISTORY.find((e) => e.type === 'approval.request') as EventOf<'approval.request'>;
    const open: OpenRequest = { session_id: 's1', request_id: 'req-1', kind: 'approval', address: 'hqc/s1', title: 'hqc', system: false, event: asked, waiting: [] };
    app.setRequests([open]);
    await mount(app);
    await settle();
    await enter();
    await settle();
    expect(app.requests).toEqual([]);
  });

  it('a request closed from another device shows what became of it, not an error', async () => {
    const history = [...HISTORY];
    const { api, app } = setup('waiting', { history });
    await mount(app);
    await settle();
    api.approve.mockImplementation(async () => {
      history.push(ev('event.approval.response', 8, (e) => (e.payload = { request_id: 'req-1', option_id: 'deny', by: 'u2' })));
      throw new ApiError(409, 'the request is already closed', 'request_closed');
    });
    await enter();
    await act(async () => {});
    expect($('.perm .error-text')).toBeNull();
    expect($('.perm-done-row .outcome')!.textContent).toContain('denied');
  });
});

describe('the focus when a request arrives', () => {
  it('leaves an empty field so Enter reaches the card, keeps a field with text', async () => {
    for (const [text, blurred] of [['', true], ['typing a reply', false]] as const) {
      const field = document.createElement('textarea');
      field.value = text;
      document.body.appendChild(field);
      field.focus();
      expect(document.activeElement).toBe(field);
      const { app } = setup('waiting');
      await mount(app);
      expect(document.activeElement === field).toBe(!blurred);
      render(null, root);
      field.remove();
    }
  });
});

describe('the VS Code strip instead of the composer (SPEC §9.3)', () => {
  it('open in VS Code right now: where once, in the pill; the strip says to close it there, no button', async () => {
    const { app } = setup('locked_vscode', { held_by: { entrypoint: 'claude-vscode', status: 'idle' }, history: HISTORY.slice(0, 3) });
    await mount(app);
    expect($('.pill')!.textContent).toBe('In VS Code on drzlo-mac');
    expect($('.pill .pill-dot')).toBeNull();
    expect($('.pill svg')).not.toBeNull();
    // Said once: no "/ VS Code" after the path, no machine of its own.
    const meta = [...$('.chat-meta')!.children].map((c) => c.textContent);
    expect(meta.filter((t) => t?.includes('VS Code'))).toEqual(['In VS Code on drzlo-mac']);
    expect(meta.filter((t) => t?.includes('drzlo-mac'))).toHaveLength(1);
    // Nor a "/" left before the path.
    expect($('.chat-meta .chat-path')!.previousElementSibling!.classList.contains('sep')).toBe(false);
    expect($('.lockbar.lockbar-held')!.textContent).toBe('Close the session in VS Code to write from here.');
    expect($('.lockbar svg')).not.toBeNull();
    expect(button('Take over here')).toBeUndefined();
    expect($('.composer')).toBeNull();
    expect(root.textContent).not.toContain('read-only');
  });

  it('on a phone too the machine is named once, in the pill: "More" has the folder without it', async () => {
    const { app } = setup('locked_vscode', { held_by: { entrypoint: 'claude-vscode', status: 'idle' }, history: HISTORY.slice(0, 3) });
    await mount(app, true);
    expect($('.pill')!.textContent).toBe('In VS Code on drzlo-mac');
    expect($('.chat-meta')!.textContent!.split('drzlo-mac')).toHaveLength(2);
    await act(async () => $('.btn-more')!.click());
    expect($('.menu-place .mono')!.textContent).toBe('~/work/hqc');
    expect($('.lockbar.lockbar-held')).not.toBeNull();
  });

  it('open in Claude Code in a terminal: the pill and the strip name it', async () => {
    const { app } = setup('locked_vscode', { held_by: { entrypoint: 'cli', status: 'busy' }, history: HISTORY.slice(0, 3) });
    await mount(app);
    expect($('.pill')!.textContent).toBe('In Claude Code on drzlo-mac');
    expect($('.lockbar')!.textContent).toBe('Close the session in Claude Code to write from here.');
  });

  it('last driven by VS Code, nobody holds it: "Take over here"', async () => {
    const { api, app } = setup('locked_vscode', { history: HISTORY.slice(0, 3) });
    await mount(app);
    expect($('.pill')!.textContent).toBe('In VS Code on drzlo-mac');
    expect($('.lockbar')!.classList.contains('lockbar-held')).toBe(false);
    expect($('.lockbar-text')!.textContent).toBe('VS Code was the last to run this session.');
    expect($('.composer')).toBeNull();
    await act(async () => button('Take over here')!.click());
    expect(api.takeover).toHaveBeenCalledWith('s1');
  });

  it('a session hqc drives has the composer', async () => {
    const { app } = setup('idle', { history: HISTORY.slice(0, 3) });
    await mount(app);
    expect($('.lockbar')).toBeNull();
    expect($('.composer textarea')).not.toBeNull();
    expect($('.chat-meta')!.textContent).toContain('drzlo-mac');
  });
});

// SPEC 0.161: a question a worker restart cancelled is answered by a message, so only where the
// session takes one (§10.1).
describe('an earlier question of the agent', () => {
  const history = [
    ev('event.clarify.request', 1),
    ev('event.clarify.cancel', 2, (e) => (e.payload.reason = 'worker_restart')),
  ];
  const answer = () => $('.card-clarify button[type=submit]');
  // The first chat of a run may take longer than `mount` waits to show its feed.
  const card = () => vi.waitFor(() => expect($('.card-clarify')).not.toBeNull());

  it('is answered where the composer is', async () => {
    const { app } = setup('idle', { history });
    await mount(app);
    await card();
    expect(answer()).not.toBeNull();
  });

  it('is not in a session VS Code holds', async () => {
    const { app } = setup('locked_vscode', { history });
    await mount(app);
    await card();
    expect(answer()).toBeNull();
  });

  it('is not in an archived session', async () => {
    const { app } = setup('idle', { history });
    app.sessions.set('s1', { ...app.sessions.get('s1')!, archived: true, state: 'archived' });
    await mount(app);
    await card();
    expect(answer()).toBeNull();
  });
});

describe('composer', () => {
  it('is one row: attach, the field with the hint, send; the field grows with its lines', async () => {
    const { app } = setup('idle', { history: HISTORY.slice(0, 3) });
    await mount(app);
    const row = $('.composer .composer-row')!;
    expect([...row.children].map((c) => c.getAttribute('aria-label'))).toEqual(['Attach files', 'Message', 'Send']);
    const area = row.querySelector('textarea')!;
    expect(area.getAttribute('rows')).toBe('1');
    expect(area.getAttribute('placeholder')).toBe('Message · Enter to send, Shift+Enter for a new line');
    expect($('.composer-hint')).toBeNull();
    // One line keeps the stylesheet's height; more lines set it (happy-dom has no layout: the
    // heights are stubbed).
    Object.defineProperty(area, 'clientHeight', { configurable: true, get: () => 36 });
    Object.defineProperty(area, 'scrollHeight', { configurable: true, get: () => (area.value.includes('\n') ? 64 : 36) });
    const type = (v: string) => act(() => {
      area.value = v;
      area.dispatchEvent(new Event('input', { bubbles: true }));
    });
    await type('one');
    expect(area.style.height).toBe('');
    await type('one\ntwo\nthree');
    expect(area.style.height).toBe('64px');
    await type('one');
    expect(area.style.height).toBe('');
  });

  it("holds the form a pixel over its computed height while the field is measured at one line, so the feed above does not lose its bottom", async () => {
    const { app } = setup('idle', { history: HISTORY.slice(0, 3) });
    await mount(app);
    const area = root.querySelector<HTMLTextAreaElement>('.composer textarea')!;
    const form = area.form!;
    const computed = window.getComputedStyle.bind(window);
    vi.spyOn(window, 'getComputedStyle').mockImplementation((el, pseudo) => (el === form ? ({ height: '120.4px' } as CSSStyleDeclaration) : computed(el, pseudo)));
    // The form's min-height at the moment the field's lines are measured.
    const held: string[] = [];
    Object.defineProperty(area, 'clientHeight', { configurable: true, get: () => 36 });
    Object.defineProperty(area, 'scrollHeight', { configurable: true, get: () => (held.push(form.style.minHeight), 64) });
    try {
      await act(() => {
        area.value = 'one\ntwo';
        area.dispatchEvent(new Event('input', { bubbles: true }));
      });
    } finally {
      vi.restoreAllMocks();
    }
    expect(held.at(-1)).toBe('121.4px');
    expect(form.style.minHeight).toBe('');
    expect(area.style.height).toBe('64px');
  });

  it('has the caret when the chat opens on a computer; not on a phone, nor over an open request', async () => {
    const { app } = setup('idle', { history: HISTORY.slice(0, 3) });
    await mount(app);
    expect(document.activeElement).toBe($('.composer textarea'));
    render(null, root);
    const { app: phone } = setup('idle', { history: HISTORY.slice(0, 3) });
    await mount(phone, true);
    expect(document.activeElement!.tagName).not.toBe('TEXTAREA');
    render(null, root);
    // Enter and Esc stay the card's.
    const { app: asked } = setup('waiting');
    await mount(asked);
    expect($('.perm')).not.toBeNull();
    expect(document.activeElement!.tagName).not.toBe('TEXTAREA');
    render(null, root);
    // A chat kept in memory without the request that came while it was closed: the session
    // waits all the same.
    const { app: stale } = setup('waiting', { history: HISTORY.slice(0, 3) });
    await mount(stale);
    expect($('.perm')).toBeNull();
    expect(document.activeElement!.tagName).not.toBe('TEXTAREA');
    render(null, root);
  });

  it('leaves the caret in a field the user went to while the chat loaded', async () => {
    const search = document.createElement('input');
    document.body.appendChild(search);
    search.focus();
    const { app } = setup('idle', { history: HISTORY.slice(0, 3) });
    await mount(app);
    expect(document.activeElement).toBe(search);
    search.remove();
  });

  it('on a phone the same row says only "Message"', async () => {
    const { app } = setup('idle', { history: HISTORY.slice(0, 3) });
    await mount(app, true);
    const row = $('.composer .composer-row')!;
    // The hidden mirror of the field, which measures its lines, is no part of the row's buttons.
    expect([...row.children].filter((c) => !c.classList.contains('composer-mirror')).map((c) => c.getAttribute('aria-label'))).toEqual(['Attach files', 'Message', 'Send']);
    expect(row.querySelector('textarea')!.getAttribute('placeholder')).toBe('Message');
  });

  it("a press on the composer's buttons leaves the focus in the field (a phone keeps its keyboard and the buttons where the tap is)", async () => {
    const { app } = setup('idle', { history: HISTORY.slice(0, 3) });
    await mount(app, true);
    const area = $('.composer textarea') as HTMLTextAreaElement;
    await act(() => {
      area.value = 'deploy';
      area.dispatchEvent(new Event('input', { bubbles: true }));
    });
    area.focus();
    const press = (el: Element) => {
      const e = new MouseEvent('mousedown', { bubbles: true, cancelable: true });
      el.dispatchEvent(e);
      return e.defaultPrevented;
    };
    expect(press($('.composer .btn-send')!)).toBe(true);
    expect(press($('.composer .btn-send svg')!)).toBe(true);
    expect(press($('.composer .btn-attach')!)).toBe(true);
    // The field itself takes the press as always.
    expect(press(area)).toBe(false);
  });

  it("a phone's Send takes the focus from the field (the keyboard goes down), a computer's keeps it", async () => {
    for (const phone of [true, false]) {
      const { app } = setup('idle', { history: HISTORY.slice(0, 3) });
      await mount(app, phone);
      const area = $('.composer textarea') as HTMLTextAreaElement;
      await act(() => {
        area.value = 'deploy';
        area.dispatchEvent(new Event('input', { bubbles: true }));
      });
      area.focus();
      await act(async () => void ($('.composer .btn-send') as HTMLButtonElement).click());
      expect(area.value).toBe('');
      expect(document.activeElement === area).toBe(!phone);
      render(null, root);
    }
  });
});

// SPEC 0.232: `/btw <question>` and `/side <question>` in the composer ask the agent a side
// question; the question and its answer stand as one muted block in the feed.
describe('side questions', () => {
  const area = () => $('.composer-input') as HTMLTextAreaElement;
  const type = (text: string) =>
    act(() => {
      area().value = text;
      area().dispatchEvent(new Event('input', { bubbles: true }));
    });
  const send = () => act(async () => void ($('.composer button[aria-label="Send"]') as HTMLButtonElement).click());
  async function chat() {
    const { app, api } = setup('idle', { history: HISTORY.slice(0, 3) });
    // POST .../side_question: the stored question.
    Object.assign(api, {
      input: vi.fn(() => new Promise(() => {})),
      sideQuestion: vi.fn(async () => ev('event.side.question', 8)),
      uploadArtifact: vi.fn(async () => ({ id: 'a1' })),
    });
    await mount(app);
    return api as unknown as { input: ReturnType<typeof vi.fn>; sideQuestion: ReturnType<typeof vi.fn> };
  }

  it('sends /btw and /side with a question to the side question endpoint, not as a message', async () => {
    const api = await chat();
    await type('/btw Which file are you editing right now?');
    await send();
    await type('/side  and the other one?\n');
    await send();
    expect(api.sideQuestion.mock.calls).toEqual([
      ['s1', 'Which file are you editing right now?'],
      ['s1', 'and the other one?'],
    ]);
    expect(api.input).not.toHaveBeenCalled();
    expect(area().value).toBe('');
  });

  it('sends any other text as a message: /btw alone, a longer command name, a question with a file', async () => {
    const api = await chat();
    await type('/btw');
    await send();
    await type('/btwx why');
    await send();
    await type('/btw with a file');
    const input = $('input[type=file]') as HTMLInputElement;
    Object.defineProperty(input, 'files', { value: [new File(['x'], 'note.txt', { type: 'text/plain' })], configurable: true });
    await act(async () => void input.dispatchEvent(new Event('change', { bubbles: true })));
    await vi.waitFor(() => expect($('.composer-files .attachment-chip')?.textContent).toContain('note.txt'));
    await send();
    expect(api.sideQuestion).not.toHaveBeenCalled();
    expect(api.input.mock.calls.map((c) => c[1])).toEqual(['/btw', '/btwx why', '/btw with a file']);
  });

  it('shows the stored question with "Answering…", then the answer as Markdown in the same block', async () => {
    await chat();
    await type('/btw Which file are you editing right now?');
    await send();
    const block = () => root.querySelectorAll('.side-question');
    expect(block().length).toBe(1);
    expect($('.side-ask')!.textContent).toBe('Which file are you editing right now?');
    expect($('.side-wait')!.textContent).toBe('Answering…');
    await act(async () => subscriber!.onEvent(ev('event.side.answer', 9)));
    expect(block().length).toBe(1);
    expect($('.side-wait')).toBeNull();
    expect($('.side-answer code')!.textContent).toBe('src/main.rs');
    // The answer has no block of its own: the history's blocks and the question's.
    const before = HISTORY.slice(0, 3).filter((e) => e.type !== 'usage').length;
    expect(root.querySelectorAll('.feed-block').length).toBe(before + 1);
  });

  it('shows why there is no answer, and is no message of the agent', async () => {
    await chat();
    await type('/btw Which file are you editing right now?');
    await send();
    await act(async () => subscriber!.onEvent(ev('event.side.answer.error', 9)));
    expect($('.side-error')!.textContent).toBe('Side question cancelled');
    expect($('.side-wait')).toBeNull();
    // Neither the user's bubble nor the agent's text.
    expect($('.side-question')!.closest('.feed-block')!.querySelector('.msg, .bubble')).toBeNull();
  });

  it('says a refusal of the hub in the notice and keeps the feed as it was', async () => {
    const { app, api } = setup('idle', { history: HISTORY.slice(0, 3) });
    Object.assign(api, {
      sideQuestion: vi.fn(async () => {
        throw new ApiError(409, 'the session is paused: resume it to ask its agent', 'paused');
      }),
    });
    await mount(app);
    await type('/btw anything');
    await send();
    await vi.waitFor(() => expect($('.notice')!.textContent).toBe('Not asked: the session is paused: resume it to ask its agent'));
    expect($('.side-question')).toBeNull();
    // The question is back in the field, with its prefix, to send again or edit.
    expect(area().value).toBe('/btw anything');
  });
});

describe('quick messages', () => {
  const MESSAGES = ['Continue', 'Run the tests\nand fix what fails'];
  const area = () => $('.composer-input') as HTMLTextAreaElement;
  const type = (text: string) =>
    act(() => {
      area().value = text;
      area().dispatchEvent(new Event('input', { bubbles: true }));
    });
  /** The user, with `own` as their own quick messages. */
  const userWith = (own: string[]) => ({ id: 'u', email: 'a@b.c', personal_project_id: 'p1', theme: 'warm' as const, look: 'spacious' as const, thinking: 'separate' as const, project_sort: 'custom' as const, new_session_project_id: null, quick_messages: own, reactions: [], agent_reactions: [], agent_reactions_enabled: true, task_tools: false, notify_requests: true, notify_questions: true, notify_finished: true, dictation_stop_phrase: '', models: [] });
  /** A chat whose project has `messages` and whose user has `own`; sending reaches the hub as
   *  `api.input`. */
  async function chat(messages: string[], own: string[] = [], phone = false) {
    const { app, api } = setup('idle', { history: HISTORY.slice(0, 3) });
    app.me = userWith(own);
    app.projects.set('p1', { id: 'p1', name: 'hqc', slug: 'hqc', description: '', is_personal: false, color: 'teal', quick_messages: messages, created_at: '2026-10-01T00:00:00Z' });
    // GET /api/projects/{id}, which opening the list asks for: the hub's list, which another
    // device may have changed.
    Object.assign(api, { input: vi.fn(() => new Promise(() => {})), project: vi.fn(async () => app.project('p1')), me: vi.fn(async () => app.me) });
    await mount(app, phone);
    return api as unknown as { input: ReturnType<typeof vi.fn>; project: ReturnType<typeof vi.fn> };
  }
  const open = () => act(async () => $('.composer .btn-quick')!.click());
  const items = () => [...root.querySelectorAll('button.quick-item')];

  it('is a button after attach on a computer; it opens the messages, each on one line with its whole text as the title', async () => {
    await chat(MESSAGES);
    const row = $('.composer .composer-row')!;
    expect([...row.children].map((c) => c.getAttribute('aria-label'))).toEqual(['Attach files', 'Quick messages', 'Message', 'Send']);
    const button = $('.btn-quick')!;
    expect(button.getAttribute('aria-expanded')).toBe('false');
    expect(button.getAttribute('aria-controls')).toBeNull();
    expect($('.quick-popup')).toBeNull();
    await open();
    expect(button.getAttribute('aria-expanded')).toBe('true');
    expect(button.getAttribute('aria-controls')).toBe('composer-quick');
    expect(items().map((i) => i.textContent)).toEqual(['Continue', 'Run the tests']);
    expect(items().map((i) => i.getAttribute('title'))).toEqual(MESSAGES);
    expect($('.quick-edit')!.textContent).toBe('Edit quick messages: all projects · this project');
    expect([...root.querySelectorAll('.quick-edit a')].map((a) => [a.textContent, a.getAttribute('href')])).toEqual([
      ['all projects', '#/settings/messages'],
      ['this project', '#/p/p1/settings'],
    ]);
    await open();
    expect($('.quick-popup')).toBeNull();
  });

  describe('on a phone', () => {
    const labels = () => [...$('.composer .composer-row')!.children].map((c) => c.getAttribute('aria-label'));
    // The row's visible children, the hidden mirror of the field left out.
    const row = () => [...$('.composer .composer-row')!.children].filter((c) => !c.classList.contains('composer-mirror'));
    const last = () => row()[row().length - 1].getAttribute('aria-label');

    it('stands the bolt before the field while there is nothing to send, and takes it away at the first letter; send stays last', async () => {
      await chat(MESSAGES, [], true);
      expect(row().map((c) => c.getAttribute('aria-label'))).toEqual(['Attach files', 'Quick messages', 'Message', 'Send']);
      expect($('.btn-send')!.hasAttribute('disabled')).toBe(true);
      await type('a');
      expect(row().map((c) => c.getAttribute('aria-label'))).toEqual(['Attach files', 'Message', 'Send']);
      expect($('.btn-quick')).toBeNull();
      expect($('.btn-send')!.hasAttribute('disabled')).toBe(false);
      await type('  ');
      expect(row().map((c) => c.getAttribute('aria-label'))).toEqual(['Attach files', 'Quick messages', 'Message', 'Send']);
      await type('');
      expect(last()).toBe('Send');
    });

    it('has no bolt once a file is attached with no text', async () => {
      await chat(MESSAGES, [], true);
      const input = $('input[type=file]') as HTMLInputElement;
      Object.defineProperty(input, 'files', { value: [new File(['x'], 'note.txt', { type: 'text/plain' })], configurable: true });
      await act(async () => void input.dispatchEvent(new Event('change', { bubbles: true })));
      await vi.waitFor(() => expect($('.composer-files .attachment-chip')?.textContent).toContain('note.txt'));
      expect(last()).toBe('Send');
      expect($('.btn-quick')).toBeNull();
      expect($('.btn-send')!.hasAttribute('disabled')).toBe(false);
    });

    it('closes the open list on the first letter and keeps the field as it was', async () => {
      await chat(MESSAGES, [], true);
      await open();
      expect($('.quick-popup')).not.toBeNull();
      const field = area();
      await type('a');
      expect($('.quick-popup')).toBeNull();
      expect(area()).toBe(field);
    });

    it('has no bolt where there are no quick messages to give (the new session window): send, disabled while empty', async () => {
      root = document.createElement('div');
      document.body.appendChild(root);
      await act(async () => render(<Composer phone onSend={() => {}} />, root));
      expect($('.btn-quick')).toBeNull();
      expect(last()).toBe('Send');
      expect($('.btn-send')!.hasAttribute('disabled')).toBe(true);
    });

    it('keeps the mirror out of reach: hidden from the screen reader and the tab key', async () => {
      await chat(MESSAGES, [], true);
      const mirror = $('.composer-mirror')!;
      expect(mirror.getAttribute('aria-hidden')).toBe('true');
      expect(mirror.getAttribute('tabindex')).toBe('-1');
    });

    it('is the computer\'s row on a computer: the bolt after attach, no mirror', async () => {
      await chat(MESSAGES);
      expect(labels()).toEqual(['Attach files', 'Quick messages', 'Message', 'Send']);
      expect($('.composer-mirror')).toBeNull();
      await type('a');
      expect(labels()).toEqual(['Attach files', 'Quick messages', 'Message', 'Send']);
    });
  });

  it('lists the user\'s own messages first, then the project\'s, a text in both once at the user\'s place', async () => {
    await chat(['Continue', 'Run the tests', 'Continue'], ['Merge', 'Continue']);
    await open();
    expect(items().map((i) => i.textContent)).toEqual(['Merge', 'Continue', 'Run the tests']);
  });

  it('shows the user\'s own messages alone in a project that has none', async () => {
    await chat([], ['Merge']);
    await open();
    expect(items().map((i) => i.textContent)).toEqual(['Merge']);
    expect($('.quick-edit')!.textContent).toBe('Edit quick messages: all projects · this project');
  });

  it('sends the exact text of the pressed message and leaves the typed text and the files alone', async () => {
    const api = await chat(MESSAGES);
    await type('a draft');
    const input = $('input[type=file]') as HTMLInputElement;
    Object.defineProperty(input, 'files', { value: [new File(['x'], 'note.txt', { type: 'text/plain' })], configurable: true });
    await act(async () => void input.dispatchEvent(new Event('change', { bubbles: true })));
    await vi.waitFor(() => expect($('.composer-files .attachment-chip')?.textContent).toContain('note.txt'));
    await open();
    await act(async () => (items()[1] as HTMLElement).click());
    await vi.waitFor(() => expect(api.input).toHaveBeenCalledTimes(1));
    expect(api.input).toHaveBeenCalledWith('s1', MESSAGES[1], expect.any(String), []);
    expect($('.quick-popup')).toBeNull();
    expect(area().value).toBe('a draft');
    expect($('.composer-files .attachment-chip')?.textContent).toContain('note.txt');
  });

  it('closes on Esc and on a press outside it, and keeps the focus in the field', async () => {
    await chat(MESSAGES);
    area().focus();
    await open();
    await act(async () => void document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true })));
    expect($('.quick-popup')).toBeNull();
    await open();
    await act(async () => void $('.feed')!.dispatchEvent(new Event('pointerdown', { bubbles: true })));
    expect($('.quick-popup')).toBeNull();
    // The press on its button and on an item leaves the focus where it is.
    await open();
    for (const el of [$('.btn-quick')!, items()[0]]) {
      const e = new MouseEvent('mousedown', { bubbles: true, cancelable: true });
      el.dispatchEvent(e);
      expect(e.defaultPrevented).toBe(true);
    }
    expect(document.activeElement).toBe(area());
  });

  it('shows the kept list at once on opening and the hub\'s when its answer comes', async () => {
    const { app, api } = setup('idle', { history: HISTORY.slice(0, 3) });
    const project = { id: 'p1', name: 'hqc', slug: 'hqc', description: '', is_personal: false, color: 'teal' as const, quick_messages: ['Continue'], created_at: '2026-10-01T00:00:00Z' };
    app.projects.set('p1', project);
    let answer!: () => void;
    Object.assign(api, {
      project: vi.fn(
        () =>
          new Promise((resolve) => {
            answer = () => resolve({ ...project, quick_messages: ['Continue', 'Added on the phone'] });
          }),
      ),
    });
    await mount(app);
    await open();
    expect((api as unknown as { project: ReturnType<typeof vi.fn> }).project).toHaveBeenCalledWith('p1');
    expect(items().map((i) => i.textContent)).toEqual(['Continue']);
    await act(async () => answer());
    expect(items().map((i) => i.textContent)).toEqual(['Continue', 'Added on the phone']);
  });

  it('asks the hub for the user too on opening, and shows what another device added when the answer comes', async () => {
    const { app, api } = setup('idle', { history: HISTORY.slice(0, 3) });
    app.me = userWith(['Merge']);
    app.projects.set('p1', { id: 'p1', name: 'hqc', slug: 'hqc', description: '', is_personal: false, color: 'teal', quick_messages: ['Continue'], created_at: '2026-10-01T00:00:00Z' });
    let answer!: () => void;
    const me = vi.fn(
      () =>
        new Promise((resolve) => {
          answer = () => resolve(userWith(['Merge', 'Added on the phone']));
        }),
    );
    Object.assign(api, { project: vi.fn(async () => app.project('p1')), me });
    await mount(app);
    expect(me).not.toHaveBeenCalled();
    await open();
    expect(me).toHaveBeenCalledTimes(1);
    expect(items().map((i) => i.textContent)).toEqual(['Merge', 'Continue']);
    await act(async () => answer());
    expect(items().map((i) => i.textContent)).toEqual(['Merge', 'Added on the phone', 'Continue']);
  });

  it('takes only the list from the answer: a theme saved while the hub was asked stays', async () => {
    const { app, api } = setup('idle', { history: HISTORY.slice(0, 3) });
    app.me = userWith(['Merge']);
    let answer!: () => void;
    // The hub's answer was made before the save below, so it still has the old theme.
    const me = vi.fn(
      () =>
        new Promise((resolve) => {
          answer = () => resolve({ ...userWith(['Merge', 'Added on the phone']), theme: 'warm' as const });
        }),
    );
    Object.assign(api, { me });
    const asked = app.refreshUserQuickMessages();
    app.me = { ...app.me, theme: 'graphite' };
    answer();
    await asked;
    expect(app.me.theme).toBe('graphite');
    expect(app.me.quick_messages).toEqual(['Merge', 'Added on the phone']);
  });

  it('is never open together with the list of completions: each closes the other', async () => {
    const { app, api } = setup('idle', { history: HISTORY.slice(0, 3), commands: ['compact', 'context'] });
    app.projects.set('p1', { id: 'p1', name: 'hqc', slug: 'hqc', description: '', is_personal: false, color: 'teal', quick_messages: MESSAGES, created_at: '2026-10-01T00:00:00Z' });
    Object.assign(api, { project: vi.fn(async () => app.project('p1')) });
    await mount(app);
    await type('/co');
    expect($('#composer-commands')).not.toBeNull();
    await open();
    expect($('#composer-commands')).toBeNull();
    expect($('.quick-popup')).not.toBeNull();
    await type('/con');
    expect($('.quick-popup')).toBeNull();
    expect($('#composer-commands')).not.toBeNull();
  });

  it('with no messages says where to add them, with a link to each place', async () => {
    await chat([]);
    await open();
    expect(items()).toEqual([]);
    expect($('.quick-edit')!.textContent).toBe('No quick messages yet — add them in Settings or in project settings');
    expect([...root.querySelectorAll('.quick-edit a')].map((a) => [a.textContent, a.getAttribute('href')])).toEqual([
      ['Settings', '#/settings/messages'],
      ['project settings', '#/p/p1/settings'],
    ]);
  });

  describe('added from a message', () => {
    const TEXT = (HISTORY[0] as EventOf<'user.message'>).payload.text;
    const PROJECT = { id: 'p1', name: 'hqc', slug: 'hqc', description: '', is_personal: false, color: 'teal' as const, created_at: '2026-10-01T00:00:00Z' };
    /** The kept list is `kept`, the hub's is `hub`; `patchProject` answers with the list sent. */
    async function chatWith(kept: string[], hub: string[]) {
      const { app, api } = setup('idle', { history: HISTORY.slice(0, 3) });
      app.projects.set('p1', { ...PROJECT, quick_messages: kept });
      Object.assign(api, {
        project: vi.fn(async () => ({ ...PROJECT, quick_messages: hub })),
        patchProject: vi.fn(async (_id: string, p: { quick_messages: string[] }) => ({ ...PROJECT, quick_messages: p.quick_messages })),
      });
      await mount(app);
      return api as unknown as { project: ReturnType<typeof vi.fn>; patchProject: ReturnType<typeof vi.fn> };
    }
    const button = () => $('.msg-user .btn-to-quick') as HTMLButtonElement;
    const press = () => act(async () => button().click());

    it('a message of the user has the button right before fork; the agent\'s has none', async () => {
      await chatWith([], []);
      const acts = [...$('.msg-user .msg-buttons')!.querySelectorAll('button')];
      expect(acts.map((b) => b.getAttribute('aria-label'))).toEqual(['Copy', 'Add to quick messages', 'Fork from here']);
      expect($('.msg-agent .btn-to-quick')).toBeNull();
    });

    it('adds the text at the end of the hub\'s list, then is a check', async () => {
      const api = await chatWith(['Continue'], ['Continue', 'Added on the phone']);
      expect(button().disabled).toBe(false);
      await press();
      await vi.waitFor(() => expect(api.patchProject).toHaveBeenCalledTimes(1));
      expect(api.project).toHaveBeenCalledWith('p1');
      expect(api.patchProject).toHaveBeenCalledWith('p1', { quick_messages: ['Continue', 'Added on the phone', TEXT] });
      await vi.waitFor(() => expect(button().getAttribute('aria-label')).toBe('In quick messages'));
      expect(button().disabled).toBe(true);
      expect(button().getAttribute('title')).toBe('In quick messages');
    });

    it('a text in the user\'s own list is a check', async () => {
      const { app, api } = setup('idle', { history: HISTORY.slice(0, 3) });
      app.me = userWith([TEXT]);
      app.projects.set('p1', { ...PROJECT, quick_messages: [] });
      Object.assign(api, { project: vi.fn(async () => ({ ...PROJECT, quick_messages: [] })) });
      await mount(app);
      expect(button().getAttribute('aria-label')).toBe('In quick messages');
      expect(button().disabled).toBe(true);
    });

    it('a text already in the list is a check', async () => {
      await chatWith([TEXT], [TEXT]);
      expect(button().getAttribute('aria-label')).toBe('In quick messages');
      expect(button().disabled).toBe(true);
    });

    it('a text another device added meanwhile sends nothing and is a check', async () => {
      const api = await chatWith([], [TEXT]);
      await press();
      await vi.waitFor(() => expect(button().getAttribute('aria-label')).toBe('In quick messages'));
      expect(api.patchProject).not.toHaveBeenCalled();
    });

    it('a refusal of the hub is said, and the button works again', async () => {
      const api = await chatWith([], []);
      api.patchProject.mockRejectedValueOnce(new Error('too long'));
      await press();
      await vi.waitFor(() => expect(root.textContent).toContain('Not added to quick messages: too long'));
      expect(button().disabled).toBe(false);
      await press();
      await vi.waitFor(() => expect(api.patchProject).toHaveBeenCalledTimes(2));
    });
  });
});

describe('phone (Mobile-Session)', () => {
  it('the open request is a bottom sheet in place of the composer, with the text answer', async () => {
    const { api, app } = setup('waiting');
    await mount(app, true);
    expect($('.feed .perm')).toBeNull();
    const sheet = $('.sheet-wrap .perm-sheet')!;
    expect(sheet.querySelector('.perm-title')!.textContent).toBe('Run the command?');
    expect($('.composer')).toBeNull();
    expect($('a[aria-label="Back to sessions"]')!.getAttribute('href')).toBe('#/p/p1');
    expect($('button[aria-label="Stop the agent"]')).not.toBeNull();
    // "More" on a phone also has where it runs and the cost; the model is a pill of the header.
    await act(async () => $('.btn-more')!.click());
    expect($('.menu-info')!.textContent).toContain('drzlo-mac · ~/work/hqc');
    expect($('.menu-info')!.textContent).not.toContain('Opus 5.5');
    expect($('.chat-pills .btn-model-pill')!.textContent).toBe('Opus 5.5');
    await act(async () => $('.btn-more')!.click());

    await act(async () => button('Reply with text instead')!.click());
    const area = sheet.querySelector<HTMLTextAreaElement>('textarea')!;
    await act(() => {
      area.value = 'Leave the root alone';
      area.dispatchEvent(new Event('input', { bubbles: true }));
    });
    await act(async () => button('Deny and send')!.click());
    expect(api.approve).toHaveBeenCalledWith('s1', 'req-1', 'deny', 'Leave the root alone');
  });
});

describe('cost (T27)', () => {
  it('shows the runtime’s session total in the header and each turn’s own cost under it', async () => {
    const history = [
      ev('event.user.message', 1, (e) => (e.payload.artifact_ids = [])),
      ev('event.agent.message', 2),
      ev('event.usage', 3, (e) => (e.payload = { input_tokens: 2, output_tokens: 5, cost_usd: 0.4, session_cost_usd: 44.0 })),
      ev('event.user.message', 4, (e) => ((e.event_id = '0199f3a2-7c10-7000-8000-0000000001c4'), (e.payload.artifact_ids = []))),
      ev('event.agent.message', 5, (e) => (e.event_id = '0199f3a2-7c10-7000-8000-0000000001c5')),
      ev('event.usage', 6, (e) => (e.payload = { input_tokens: 2, output_tokens: 5, cost_usd: 0.401, session_cost_usd: 44.401 })),
    ];
    const { app } = setup('idle', { history, commands: [] });
    await mount(app);
    expect($('.chat-cost')!.textContent).toBe('$44.40 this session');
    const lines = [...root.querySelectorAll('.usage')].map((l) => l.textContent!);
    expect(lines).toHaveLength(2);
    expect(lines[0]).toContain('$0.400');
    expect(lines[1]).toContain('$0.401');
  });

  it('sums cost_usd when no usage has the session total (older events)', async () => {
    const { app } = setup('idle', { commands: [] });
    await mount(app);
    expect($('.chat-cost')!.textContent).toBe('$0.07 this session');
  });
});

describe('the session\'s tokens in the header (SPEC 0.229)', () => {
  const history = [
    ev('event.user.message', 1, (e) => (e.payload.artifact_ids = [])),
    ev('event.agent.message', 2),
    ev('event.usage', 3, (e) => (e.payload = { input_tokens: 2, output_tokens: 5, cost_usd: 2.25, session_cost_usd: 2.25, session_tokens: 3_412_345 })),
  ];

  it('names the tokens after the cost, with the exact number on hover', async () => {
    const { app } = setup('idle', { history, commands: [] });
    await mount(app);
    expect($('.chat-cost')!.textContent).toBe('$2.25 · 3.4M tokens this session');
    expect($('.chat-cost')!.getAttribute('title')).toBe(
      '3,412,345 tokens: input, output, cache reads and cache writes, as the agent counts them for the cost',
    );
  });

  it('shows the tokens of a session on a provider, which has no cost shown', async () => {
    const { app } = setup('idle', { history, commands: [], provider: { id: 'pr1', label: 'Qwen' } });
    await mount(app);
    expect($('.chat-cost')!.textContent).toBe('3.4M tokens this session');
  });

  it('shows the cost alone, with no title, while no usage has the tokens', async () => {
    const { app } = setup('idle', { commands: [] });
    await mount(app);
    expect($('.chat-cost')!.textContent).toBe('$0.07 this session');
    expect($('.chat-cost')!.getAttribute('title')).toBeNull();
  });

  it("sums a room's agents' tokens, an agent on a provider's too", async () => {
    const { app, api } = setup('idle', { room_mode: 'council', commands: [], history: [HISTORY[0]] });
    const room = app.sessions.get('s1')!;
    const member = (id: string, more: Partial<SessionInfo> = {}) =>
      app.sessions.set(id, { ...room, id, title: id, slug: id, room_mode: undefined, room_id: 's1', ...more });
    member('m1');
    member('m2', { provider: { id: 'pr1', label: 'Qwen' } });
    const spent = (id: string, usd: number, tokens: number) => [
      ev('event.usage', 1, (e) => ((e.session_id = id), (e.payload = { input_tokens: 1, output_tokens: 1, cost_usd: usd, session_tokens: tokens }))),
    ];
    const own = (id: string) => (id === 'm1' ? spent(id, 0.3, 1_000_000) : id === 'm2' ? spent(id, 5, 500_000) : id === 's1' ? [HISTORY[0]] : []);
    const page = (id: string) => {
      const events = own(id);
      return { events, invalid: [], maxSeq: events.length ? 1 : 0, minSeq: events.length ? 1 : 0, count: events.length };
    };
    api.events.mockImplementation(async (id: string) => page(id));
    api.eventsBefore.mockImplementation(async (id: string) => page(id));
    await mount(app);
    for (let i = 0; i < 20 && !$('.chat-cost'); i++) await act(async () => void (await new Promise((r) => setTimeout(r, 10))));
    expect($('.chat-cost')!.textContent).toBe('$0.30 · 1.5M tokens this room');
  });

  it('stands in a phone\'s state line, without "this session" and the word after a cost, and not in "More" (SPEC 0.277)', async () => {
    const { app } = setup('idle', { history, commands: [] });
    await mount(app, true);
    expect($('.chat-meta .chat-cost')!.textContent).toBe('$2.25 · 3.4M');
    await act(async () => $('.btn-more')!.click());
    expect($('.menu')).not.toBeNull();
    expect($('.menu')!.textContent).not.toContain('$2.25');
  });

  it('keeps the word on a phone where the tokens stand alone (a session on a provider)', async () => {
    const { app } = setup('idle', { history, commands: [], provider: { id: 'pr1', label: 'Qwen' } });
    await mount(app, true);
    expect($('.chat-meta .chat-cost')!.textContent).toBe('3.4M tokens');
  });

  it('drops the cents from $100 up and counts billions as B', async () => {
    const big = [
      ...history.slice(0, 2),
      ev('event.usage', 3, (e) => (e.payload = { input_tokens: 2, output_tokens: 5, cost_usd: 150.4, session_cost_usd: 3324.84, session_tokens: 8_672_000_000 })),
    ];
    const { app } = setup('idle', { history: big, commands: [] });
    await mount(app);
    expect($('.chat-cost')!.textContent).toBe('$3325 · 8.7B tokens this session');
    expect([...root.querySelectorAll('.usage')].map((l) => l.textContent!).join()).toMatch(/ · \$150(?![.\d])/);
    expect([formatCost(99.994), formatCost(99.996), formatCost(0.0734, true)]).toEqual(['$99.99', '$100', '$0.073']);
    expect([999_499, 999_500, 999_400_000, 999_500_000, 12_345_000_000].map(formatTokens)).toEqual(['999k', '1M', '999M', '1B', '12B']);
  });
});

describe('context and cache in the header (SPEC 0.222)', () => {
  const T0 = Date.parse('2026-11-20T12:00:00Z');
  const usage = (seq: number, at: number, fields: Record<string, number>) =>
    ev('event.usage', seq, (e) => {
      e.ts = new Date(at).toISOString();
      e.payload = { input_tokens: 2, output_tokens: 5, cost_usd: 0.05, ...fields };
    });
  const FULL = { context_tokens: 329_000, context_limit: 967_000, cache_ttl_s: 3600 };
  // The cache ends an hour after the turn: 40 minutes from "now", 20 minutes after it.
  const history = (extra: HqcEvent[] = []) => [HISTORY[0], HISTORY[1], usage(3, T0 - 20 * 60_000, FULL), ...extra];
  const withClock = async (run: () => Promise<void>) => {
    vi.useFakeTimers({ toFake: ['Date', 'setInterval', 'clearInterval'] });
    vi.setSystemTime(T0);
    try {
      await run();
    } finally {
      vi.useRealTimers();
    }
  };
  // Mounted, with the effects that start the clock run (preact runs them after a frame).
  const show = async (app: AppState, phone = false) => {
    await mount(app, phone);
    await act(async () => void (await new Promise((r) => setTimeout(r, 150))));
  };
  const row = () => $('.chat-meta .chat-context');
  const endsAt = new Date(T0 + 40 * 60_000).toLocaleTimeString('en-US', { hour: '2-digit', minute: '2-digit', hourCycle: 'h23' });

  it('shows how full the context is and the cache countdown after the cost; the countdown ticks and ends', async () => {
    await withClock(async () => {
      const { app } = setup('idle', { history: history(), commands: [] });
      await show(app);
      expect([...$('.chat-meta')!.children].map((c) => c.classList[0]).slice(-3)).toEqual(['chat-cost', 'sep', 'chat-context']);
      expect(row()!.textContent).toBe('34% context · cache 40:00');
      expect(row()!.getAttribute('title')).toBe(
        `329k of 967k tokens before auto-compaction\nThe model's cache of this session ends at ${endsAt}; a message after that reads the whole context again`,
      );
      await act(async () => void vi.advanceTimersByTime(1000));
      expect(row()!.textContent).toBe('34% context · cache 39:59');
      // A tick re-renders the item and not the chat: the chat does not read the timeline again.
      const reads = vi.spyOn(Timeline.prototype, 'contextUse');
      await act(async () => void vi.advanceTimersByTime(3000));
      expect(row()!.textContent).toBe('34% context · cache 39:56');
      expect(reads).not.toHaveBeenCalled();
      expect(vi.getTimerCount()).toBeGreaterThan(0);
      reads.mockRestore();
      vi.setSystemTime(T0 + 40 * 60_000);
      await act(async () => void vi.advanceTimersByTime(1000));
      expect(row()!.textContent).toBe('34% context · cache expired');
      // Nothing ticks any more once it is over.
      expect(vi.getTimerCount()).toBe(0);
    });
  });

  it('shows neither part while VS Code holds the session: its turns are not reported', async () => {
    await withClock(async () => {
      const { app } = setup('locked_vscode', { history: history(), commands: [], held_by: { entrypoint: 'claude-vscode', status: 'idle' } });
      await show(app);
      expect(row()).toBeNull();
    });
  });

  it('leaves out a cache end the date cannot hold, and keeps the chat', async () => {
    await withClock(async () => {
      const bad = [HISTORY[0], usage(3, T0 - 60_000, { ...FULL, cache_ttl_s: 1e300 })];
      const { app } = setup('idle', { history: bad, commands: [] });
      await show(app);
      expect(row()!.textContent).toBe('34% context');
      expect(row()!.getAttribute('title')).toBe('329k of 967k tokens before auto-compaction');
    });
  });

  it('keeps the earlier context through a later usage that gives none (the total only)', async () => {
    await withClock(async () => {
      const totalOnly = ev('event.usage', 4, (e) => {
        e.ts = new Date(T0 - 5 * 60_000).toISOString();
        e.payload = { input_tokens: 0, output_tokens: 0, session_cost_usd: 1.5 };
      });
      const { app } = setup('idle', { history: history([totalOnly]), commands: [] });
      await show(app);
      expect(row()!.textContent).toBe('34% context · cache 40:00');
    });
  });

  it('is more than 100 % over the limit, and has no cache part without a TTL', async () => {
    await withClock(async () => {
      const h = [HISTORY[0], usage(3, T0 - 60_000, { context_tokens: 1_000_000, context_limit: 967_000 })];
      const { app } = setup('idle', { history: h, commands: [] });
      await show(app);
      expect(row()!.textContent).toBe('103% context');
      expect(row()!.getAttribute('title')).toBe('1M of 967k tokens before auto-compaction');
    });
  });

  it('hides the cache part while the agent works: the context stays', async () => {
    await withClock(async () => {
      const { app } = setup('running', { history: history(), commands: [] });
      await show(app);
      expect(row()!.textContent).toBe('34% context');
      expect(row()!.getAttribute('title')).toBe('329k of 967k tokens before auto-compaction');
    });
  });

  it('on a phone is short and stands next to the state', async () => {
    await withClock(async () => {
      const { app } = setup('idle', { history: history(), commands: [] });
      await show(app, true);
      expect(row()!.textContent).toBe('34% · cache 40:00');
      expect([...$('.chat-meta')!.children].map((c) => c.classList[0])).toEqual(['state', 'chat-cost', 'chat-context']);
    });
  });

  it('has no cache part for a session on a provider, and nothing in a room', async () => {
    await withClock(async () => {
      const { app } = setup('idle', { history: history(), commands: [], provider: { id: 'pr1', label: 'Proxy' } });
      await show(app);
      expect(row()!.textContent).toBe('34% context');
    });
    await withClock(async () => {
      const { app } = setup('idle', { history: history(), commands: [], room_mode: 'council' });
      await show(app);
      expect(row()).toBeNull();
    });
  });

  it('forgets the context after /clear, and takes the last usage that gives one', async () => {
    await withClock(async () => {
      const cleared = ev('event.system', 4, (e) => (e.payload = { text: 'Conversation cleared', code: 'conversation_cleared' }));
      const { app } = setup('idle', { history: history([cleared]), commands: [] });
      await show(app);
      expect(row()).toBeNull();
      const later = usage(5, T0 - 10 * 60_000, { context_tokens: 500_000, context_limit: 1_000_000 });
      const { app: next } = setup('idle', { history: history([cleared, later]), commands: [] });
      render(null, root);
      await show(next);
      expect(row()!.textContent).toBe('50% context');
    });
  });
});

describe('Compact and send, once the cache has expired (SPEC 0.316)', () => {
  const T0 = Date.parse('2026-11-20T12:00:00Z');
  const usage = (at: number) =>
    ev('event.usage', 3, (e) => {
      e.ts = new Date(at).toISOString();
      e.payload = { input_tokens: 2, output_tokens: 5, cost_usd: 0.05, context_tokens: 329_000, context_limit: 967_000, cache_ttl_s: 3600 };
    });
  // The cache ended 10 minutes ago, or ends in 40.
  const expired = [HISTORY[0], HISTORY[1], usage(T0 - 70 * 60_000)];
  const live = [HISTORY[0], HISTORY[1], usage(T0 - 20 * 60_000)];
  const withClock = async (run: () => Promise<void>) => {
    vi.useFakeTimers({ toFake: ['Date', 'setInterval', 'clearInterval'] });
    vi.setSystemTime(T0);
    try {
      await run();
    } finally {
      vi.useRealTimers();
    }
  };
  const settle = () => act(async () => void (await new Promise((r) => setTimeout(r, 150))));
  const typeIn = (text: string) =>
    act(() => {
      const a = $('.composer-input') as HTMLTextAreaElement;
      a.value = text;
      a.dispatchEvent(new Event('input', { bubbles: true }));
    });
  const compact = () => $('.btn-compact');

  it('shows the button with an expired cache, for a message and not for a command', async () => {
    await withClock(async () => {
      const { app } = setup('idle', { history: expired, commands: [] });
      await mount(app);
      await settle();
      expect(compact(), 'nothing to send').toBeNull();
      await typeIn('go on');
      expect(compact()!.getAttribute('aria-label')).toBe('Compact and send');
      await typeIn('/context');
      expect(compact()).toBeNull();
    });
  });

  it('hides it with a live cache, and shows it once the cache ends, without other activity', async () => {
    // Timers are fake, and the fake clock follows the real one while the chat mounts (its harness
    // polls with timeouts): the cache ends a minute from T0, and only the chat's own timer shows
    // the button once the clock is moved past that.
    vi.useFakeTimers({ toFake: ['Date', 'setTimeout', 'clearTimeout', 'setInterval', 'clearInterval'], shouldAdvanceTime: true });
    vi.setSystemTime(T0);
    try {
      const soon = [HISTORY[0], HISTORY[1], usage(T0 - 3600_000 + 60_000)];
      const { app } = setup('idle', { history: soon, commands: [] });
      await mount(app);
      await typeIn('go on');
      expect(compact()).toBeNull();
      await act(async () => void vi.advanceTimersByTime(61_000));
      expect(compact()).not.toBeNull();
    } finally {
      vi.useRealTimers();
    }
  });

  it('hides it with a live cache', async () => {
    await withClock(async () => {
      const { app } = setup('idle', { history: live, commands: [] });
      await mount(app);
      await settle();
      await typeIn('go on');
      expect(compact()).toBeNull();
    });
  });

  it('hides it for a session on a provider, in a room, and while VS Code holds the session', async () => {
    const cases: Array<[SessionState, Record<string, unknown>]> = [
      ['idle', { provider: { id: 'pr1', label: 'Proxy' } }],
      ['idle', { room_mode: 'council' }],
      ['locked_vscode', { held_by: { entrypoint: 'claude-vscode', status: 'idle' } }],
    ];
    for (const [state, extra] of cases) {
      await withClock(async () => {
        const { app } = setup(state, { history: expired, commands: [], ...extra });
        await mount(app);
        await settle();
        // A session VS Code holds has no input at all.
        if ($('.composer-input')) await typeIn('go on');
        expect(compact(), JSON.stringify(extra)).toBeNull();
        render(null, root);
      });
    }
  });

  it('hides it while the session is paused, waiting or queued: another input reaches the model first', async () => {
    for (const state of ['paused', 'waiting', 'queued'] as const) {
      await withClock(async () => {
        const { app } = setup(state, { history: expired, commands: [] });
        await mount(app);
        await settle();
        await typeIn('go on');
        expect(compact(), state).toBeNull();
        render(null, root);
      });
    }
  });

  it('a press compacts, then sends: the message is cleared from the field', async () => {
    await withClock(async () => {
      const { app } = setup('idle', { history: expired, commands: [] });
      const chat = app.chat('s1');
      const sent = vi.spyOn(chat, 'sendAfterCompact').mockImplementation(() => {});
      await mount(app);
      await settle();
      await typeIn('go on');
      await act(async () => compact()!.click());
      expect(sent).toHaveBeenCalledWith('go on', []);
      expect(($('.composer-input') as HTMLTextAreaElement).value).toBe('');
    });
  });
});

describe('slash command completion (T27)', () => {
  const COMMANDS = ['compact', 'context', 'code-review', 'review', 'anthropic-skills:pdf'];
  const area = () => $('.composer-input') as HTMLTextAreaElement;
  const type = (text: string) =>
    act(() => {
      area().value = text;
      area().dispatchEvent(new Event('input', { bubbles: true }));
    });
  const press = async (key: string, init: KeyboardEventInit = {}) => {
    const e = new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...init });
    await act(() => void area().dispatchEvent(e));
    return e;
  };
  const options = () => [...root.querySelectorAll('.cmd-item')].map((o) => o.textContent);
  const active = () => root.querySelector('.cmd-item.is-active')?.textContent;

  it('lists the commands matching what follows «/», moves with the arrows, inserts with Enter', async () => {
    const { app } = setup('idle', { commands: COMMANDS });
    await mount(app);
    await type('/co');
    expect(options()).toEqual(['/compact', '/context', '/code-review']);
    expect(active()).toBe('/compact');
    expect(area().getAttribute('aria-expanded')).toBe('true');
    expect(area().getAttribute('aria-activedescendant')).toBe('composer-command-0');
    await press('ArrowDown');
    await press('ArrowDown');
    expect(active()).toBe('/code-review');
    await press('ArrowDown');
    expect(active(), 'wraps around').toBe('/compact');
    await press('ArrowUp');
    expect(active()).toBe('/code-review');
    const enter = await press('Enter');
    expect(enter.defaultPrevented).toBe(true);
    expect(area().value).toBe('/code-review ');
    expect(options(), 'closed once a command is chosen').toEqual([]);
  });

  it('Tab inserts, Esc closes until the text changes, other text has no popup', async () => {
    const { app } = setup('idle', { commands: COMMANDS });
    await mount(app);
    await type('/AN');
    expect(options(), 'case does not matter').toEqual(['/anthropic-skills:pdf']);
    await press('Tab');
    expect(area().value).toBe('/anthropic-skills:pdf ');

    await type('/re');
    expect(options()).toEqual(['/review']);
    await press('Escape');
    expect(options()).toEqual([]);
    await type('/rev');
    expect(options(), 'typing on reopens it').toEqual(['/review']);
    await type('/review');
    expect(options(), 'typed in full').toEqual([]);
    await type('please /review');
    expect(options()).toEqual([]);
    await type('/nothing');
    expect(options()).toEqual([]);
  });

  it('a click (a tap on a phone) inserts the command', async () => {
    // Without the open request of HISTORY: on a phone it would take the composer's place.
    const { app } = setup('idle', { commands: COMMANDS, history: HISTORY.slice(0, 3) });
    await mount(app, true);
    await type('/');
    expect(options()).toHaveLength(COMMANDS.length);
    const item = [...root.querySelectorAll<HTMLElement>('.cmd-item')].find((o) => o.textContent === '/review')!;
    await act(() => item.click());
    expect(area().value).toBe('/review ');
  });

  it('shows what the runtime says of each command, asked for when the session came from a list (SPEC 0.162)', async () => {
    const info: SlashCommand[] = [
      { name: 'compact', description: 'Clear conversation history but keep a summary in context', argument_hint: '<instructions>' },
      { name: 'context', description: 'Visualize current context usage' },
    ];
    const { api, app } = setup('idle', { commands: COMMANDS, fetched_info: info });
    await mount(app);
    expect(api.session, 'a list gives no command_info').toHaveBeenCalledTimes(1);
    await type('/co');
    const items = [...root.querySelectorAll('.cmd-item')];
    expect(items[0].querySelector('.cmd-args')?.textContent).toBe('<instructions>');
    expect(items[0].querySelector('.cmd-desc')?.textContent).toBe('Clear conversation history but keep a summary in context');
    expect(items[1].querySelector('.cmd-args'), 'no hint').toBeNull();
    expect(items[1].querySelector('.cmd-desc')?.textContent).toBe('Visualize current context usage');
    expect(items[2].textContent, 'nothing said of it').toBe('/code-review');
    await press('Enter');
    expect(area().value, 'only the name goes in').toBe('/compact ');
  });

  it('matches a namespaced command by the part after «:» (a skill of the hub, hqc:<name>)', async () => {
    const cmds = ['compact', 'hqc:bench', 'benchmark', 'anthropic-skills:pdf', 'hqc:compare'];
    expect(matchCommands(cmds, '/bench'), 'runtime order').toEqual(['hqc:bench', 'benchmark']);
    expect(matchCommands(cmds, '/BE')).toEqual(['hqc:bench', 'benchmark']);
    expect(matchCommands(cmds, '/comp')).toEqual(['compact', 'hqc:compare']);
    expect(matchCommands(cmds, '/pd')).toEqual(['anthropic-skills:pdf']);
    expect(matchCommands(cmds, '/hqc:b')).toEqual(['hqc:bench']);
    expect(matchCommands(['hqc:bench'], '/bench'), 'the name typed in full still offers hqc:<name>').toEqual(['hqc:bench']);
    expect(matchCommands(cmds, '/hqc:bench'), 'typed in full').toEqual([]);
    expect(matchCommands(cmds, '/ench'), 'not in the middle').toEqual([]);
    expect(matchCommands(cmds, '/skills')).toEqual([]);

    const { app } = setup('idle', { commands: cmds });
    await mount(app);
    await type('/bench');
    expect(options()).toEqual(['/hqc:bench', '/benchmark']);
    await press('Enter');
    expect(area().value).toBe('/hqc:bench ');
  });

  it('no list, no popup; an idle session without a list fetches the session again', async () => {
    const { api, app } = setup('idle', { fetched: ['compact'] });
    await mount(app);
    expect(api.session).toHaveBeenCalledTimes(1);
    await type('/c');
    expect(options()).toEqual(['/compact']);

    const empty = setup('running');
    await act(async () => render(null, root));
    await mount(empty.app);
    expect(empty.api.session).not.toHaveBeenCalled();
    await type('/c');
    expect(options()).toEqual([]);
    expect(area().hasAttribute('aria-expanded')).toBe(false);
  });
});

describe('an image in the feed', () => {
  it('is shown from the bytes downloaded, as a data: URL', async () => {
    // happy-dom's observer never fires; a browser without one loads the image at once.
    vi.stubGlobal('IntersectionObserver', undefined);
    const png = new Uint8Array([137, 80, 78, 71]);
    // happy-dom's FileReader reads only its own Blob.
    const fetchImpl = vi.fn(async () =>
      Object.assign(new Response(png), { ok: true, blob: async () => new Blob([png], { type: 'image/png' }) }),
    );
    vi.stubGlobal('fetch', fetchImpl);
    try {
      const pic = ev('event.attachment', 4, (e) => (e.payload.artifact_id = 'img'));
      const { api, app } = setup('idle', { history: [...HISTORY.slice(0, 3), pic] });
      const artifactLink = vi.fn(async (id: string) => ({
        url: `/artifacts/${id}?sig=1`,
        expires_at: new Date(Date.now() + 600_000).toISOString(),
      }));
      const artifact = vi.fn(async (id: string) => ({ id, kind: 'image', name: 'screen.png', mime: 'image/png', size: 10, sha256: '', created_at: '' }));
      Object.assign(api, { artifact, artifactLink });
      const src = () => $('.attachment-image img')?.getAttribute('src');
      await mount(app);
      for (let i = 0; i < 20 && !src(); i++) await act(async () => void (await new Promise((r) => setTimeout(r, 10))));
      expect(src()).toBe('data:image/png;base64,iVBORw==');
      expect(fetchImpl).toHaveBeenCalledWith('/artifacts/img?sig=1');
    } finally {
      vi.unstubAllGlobals();
    }
  });
});

describe('history', () => {
  const long = Array.from({ length: 450 }, (_, i) =>
    ev('event.agent.message', i + 1, (e) => (e.payload.text = `answer ${i + 1}`)),
  );

  // happy-dom lays nothing out: every element is 0 px high. The feed below is taller than its window.
  const tall = () => {
    const h = (px: number) =>
      function (this: HTMLElement) {
        return this.classList.contains('timeline') ? px : 0;
      };
    vi.spyOn(HTMLElement.prototype, 'scrollHeight', 'get').mockImplementation(h(5000));
    vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockImplementation(h(600));
  };
  afterEach(() => {
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  it('stays at the bottom when the window over the feed shrinks (the composer grows, the keyboard opens), unless scrolled up', async () => {
    // The observers the chat makes, by what they watch; happy-dom resizes nothing by itself.
    const watched = new Map<Element, () => void>();
    vi.stubGlobal(
      'ResizeObserver',
      class {
        cb: () => void;
        constructor(cb: () => void) {
          this.cb = cb;
        }
        observe(el: Element) {
          watched.set(el, this.cb);
        }
        disconnect() {}
      },
    );
    let win = 600;
    vi.spyOn(HTMLElement.prototype, 'scrollHeight', 'get').mockImplementation(function (this: HTMLElement) {
      return this.classList.contains('timeline') ? 5000 : 0;
    });
    vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockImplementation(function (this: HTMLElement) {
      return this.classList.contains('timeline') ? win : 0;
    });
    const { app } = setup('idle', { history: long });
    await mount(app);
    const scroller = root.querySelector<HTMLElement>('.timeline')!;
    expect(scroller.scrollTop).toBe(5000);
    // The window is 100 px shorter and the scroll position stayed: the bottom is under the
    // composer until the chat follows.
    win = 500;
    scroller.scrollTop = 4400;
    await act(async () => watched.get(scroller)?.());
    expect(scroller.scrollTop).toBe(5000);
    // Scrolled up, the feed stays where the reader is.
    for (const top of [5000, 3000]) {
      await act(async () => {
        scroller.scrollTop = top;
        scroller.dispatchEvent(new Event('scroll'));
      });
    }
    win = 400;
    await act(async () => watched.get(scroller)?.());
    expect(scroller.scrollTop).toBe(3000);
  });

  it('shows the button to the bottom while scrolled up past two screens; its press goes to the bottom and follows it again', async () => {
    const watched = new Map<Element, () => void>();
    vi.stubGlobal(
      'ResizeObserver',
      class {
        cb: () => void;
        constructor(cb: () => void) {
          this.cb = cb;
        }
        observe(el: Element) {
          watched.set(el, this.cb);
        }
        disconnect() {}
      },
    );
    let height = 5000;
    vi.spyOn(HTMLElement.prototype, 'scrollHeight', 'get').mockImplementation(function (this: HTMLElement) {
      return this.classList.contains('timeline') ? height : 0;
    });
    vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockImplementation(function (this: HTMLElement) {
      return this.classList.contains('timeline') ? 600 : 0;
    });
    const { app } = setup('idle', { history: long });
    await mount(app);
    const scroller = root.querySelector<HTMLElement>('.timeline')!;
    const button = () => root.querySelector<HTMLButtonElement>('.btn-to-bottom');
    expect(scroller.scrollTop).toBe(5000);
    expect(button()).toBeNull();
    // Up by less than 80 px the feed still follows its bottom: no button.
    for (const top of [4400, 4350]) {
      await act(async () => {
        scroller.scrollTop = top;
        scroller.dispatchEvent(new Event('scroll'));
      });
    }
    expect(button()).toBeNull();
    // Let go of the bottom, but less than two screens (1200 px) above it: still no button.
    await act(async () => {
      scroller.scrollTop = 4000;
      scroller.dispatchEvent(new Event('scroll'));
    });
    expect(button()).toBeNull();
    // The feed grows under the reader with no scroll (an answer is written): its bottom is now
    // more than two screens down.
    height = 6000;
    await act(async () => watched.get(scroller)?.());
    expect(scroller.scrollTop).toBe(4000);
    expect(button()).not.toBeNull();
    // A press does not take the focus from the input.
    const down = new MouseEvent('mousedown', { bubbles: true, cancelable: true });
    button()!.dispatchEvent(down);
    expect(down.defaultPrevented).toBe(true);
    // Not on the pointerdown: a cancelled one takes from iOS the mousedown that presses a tap whose
    // end iOS keeps (taps.ts).
    expect(button()!.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true, cancelable: true }))).toBe(true);
    await act(async () => button()!.click());
    expect(scroller.scrollTop).toBe(6000);
    expect(button()).toBeNull();
    // The feed grows again: the chat follows its bottom.
    height = 6600;
    await act(async () => watched.get(scroller)?.());
    expect(scroller.scrollTop).toBe(6600);
    // Scrolled up past two screens and back down by hand, the button comes and goes.
    for (const top of [6000, 3000]) {
      await act(async () => {
        scroller.scrollTop = top;
        scroller.dispatchEvent(new Event('scroll'));
      });
    }
    expect(button()).not.toBeNull();
    await act(async () => {
      scroller.scrollTop = 5990;
      scroller.dispatchEvent(new Event('scroll'));
    });
    expect(button()).toBeNull();
  });

  it('shows the newest page at once and loads the older history behind it', async () => {
    tall();
    const { api, app } = setup('idle', { history: long });
    let older!: () => void;
    const tail = api.eventsBefore.getMockImplementation()!;
    api.eventsBefore.mockImplementationOnce(tail);
    api.eventsBefore.mockImplementationOnce(
      (id, before, limit) => new Promise((r) => (older = () => r(tail(id, before, limit)))),
    );
    await mount(app);
    // The newest page, once it is in: a run that starts with this test pays for the first
    // imports and renders it later than the 50 ms of `mount` (#47).
    for (let i = 0; i < 300 && !root.querySelector('.feed-block'); i++) {
      await act(async () => void (await new Promise((r) => setTimeout(r, 10))));
    }
    expect(api.events).not.toHaveBeenCalled();
    expect(root.querySelector('.feed .empty')).toBeNull();
    expect(api.eventsBefore.mock.calls[1]?.[1]).toBe(351);
    // The last 60 blocks of the newest 100 events.
    const blocks = () => [...root.querySelectorAll<HTMLElement>('.feed-block')];
    expect(blocks().length).toBe(60);
    expect(blocks().at(-1)!.textContent).toContain('answer 450');
    await act(async () => {
      older();
      await new Promise((r) => setTimeout(r, 20));
    });
    // What is on screen stays; scrolling to the top renders more.
    expect(blocks().length).toBe(60);
    const scroller = root.querySelector<HTMLElement>('.timeline')!;
    await act(async () => {
      scroller.scrollTop = 0;
      scroller.dispatchEvent(new Event('scroll'));
    });
    expect(blocks().length).toBe(120);
    expect(blocks()[0].textContent).toContain('answer 331');
  });

  // Every block 10 px high, the window 1000 px: 60 blocks do not fill it, 120 do.
  const blockHigh = () => {
    vi.spyOn(HTMLElement.prototype, 'scrollHeight', 'get').mockImplementation(function (this: HTMLElement) {
      return this.classList.contains('timeline') ? this.querySelectorAll('.feed-block').length * 10 : 0;
    });
    vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockImplementation(function (this: HTMLElement) {
      return this.classList.contains('timeline') ? 1000 : 0;
    });
  };
  const settle = () =>
    act(async () => {
      await new Promise((r) => setTimeout(r, 20));
    });
  const blocks = () => [...root.querySelectorAll<HTMLElement>('.feed-block')];
  /** Past the pages the feed asks for one after another. */
  const until = async (cond: () => boolean) => {
    for (let i = 0; i < 300 && !cond(); i++) await settle();
  };

  it('a feed shorter than its window renders the older history until the window is full', async () => {
    blockHigh();
    const { app } = setup('idle', { history: long });
    await mount(app);
    await until(() => blocks().length >= 160);
    // The newest page holds 100 blocks, which do not fill the window: an older page of 200 loads
    // behind them and 60 more blocks render, past what fills it.
    expect(blocks().length).toBe(160);
    expect(blocks()[0].textContent).toContain('answer 291');
  });

  it('"Requests only" there and back renders the last blocks of the log, not all of it', async () => {
    blockHigh();
    const log = [ev('event.approval.request', 1, (e) => delete e.payload.expires_at), ...long.map((e) => ({ ...e, seq: e.seq! + 1 }))];
    const { app } = setup('idle', { history: log });
    app.sessions.get('s1')!.system = true;
    await mount(app);
    await until(() => blocks().length >= 160);
    expect(blocks().length).toBe(160);
    await act(async () => button('Requests only')!.click());
    await until(() => !!root.querySelector('.perm'));
    expect(root.querySelector('.perm')).not.toBeNull();
    expect(root.querySelector('.feed-note')).toBeNull();
    await act(async () => button('Requests only')!.click());
    await until(() => blocks().length === 120);
    expect(blocks().length).toBe(120);
    expect(blocks().at(-1)!.textContent).toContain('answer 450');
  });

  it('a scroll that lands after the feed grew does not let go of the bottom; a scroll up does', async () => {
    let height = 5000;
    vi.spyOn(HTMLElement.prototype, 'scrollHeight', 'get').mockImplementation(function (this: HTMLElement) {
      return this.classList.contains('timeline') ? height : 0;
    });
    vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockImplementation(function (this: HTMLElement) {
      return this.classList.contains('timeline') ? 600 : 0;
    });
    const { app } = setup('idle', { history: long });
    await mount(app);
    const scroller = root.querySelector<HTMLElement>('.timeline')!;
    const scroll = (top: number) =>
      act(async () => {
        scroller.scrollTop = top;
        scroller.dispatchEvent(new Event('scroll'));
      });
    const next = (seq: number) => act(async () => subscriber!.onEvent(ev('event.agent.message', seq, (e) => (e.payload.text = `more ${seq}`))));
    await scroll(4400);
    // An image loaded: the feed is 400 px taller, and the event of a small shift comes first.
    height = 5400;
    await scroll(4418);
    await next(451);
    expect(scroller.scrollTop).toBe(5400);
    // The user scrolls up: the feed stays where they are.
    await scroll(4000);
    height = 5600;
    await next(452);
    expect(scroller.scrollTop).toBe(4000);
  });

  it('a move up the browser made as the feed got shorter, delivered after it grew again, does not let go of the bottom', async () => {
    let height = 5000;
    vi.spyOn(HTMLElement.prototype, 'scrollHeight', 'get').mockImplementation(function (this: HTMLElement) {
      return this.classList.contains('timeline') ? height : 0;
    });
    vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockImplementation(function (this: HTMLElement) {
      return this.classList.contains('timeline') ? 600 : 0;
    });
    const { app } = setup('idle', { history: long });
    await mount(app);
    const scroller = root.querySelector<HTMLElement>('.timeline')!;
    const scroll = (top: number) =>
      act(async () => {
        scroller.scrollTop = top;
        scroller.dispatchEvent(new Event('scroll'));
      });
    const next = (seq: number) => act(async () => subscriber!.onEvent(ev('event.agent.message', seq, (e) => (e.payload.text = `more ${seq}`))));
    await scroll(4400);
    // The names of four images give way to the images not loaded yet: the feed is 300 px
    // shorter and the browser moves the position up with it. WebKit delivers that scroll after
    // the images loaded and the feed grew 1000 px.
    height = 6000;
    await scroll(4100);
    await next(451);
    expect(scroller.scrollTop).toBe(6000);
    // A scroll up of the user's still lets go.
    await scroll(3000);
    height = 6200;
    await next(452);
    expect(scroller.scrollTop).toBe(3000);
  });

  it('while a wheel gesture goes on, the feed neither follows its bottom nor renders older blocks; both come once it settles', async () => {
    // Every block 100 px high, the window 600 px.
    vi.spyOn(HTMLElement.prototype, 'scrollHeight', 'get').mockImplementation(function (this: HTMLElement) {
      return this.classList.contains('timeline') ? this.querySelectorAll('.feed-block').length * 100 : 0;
    });
    vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockImplementation(function (this: HTMLElement) {
      return this.classList.contains('timeline') ? 600 : 0;
    });
    const { app } = setup('idle', { history: long });
    await mount(app);
    await settle();
    const scroller = root.querySelector<HTMLElement>('.timeline')!;
    expect(blocks().length).toBe(60);
    expect(scroller.scrollTop).toBe(6000);
    const wheel = () =>
      act(async () => {
        scroller.dispatchEvent(new Event('wheel'));
      });
    const gestureEnds = () => act(async () => new Promise((r) => setTimeout(r, 450)));
    // At the bottom: an answer comes in while the trackpad moves; the feed follows it after.
    await wheel();
    await act(async () => subscriber!.onEvent(ev('event.agent.message', 451, (e) => (e.payload.text = 'more 451'))));
    expect(scroller.scrollTop).toBe(6000);
    await gestureEnds();
    expect(scroller.scrollTop).toBe(6100);
    // The browser's scroll event for that move (happy-dom sends none).
    await act(async () => {
      scroller.dispatchEvent(new Event('scroll'));
    });
    // A gesture that held nothing up leaves the feed where it took it, a little above the bottom.
    await wheel();
    await act(async () => {
      scroller.scrollTop = 6050;
      scroller.dispatchEvent(new Event('scroll'));
    });
    await gestureEnds();
    expect(scroller.scrollTop).toBe(6050);
    // Scrolled near the top by the gesture: the older blocks wait for its end, then come in
    // above with what is on screen kept in place.
    await wheel();
    await act(async () => {
      scroller.scrollTop = 300;
      scroller.dispatchEvent(new Event('scroll'));
    });
    expect(blocks().length).toBe(61);
    expect(scroller.scrollTop).toBe(300);
    await gestureEnds();
    expect(blocks().length).toBe(121);
    expect(scroller.scrollTop).toBe(6300);
  });

  it('while a wheel gesture goes on, a resize does not pull the feed to its bottom; it follows once the gesture settles', async () => {
    const watched = new Map<Element, () => void>();
    vi.stubGlobal(
      'ResizeObserver',
      class {
        cb: () => void;
        constructor(cb: () => void) {
          this.cb = cb;
        }
        observe(el: Element) {
          watched.set(el, this.cb);
        }
        disconnect() {}
      },
    );
    let win = 600;
    vi.spyOn(HTMLElement.prototype, 'scrollHeight', 'get').mockImplementation(function (this: HTMLElement) {
      return this.classList.contains('timeline') ? 5000 : 0;
    });
    vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockImplementation(function (this: HTMLElement) {
      return this.classList.contains('timeline') ? win : 0;
    });
    const { app } = setup('idle', { history: long });
    await mount(app);
    const scroller = root.querySelector<HTMLElement>('.timeline')!;
    expect(scroller.scrollTop).toBe(5000);
    await act(async () => {
      scroller.dispatchEvent(new Event('wheel'));
    });
    win = 500;
    scroller.scrollTop = 4400;
    await act(async () => watched.get(scroller)?.());
    expect(scroller.scrollTop).toBe(4400);
    await act(async () => new Promise((r) => setTimeout(r, 450)));
    expect(scroller.scrollTop).toBe(5000);
  });

  it('in Chromium a wheel gesture holds nothing back', async () => {
    vi.spyOn(Object.getPrototypeOf(navigator), 'userAgent', 'get').mockReturnValue(
      'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36',
    );
    vi.spyOn(HTMLElement.prototype, 'scrollHeight', 'get').mockImplementation(function (this: HTMLElement) {
      return this.classList.contains('timeline') ? this.querySelectorAll('.feed-block').length * 100 : 0;
    });
    vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockImplementation(function (this: HTMLElement) {
      return this.classList.contains('timeline') ? 600 : 0;
    });
    const { app } = setup('idle', { history: long });
    await mount(app);
    await settle();
    const scroller = root.querySelector<HTMLElement>('.timeline')!;
    await act(async () => {
      scroller.dispatchEvent(new Event('wheel'));
      scroller.scrollTop = 300;
      scroller.dispatchEvent(new Event('scroll'));
    });
    expect(blocks().length).toBe(120);
  });

  describe("the user's own scroll", () => {
    const CHROMIUM = 'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36';
    // Fake clocks for the settle, `performance.now()` included, after the chat is mounted.
    const clock = () => vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'performance'] });
    const tick = (ms: number) => act(async () => void (await vi.advanceTimersByTimeAsync(ms)));
    const on = (target: EventTarget, e: Event) => act(async () => void target.dispatchEvent(e));
    const touch = (type: string, y?: number) =>
      Object.assign(new Event(type, { bubbles: true }), { touches: y === undefined ? [] : [{ clientY: y }] });
    const pointer = (type: string, pointerType: string) =>
      Object.assign(new Event(type, { bubbles: true }), { pointerId: 1, pointerType, button: 0, ctrlKey: false });
    const scrollTo = (scroller: HTMLElement, top: number) =>
      act(async () => {
        scroller.scrollTop = top;
        scroller.dispatchEvent(new Event('scroll'));
      });
    /** The feed `height()` px high in a 600 px window, the chat mounted at its bottom. */
    async function feedOf(height: () => number) {
      vi.spyOn(HTMLElement.prototype, 'scrollHeight', 'get').mockImplementation(function (this: HTMLElement) {
        return this.classList.contains('timeline') ? height() : 0;
      });
      vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockImplementation(function (this: HTMLElement) {
        return this.classList.contains('timeline') ? 600 : 0;
      });
      const { app } = setup('idle', { history: long });
      await mount(app);
      await settle();
      return root.querySelector<HTMLElement>('.timeline')!;
    }
    const next = (seq: number) => act(async () => subscriber!.onEvent(ev('event.agent.message', seq, (e) => (e.payload.text = `more ${seq}`))));
    const blocksHigh = () => root.querySelectorAll('.feed-block').length * 100;

    it('while the agent writes, a wheel up lets go of the bottom though the feed grew under it', async () => {
      vi.spyOn(Object.getPrototypeOf(navigator), 'userAgent', 'get').mockReturnValue(CHROMIUM);
      let height = 5000;
      const scroller = await feedOf(() => height);
      await scrollTo(scroller, 4400);
      clock();
      try {
        // The wheel, and the answer grows by 200 px before the browser's scroll event for it
        // came: a position set now would drop the rest of the smooth scroll.
        await on(scroller, new WheelEvent('wheel', { deltaY: -100 }));
        height = 5200;
        await next(451);
        expect(scroller.scrollTop).toBe(4400);
        await scrollTo(scroller, 4000);
        height = 5400;
        await next(452);
        await tick(450);
        expect(scroller.scrollTop).toBe(4000);
      } finally {
        vi.useRealTimers();
      }
    });

    it('a wheel down does not let the move up the browser made as the feed changed go of the bottom', async () => {
      let height = 5000;
      const scroller = await feedOf(() => height);
      await scrollTo(scroller, 4400);
      clock();
      try {
        await on(scroller, new WheelEvent('wheel', { deltaY: 100 }));
        // As in the test of the images above: delivered after the feed grew again.
        height = 6000;
        await scrollTo(scroller, 4100);
        await tick(450);
        await next(451);
        expect(scroller.scrollTop).toBe(6000);
      } finally {
        vi.useRealTimers();
      }
    });

    it('a key that scrolls holds the follow back and lets go of the bottom on its way up; a key in a field does neither', async () => {
      vi.spyOn(Object.getPrototypeOf(navigator), 'userAgent', 'get').mockReturnValue(CHROMIUM);
      let height = 5000;
      const scroller = await feedOf(() => height);
      await scrollTo(scroller, 4400);
      const field = root.querySelector<HTMLTextAreaElement>('textarea')!;
      clock();
      try {
        await on(field, new KeyboardEvent('keydown', { key: ' ', bubbles: true }));
        height = 5200;
        await next(451);
        expect(scroller.scrollTop).toBe(5200);
        await scrollTo(scroller, 4600);
        await on(document.body, new KeyboardEvent('keydown', { key: 'PageUp', bubbles: true }));
        height = 5400;
        await next(452);
        expect(scroller.scrollTop).toBe(4600);
        await scrollTo(scroller, 4000);
        await tick(450);
        await next(453);
        expect(scroller.scrollTop).toBe(4000);
      } finally {
        vi.useRealTimers();
      }
    });

    it('the scrollbar held down holds the follow back until it is let go', async () => {
      vi.spyOn(Object.getPrototypeOf(navigator), 'userAgent', 'get').mockReturnValue(CHROMIUM);
      let height = 5000;
      const scroller = await feedOf(() => height);
      await scrollTo(scroller, 4400);
      clock();
      try {
        await on(scroller, pointer('pointerdown', 'mouse'));
        height = 5200;
        await next(451);
        await tick(450);
        expect(scroller.scrollTop).toBe(4400);
        await on(window, pointer('pointerup', 'mouse'));
        await tick(450);
        expect(scroller.scrollTop).toBe(5200);
      } finally {
        vi.useRealTimers();
      }
    });

    it('in WebKit a finger and its fling hold the older blocks back until the scroll settles', async () => {
      const scroller = await feedOf(blocksHigh);
      expect(blocks().length).toBe(60);
      expect(scroller.scrollTop).toBe(6000);
      clock();
      try {
        await on(scroller, touch('touchstart', 100));
        // The browser cancels the finger's pointer once the touch turns into a scroll.
        await on(scroller, pointer('pointercancel', 'touch'));
        await on(scroller, touch('touchmove', 400));
        await scrollTo(scroller, 300);
        // The finger rests on the feed longer than the scroll takes to settle.
        await tick(450);
        expect(blocks().length).toBe(60);
        await on(scroller, touch('touchend'));
        // The fling goes on with scroll events only.
        await tick(300);
        await scrollTo(scroller, 200);
        await tick(300);
        await scrollTo(scroller, 100);
        expect(blocks().length).toBe(60);
        expect(scroller.scrollTop).toBe(100);
        await tick(450);
        expect(blocks().length).toBe(120);
        expect(scroller.scrollTop).toBe(6100);
      } finally {
        vi.useRealTimers();
      }
    });

    it('in WebKit the bounce that comes after the last wheel event holds the older blocks back too', async () => {
      const scroller = await feedOf(blocksHigh);
      clock();
      try {
        await on(scroller, new WheelEvent('wheel', { deltaY: -100 }));
        await scrollTo(scroller, 500);
        await tick(300);
        // The feed hit its top and bounces back, 600 ms after the last wheel event.
        await scrollTo(scroller, 0);
        await tick(300);
        await scrollTo(scroller, 20);
        expect(blocks().length).toBe(60);
        await tick(450);
        expect(blocks().length).toBe(120);
        expect(scroller.scrollTop).toBe(6020);
      } finally {
        vi.useRealTimers();
      }
    });

    it('in WebKit the button to the bottom pressed in a fling goes there at once, and again as the rest of the fling settles', async () => {
      const scroller = await feedOf(() => 5000);
      await scrollTo(scroller, 4400);
      const button = () => root.querySelector<HTMLButtonElement>('.btn-to-bottom');
      clock();
      try {
        await on(scroller, touch('touchstart', 100));
        await on(scroller, touch('touchmove', 400));
        await scrollTo(scroller, 3000);
        await on(scroller, touch('touchend'));
        await scrollTo(scroller, 2000);
        expect(button()).not.toBeNull();
        await act(async () => button()!.click());
        expect(button()).toBeNull();
        expect(scroller.scrollTop).toBe(5000);
        // The fling coasts on up under the button: WebKit drops that position and goes on from
        // where the fling was.
        await tick(50);
        await scrollTo(scroller, 1500);
        await tick(50);
        await scrollTo(scroller, 1200);
        expect(button()).toBeNull();
        expect(scroller.scrollTop).toBe(1200);
        await tick(450);
        expect(scroller.scrollTop).toBe(5000);
        expect(button()).toBeNull();
      } finally {
        vi.useRealTimers();
      }
    });

    it('in WebKit the button to the bottom pressed right after a wheel goes there at once, and the feed stays there', async () => {
      const scroller = await feedOf(() => 5000);
      await scrollTo(scroller, 4400);
      const button = () => root.querySelector<HTMLButtonElement>('.btn-to-bottom');
      clock();
      try {
        await on(scroller, new WheelEvent('wheel', { deltaY: -100 }));
        await scrollTo(scroller, 2000);
        await tick(100);
        expect(button()).not.toBeNull();
        await act(async () => button()!.click());
        expect(scroller.scrollTop).toBe(5000);
        expect(button()).toBeNull();
        // The browser's scroll event for the press; the wheel has stopped.
        await scrollTo(scroller, 5000);
        await tick(450);
        expect(scroller.scrollTop).toBe(5000);
        expect(button()).toBeNull();
      } finally {
        vi.useRealTimers();
      }
    });

    it('the button to the bottom shows, hides and is pressed without the feed rendered again', async () => {
      vi.spyOn(Object.getPrototypeOf(navigator), 'userAgent', 'get').mockReturnValue(CHROMIUM);
      const scroller = await feedOf(() => 5000);
      await scrollTo(scroller, 4400);
      const button = () => root.querySelector<HTMLButtonElement>('.btn-to-bottom');
      let feeds = 0;
      const before = options.diffed;
      options.diffed = (vnode) => {
        if (vnode.type === FeedBlocks) feeds++;
        before?.(vnode);
      };
      // The renders the mount left, done before the scroll: one during it, while the feed follows
      // its bottom, would hold that back to the scroll's end.
      await act(async () => {});
      feeds = 0;
      clock();
      try {
        await on(scroller, new WheelEvent('wheel', { deltaY: -100 }));
        await scrollTo(scroller, 2000);
        expect(button()).not.toBeNull();
        // Pressed while the wheel's scroll still goes on.
        await act(async () => button()!.click());
        expect(scroller.scrollTop).toBe(5000);
        expect(button()).toBeNull();
        // The browser's scroll event for the press, then the scroll settles: the feed is set at
        // its bottom again, still with no render.
        await scrollTo(scroller, 5000);
        await tick(450);
        expect(scroller.scrollTop).toBe(5000);
        expect(feeds).toBe(0);
      } finally {
        options.diffed = before;
        vi.useRealTimers();
      }
    });

    it('a wheel up right after the button to the bottom is a scroll of its own, not taken back to the bottom as it settles', async () => {
      vi.spyOn(Object.getPrototypeOf(navigator), 'userAgent', 'get').mockReturnValue(CHROMIUM);
      const scroller = await feedOf(() => 5000);
      await scrollTo(scroller, 4400);
      const button = () => root.querySelector<HTMLButtonElement>('.btn-to-bottom');
      clock();
      try {
        await on(scroller, new WheelEvent('wheel', { deltaY: -100 }));
        await scrollTo(scroller, 2000);
        await act(async () => button()!.click());
        expect(scroller.scrollTop).toBe(5000);
        // The browser's scroll event for the press, then a new wheel up before the first scroll
        // settled.
        await scrollTo(scroller, 5000);
        await tick(100);
        await on(scroller, new WheelEvent('wheel', { deltaY: -100 }));
        await scrollTo(scroller, 3500);
        await tick(100);
        await scrollTo(scroller, 2500);
        await tick(450);
        expect(scroller.scrollTop).toBe(2500);
        expect(button()).not.toBeNull();
      } finally {
        vi.useRealTimers();
      }
    });
  });
});

describe('read cursor', () => {
  it('an opened chat is read up to its last event, and the session asked for before stays read', async () => {
    const { api, app } = setup('idle');
    const unread = { ...app.sessions.get('s1')!, unread: 1, last_read_seq: 6 };
    app.sessions.set('s1', unread);
    // An idle session without commands is asked for again; the hub counted it before the read.
    let answer!: () => void;
    api.session.mockImplementationOnce(() => new Promise((r) => (answer = () => r({ ...unread, commands: undefined }))));
    await mount(app);
    expect(api.readCursor).toHaveBeenCalledWith('s1', 7);
    expect(app.sessions.get('s1')).toMatchObject({ unread: 0, last_read_seq: 7 });
    await act(async () => {
      answer();
      await new Promise((r) => setTimeout(r, 0));
    });
    expect(app.sessions.get('s1')).toMatchObject({ unread: 0, last_read_seq: 7 });
  });
});

describe('read cursor after Mark as unread', () => {
  it('a chat that reported its events as read reports again once the hub took the cursor back', async () => {
    const { api, app } = setup('idle');
    await mount(app);
    const chat = app.chat('s1');
    chat.markRead();
    expect(api.readCursor).toHaveBeenCalledTimes(1);
    // Nothing new to report while the hub's cursor is where the chat left it.
    chat.markRead();
    expect(api.readCursor).toHaveBeenCalledTimes(1);
    Object.assign(api, { markSessionUnread: vi.fn(async () => ({ last_read_seq: 6, unread: 1 })) });
    await app.markSessionUnread('s1');
    expect(app.sessions.get('s1')).toMatchObject({ unread: 1, last_read_seq: 6 });
    chat.markRead();
    expect(api.readCursor).toHaveBeenCalledTimes(2);
    expect(api.readCursor).toHaveBeenLastCalledWith('s1', 7);
  });

  it('a summary that brings the cursor back, from another client, makes the open chat report again', async () => {
    const { api, app } = setup('idle');
    await mount(app);
    const chat = app.chat('s1');
    chat.markRead();
    expect(api.readCursor).toHaveBeenCalledTimes(1);
    const s = app.sessions.get('s1')!;
    await act(async () =>
      app.mergeSummary([
        {
          session_id: 's1',
          project_id: 'p1',
          title: s.title,
          state: 'idle',
          queue_len: 0,
          unread: 1,
          last_seq: s.last_seq,
          last_read_seq: s.last_read_seq - 1,
        },
      ]),
    );
    chat.markRead();
    expect(api.readCursor).toHaveBeenCalledTimes(2);
  });
});

describe('folded, the thinking written during a text stands under the text (SPEC 0.295)', () => {
  it('a text begun after the thinking rebuilds the feed: the thinking leaves its run for one under the text', async () => {
    const history = [
      ev('event.user.message', 1, (e) => (e.payload.artifact_ids = [])),
      ev('event.tool.call', 2, (e) => (e.payload = { call_id: 'c1', tool: 'Bash', args_preview: '{"command":"ls"}' })),
      ev('event.tool.result', 3, (e) => (e.payload = { ...e.payload, call_id: 'c1', error: false, result_preview: 'out' })),
    ];
    const { app } = setup('running', { history });
    Object.assign(app, { thinkingName: () => 'folded' });
    let push!: (e: HqcEvent) => void;
    (app.socket as unknown as { subscribe: unknown }).subscribe = (_id: string, s: SessionSubscriber) => {
      push = s.onEvent;
      s.onSubscribed?.();
      return () => {};
    };
    await mount(app);
    const delta = (text: string, thinking: boolean) =>
      ev('event.agent.delta', 0, (e) => {
        delete e.seq;
        e.payload = { text, thinking };
      });
    const heads = () => [...root.querySelectorAll('.tool-group-head')].map((h) => h.textContent);
    await act(async () => push(delta('Weighing it', true)));
    // The thinking joins the run of the call before it.
    expect(heads()).toHaveLength(1);
    expect(root.querySelector('.msg-streaming')).toBeNull();
    // The text begins: the thinking is a run of its own, under the text, and nothing else moved.
    await act(async () => push(delta('It is fine.', false)));
    const text = $('.msg-streaming')!;
    const groups = [...root.querySelectorAll('.tool-group-head')];
    expect(groups.map((h) => h.textContent)).toHaveLength(2);
    expect(groups[0].textContent).toContain('1 tool call');
    expect(groups[1].textContent).toContain('Thinking · Weighing it');
    expect(text.compareDocumentPosition(groups[0]) & Node.DOCUMENT_POSITION_PRECEDING).toBeTruthy();
    expect(text.compareDocumentPosition(groups[1]) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  });
});

describe('an input that came while the agent writes (SPEC §6)', () => {
  const first = ev('event.user.message', 1, (e) => (e.payload.artifact_ids = []));
  const meanwhile = (seq: number) =>
    ev('event.user.message', seq, (e) => {
      e.event_id = `0199f3a2-7c10-7000-8000-0000000003${seq}0`;
      e.payload = { text: 'written meanwhile', artifact_ids: [], during_text: true };
    });
  /** The chat of `history`, mounted, with the agent writing a text; `push` brings live events. */
  async function writing(history: HqcEvent[]) {
    const { app, api } = setup('running', { history });
    let push!: (e: HqcEvent) => void;
    (app.socket as unknown as { subscribe: unknown }).subscribe = (_id: string, s: SessionSubscriber) => {
      push = s.onEvent;
      s.onSubscribed?.();
      return () => {};
    };
    await mount(app);
    await act(async () => push(ev('event.agent.delta', 0, (e) => delete e.seq)));
    return { api, push };
  }
  const under = (el: Element) => !!($('.msg-streaming')!.compareDocumentPosition(el) & Node.DOCUMENT_POSITION_FOLLOWING);
  const block = (text: string) => [...root.querySelectorAll('.feed-block')].find((b) => b.textContent?.includes(text))!;

  it('stands under the text being written', async () => {
    const { push } = await writing([first]);
    await act(async () => push(meanwhile(2)));
    expect(under(block('written meanwhile'))).toBe(true);
  });

  it('a side question asked meanwhile stands under the text being written, as a message does (SPEC 0.232)', async () => {
    const { push } = await writing([first]);
    await act(async () =>
      push(ev('event.side.question', 2, (e) => (e.payload = { text: 'a side question meanwhile', during_text: true }))),
    );
    expect(under(block('a side question meanwhile'))).toBe(true);
    await act(async () => push(meanwhile(3)));
    expect(under(block('written meanwhile'))).toBe(true);
  });

  it('a message not stored yet stands under it too', async () => {
    const { api } = await writing([first]);
    Object.assign(api, { input: vi.fn(() => new Promise(() => {})) });
    const area = $('.composer-input') as HTMLTextAreaElement;
    await act(() => {
      area.value = 'not stored yet';
      area.dispatchEvent(new Event('input', { bubbles: true }));
    });
    await act(async () => $('.composer button[type=submit]')!.click());
    expect(under($('.msg-pending')!)).toBe(true);
  });

  it('one queued while the turn runs stands under the text and under the inputs written during it', async () => {
    const { push } = await writing([first]);
    const queued = ev('event.user.message', 2, (e) => {
      e.event_id = '0199f3a2-7c10-7000-8000-000000000320';
      e.payload = { text: 'queued meanwhile', artifact_ids: [] };
      e.delivery = 'pending';
      delete e.delivered_at;
    });
    await act(async () => push(queued));
    await act(async () => push(meanwhile(3)));
    expect(under(block('queued meanwhile'))).toBe(true);
    expect(block('written meanwhile').compareDocumentPosition(block('queued meanwhile')) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(block('queued meanwhile').querySelector('.msg-time')!.textContent).toMatch(/ · queued$/);
  });

  it('one that came during an earlier text stays above it', async () => {
    const answer = ev('event.agent.message', 3, (e) => (e.payload = { text: 'the earlier answer', final: true }));
    const idle = ev('event.status', 4, (e) => (e.payload = { state: 'idle' }));
    await writing([first, meanwhile(2), answer, idle]);
    expect(under(block('written meanwhile'))).toBe(false);
  });

  it('the thinking written after the text being written stands under it, unfolded, above the inputs written meanwhile', async () => {
    const call = ev('event.tool.call', 2);
    const done = ev('event.tool.result', 3, (e) => (e.payload = { call_id: 'toolu_01', result_preview: 'ok', error: false }));
    const { push } = await writing([first, call, done]);
    await act(async () =>
      push(
        ev('event.agent.delta', 0, (e) => {
          delete e.seq;
          e.payload = { text: 'Weighing it', thinking: true };
        }),
      ),
    );
    await act(async () => push(meanwhile(4)));
    const live = $('details.thinking')!;
    expect(live.querySelector('summary')!.textContent).toBe('Thinking · Weighing it');
    expect(under(live)).toBe(true);
    expect(live.compareDocumentPosition(block('written meanwhile')) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  });

  it('one that came during the thinking before the text stays above it', async () => {
    const thought = ev('event.agent.thinking', 3, (e) => (e.payload = { text: 'Checking' }));
    await writing([first, meanwhile(2), thought]);
    expect(under(block('written meanwhile'))).toBe(false);
  });
});

// SPEC §6: the client keeps the chats used most recently in memory.
describe('switching chats', () => {
  /** The socket's subscriptions, each as it was made. */
  function subscriptions(app: AppState) {
    const subs: SessionSubscriber[] = [];
    const subscribe = vi.fn((_id: string, sub: SessionSubscriber) => {
      subs.push(sub);
      sub.onSubscribed?.();
      return () => {};
    });
    Object.assign(app.socket, { subscribe });
    return { subs, subscribe };
  }
  /** `mount`, then what the chat's opening causes: run alone, these tests saw the mount's
   *  effects run only as its `act` ended, before the chat had subscribed. */
  async function mountChat(app: AppState) {
    await mount(app);
    await act(async () => void (await new Promise((r) => setTimeout(r, 20))));
  }

  it('a chat whose first page is not in yet shows a spinner and "Loading…" in the empty feed', async () => {
    const { api, app } = setup('idle');
    api.eventsBefore.mockReturnValue(new Promise(() => {}) as never);
    await mountChat(app);
    const loading = root.querySelector('.feed > .feed-note > .loading.loading-center')!;
    expect(loading.getAttribute('role')).toBe('status');
    expect(loading.textContent).toBe('Loading…');
    expect(loading.querySelector('.spinner')!.getAttribute('aria-hidden')).toBe('true');
    expect(root.querySelectorAll('.feed > .feed-note')).toHaveLength(1);
  });

  it('"Requests only" of a log without requests says "No requests" in the middle of the feed, and not while its first page loads', async () => {
    const { api, app } = setup('idle', { history: [HISTORY[0], HISTORY[1]] });
    app.sessions.get('s1')!.system = true;
    const page = api.eventsBefore.getMockImplementation()!;
    let release!: () => void;
    const held = new Promise<void>((r) => (release = r));
    api.eventsBefore.mockImplementation(async (...a: Parameters<typeof page>) => {
      await held;
      return page(...a);
    });
    await mountChat(app);
    await act(async () => button('Requests only')!.click());
    const notes = () => [...root.querySelectorAll('.feed > .feed-note')].map((n) => n.textContent);
    expect(notes()).toEqual(['Loading…']);
    await act(async () => release());
    await act(async () => void (await new Promise((r) => setTimeout(r, 20))));
    expect(notes()).toEqual(['No requests']);
  });

  it('a chat opened before shows its feed in the first frame, resubscribes after its last seq, then fetches its newest page again', async () => {
    const { api, app } = setup('idle');
    const { subs, subscribe } = subscriptions(app);
    await mountChat(app);
    expect(subs.map((s) => s.afterSeq())).toEqual([7]);
    await act(async () => render(null, root));

    root = document.createElement('div');
    document.body.appendChild(root);
    // No act: the frame before any effect has run.
    render(<Chat app={app} sessionId="s1" />, root);
    expect(root.textContent).not.toContain('Loading…');
    expect(root.querySelector('.feed')!.textContent).toContain('All tests pass.');
    await act(async () => void (await new Promise((r) => setTimeout(r, 100))));
    expect(subs.map((s) => s.afterSeq())).toEqual([7, 7]);
    expect(api.eventsBefore).toHaveBeenCalledTimes(2);
    expect(subscribe.mock.invocationCallOrder[1]).toBeLessThan(api.eventsBefore.mock.invocationCallOrder[1]);
  });

  it('a kept chat takes the delivery the hub changed while it was closed from its newest page, not new events or lastSeq', async () => {
    const input = (delivery?: 'failed') =>
      ev('event.user.message', 1, (e) => {
        e.payload.artifact_ids = [];
        if (delivery) {
          e.delivery = delivery;
          delete e.delivered_at;
        }
      });
    const { api, app } = setup('idle', { history: [input('failed'), ev('event.agent.message', 2)] });
    await mountChat(app);
    expect($('.btn-retry')).not.toBeNull();
    await act(async () => render(null, root));
    // Retried from another device and delivered there, which the hub told no subscription
    // here; and a newer event, which the subscription brings.
    api.eventsBefore.mockImplementation(async () => ({
      events: [input(), ev('event.agent.message', 2), ev('event.agent.message', 3)],
      invalid: [],
      maxSeq: 3,
      minSeq: 1,
      count: 3,
    }));
    await mountChat(app);
    expect($('.btn-retry')).toBeNull();
    const t = app.chat('s1').timeline;
    expect(t.lastSeq).toBe(2);
    expect(t.events().map((e) => e.seq)).toEqual([1, 2]);
  });

  it('a half-written answer does not carry over to the next open: the hub sends it whole', async () => {
    const { app } = setup('idle', { history: HISTORY.slice(0, 3) });
    const { subs } = subscriptions(app);
    const delta = (text: string) =>
      ev('event.agent.delta', 0, (e) => {
        delete e.seq;
        e.payload.text = text;
      });
    await mountChat(app);
    await act(async () => subs[0].onEvent(delta('Hel')));
    expect($('.msg-streaming')!.textContent).toBe('Hel');
    await act(async () => render(null, root));
    await mountChat(app);
    await act(async () => subs[1].onEvent(delta('Hello')));
    expect($('.msg-streaming')!.textContent).toBe('Hello');
  });

  it('a chat closed and opened again while its page loads subscribes once', async () => {
    const { api, app } = setup('idle');
    const { subscribe } = subscriptions(app);
    let page!: () => void;
    const tail = api.eventsBefore.getMockImplementation()!;
    api.eventsBefore.mockImplementationOnce(
      (id, before, limit) => new Promise((r) => (page = () => r(tail(id, before, limit)))),
    );
    const chat = app.chat('s1');
    const first = chat.open();
    chat.close();
    const second = chat.open();
    await vi.waitFor(() => expect(page).toBeTypeOf('function'));
    page();
    await Promise.all([first, second]);
    expect(subscribe).toHaveBeenCalledTimes(1);
  });

  it('keeps the 12 most recently used chats, and never drops an open one', async () => {
    const { app } = setup('idle');
    const open = app.chat('s1');
    await open.open();
    const others = Array.from({ length: 12 }, (_, i) => app.chat(`o${i}`));
    expect(app.chat('s1')).toBe(open);
    expect(open.isOpen).toBe(true);
    expect(app.chat('o11')).toBe(others[11]);
    expect(app.chat('o0')).not.toBe(others[0]);
  });
});

describe('fork', () => {
  it('forks before a message of the user: the new session opens with the message as its draft', async () => {
    const { app, api } = setup('idle');
    await mount(app);
    // The history comes after the device's copy of it was asked for: a few steps more.
    await act(async () => void (await new Promise((r) => setTimeout(r, 20))));
    const forks = [...root.querySelectorAll<HTMLButtonElement>('.btn-fork')];
    // The user's two messages; none on the agent's.
    expect(forks).toHaveLength(2);
    expect(root.querySelector('.msg-agent .btn-fork')).toBeNull();
    await act(async () => {
      forks[1].click();
      await new Promise((r) => setTimeout(r, 10));
    });
    const second = HISTORY[3] as EventOf<'user.message'>;
    expect(api.forkSession).toHaveBeenCalledWith('s1', second.event_id);
    expect(app.sessions.get('s2')!.title).toBe('test 12 (fork)');
    expect(app.draft('s2')).toBe(second.payload.text);
    expect(location.hash).toBe('#/s/s2');
  });

  it('while the hub makes the fork the message says so, and a second click makes no second session', async () => {
    const { app, api } = setup('idle');
    // The hub answers once it has copied the history: seconds for a long session.
    let answer!: () => void;
    const made = await api.forkSession();
    api.forkSession.mockClear();
    location.hash = '';
    api.forkSession.mockImplementationOnce(() => new Promise((r) => (answer = () => r(made))));
    await mount(app);
    const second = HISTORY[3] as EventOf<'user.message'>;
    const fork = () => root.querySelectorAll<HTMLButtonElement>('.btn-fork')[1];
    await act(async () => {
      fork().click();
      await new Promise((r) => setTimeout(r, 10));
    });
    expect($('.forking')?.textContent).toBe(' · forking…');
    expect(fork().disabled).toBe(true);
    // Another request for the same message, as a click that reached the button would make.
    expect(await app.forkSession('s1', second.event_id, second.payload.text)).toBeUndefined();
    expect(api.forkSession).toHaveBeenCalledTimes(1);
    await act(async () => {
      answer();
      await new Promise((r) => setTimeout(r, 10));
    });
    expect($('.forking')).toBeNull();
    expect(fork().disabled).toBe(false);
    expect(location.hash).toBe('#/s/s2');
  });

  it('a fork the hub refuses frees the message: no "forking", the button works, the reason shown', async () => {
    const { app, api } = setup('idle');
    api.forkSession.mockRejectedValueOnce(new Error('boom'));
    await mount(app);
    const fork = () => root.querySelectorAll<HTMLButtonElement>('.btn-fork')[1];
    await act(async () => {
      fork().click();
      await new Promise((r) => setTimeout(r, 10));
    });
    expect($('.forking')).toBeNull();
    expect(fork().disabled).toBe(false);
    expect(root.textContent).toContain('Not forked: boom');
    await act(async () => {
      fork().click();
      await new Promise((r) => setTimeout(r, 10));
    });
    expect(api.forkSession).toHaveBeenCalledTimes(2);
  });

  it('the service session has no fork', async () => {
    const { app } = setup('idle');
    root = document.createElement('div');
    document.body.appendChild(root);
    await act(async () => {
      render(<Chat app={app} sessionId="sys" />, root);
      await new Promise((r) => setTimeout(r, 50));
    });
    expect(root.querySelector('.btn-fork')).toBeNull();
  });
});

describe('draft', () => {
  const area = () => $('.composer-input') as HTMLTextAreaElement;
  const type = (text: string) =>
    act(() => {
      area().value = text;
      area().dispatchEvent(new Event('input', { bubbles: true }));
    });

  it('keeps an unsent message when the chat closes, on this device too, and drops it once sent', async () => {
    let { app } = setup('idle');
    await mount(app);
    await type('not sent yet');
    render(null, root);
    expect(app.draft('s1')).toBe('not sent yet');

    // Another page load reads it from the device.
    ({ app } = setup('idle'));
    await mount(app);
    expect(area().value).toBe('not sent yet');
    await type('');
    expect(app.draft('s1')).toBe('');
    expect(localStorage.getItem('hqc.drafts')).toBe('{}');
  });
});

describe('what an open request card holds', () => {
  const history = [ev('event.clarify.request', 1)];
  const card = () => vi.waitFor(() => expect($('.card-clarify')).not.toBeNull());
  const pick = (sel: string) => act(async () => $(sel)!.click());
  const typeOther = (text: string) =>
    act(() => {
      const f = root.querySelectorAll('.card-clarify fieldset')[0].querySelector<HTMLInputElement>('input[aria-label="Other answer"]')!;
      f.value = text;
      f.dispatchEvent(new Event('input', { bubbles: true }));
    });
  const shown = () => ({
    checked: [...root.querySelectorAll<HTMLInputElement>('.card-clarify input:checked')].map((i) => i.getAttribute('aria-label') ?? i.value),
    other: root.querySelector<HTMLInputElement>('input[aria-label="Other answer"]')!.value,
  });

  it('come back when the chat is opened again, and after a reload, and are dropped once the card closes', async () => {
    let { app } = setup('idle', { history });
    await mount(app);
    await card();
    await pick('input[value="clippy"]');
    await typeOther('something else');
    expect(shown()).toEqual({ checked: ['Other', 'clippy'], other: 'something else' });

    // Leaving the chat unmounts the card.
    render(null, root);
    await mount(app);
    await card();
    expect(shown()).toEqual({ checked: ['Other', 'clippy'], other: 'something else' });

    // Another page load reads them from the device.
    render(null, root);
    ({ app } = setup('idle', { history }));
    await mount(app);
    await card();
    expect(shown()).toEqual({ checked: ['Other', 'clippy'], other: 'something else' });
    expect(JSON.parse(localStorage.getItem('hqc.answers')!)).toHaveProperty(['s1 req-2']);

    // The answer given elsewhere closes the card: nothing is kept for it.
    await act(async () => subscriber!.onEvent(ev('event.clarify.response', 2, (e) => (e.payload.answers = { q1: 'Hub' }))));
    expect($('.card-clarify button[type=submit]')).toBeNull();
    expect(JSON.parse(localStorage.getItem('hqc.answers')!)).toEqual({});
  });

  it('keep an option edited in place when the chat is opened again and after a reload (SPEC 0.294)', async () => {
    let { app } = setup('idle', { history });
    await mount(app);
    await card();
    await pick('input[value="Hub"]');
    const edit = (label: string, text: string) =>
      act(() => {
        const f = $(`textarea[aria-label="${label}"]`) as HTMLTextAreaElement;
        f.value = text;
        f.dispatchEvent(new Event('input', { bubbles: true }));
      });
    const fields = () => [...root.querySelectorAll<HTMLTextAreaElement>('.card-clarify textarea')].map((t) => t.value);
    await edit('Edit “Hub”', 'Hub only');
    await edit('Edit the description of “Hub”', 'the API');
    expect(fields()).toEqual(['Hub only', 'the API']);

    render(null, root);
    await mount(app);
    await card();
    expect(fields()).toEqual(['Hub only', 'the API']);

    render(null, root);
    ({ app } = setup('idle', { history }));
    await mount(app);
    await card();
    expect(fields()).toEqual(['Hub only', 'the API']);
    // Kept on the device, so the field holds a reload only while it is typed into.
    expect($('textarea[aria-label="Edit “Hub”"]')!.hasAttribute('data-kept')).toBe(true);
  });

  it("keeps a permission card's reply to the agent without taking the focus, and drops it once sent", async () => {
    let { api, app } = setup('waiting');
    await mount(app);
    await act(async () => button('Reply with text instead')!.click());
    await act(() => {
      const area = $('.perm-reply textarea') as HTMLTextAreaElement;
      area.value = 'Leave the root alone';
      area.dispatchEvent(new Event('input', { bubbles: true }));
    });
    expect(JSON.parse(localStorage.getItem('hqc.answers')!)).toEqual({ 's1 req-1': { reply: 'Leave the root alone' } });

    // Another page load: the reply's form is open with the text, and the focus is not pulled to it.
    render(null, root);
    ({ api, app } = setup('waiting'));
    await mount(app);
    const area = $('.perm-reply textarea') as HTMLTextAreaElement;
    expect(area.value).toBe('Leave the root alone');
    expect(area.hasAttribute('data-kept')).toBe(true);
    expect(document.activeElement).not.toBe(area);

    await act(async () => {
      button('Deny and send')!.click();
      await new Promise((r) => setTimeout(r, 0));
    });
    expect(api.approve).toHaveBeenCalledWith('s1', 'req-1', 'deny', 'Leave the root alone');
    expect(JSON.parse(localStorage.getItem('hqc.answers')!)).toEqual({});
  });

  it("a phone's sheet shows the next request with its own kept reply once the first is answered", async () => {
    const within = (el: Element, text: string) =>
      [...el.querySelectorAll<HTMLButtonElement>('button')].find((b) => b.textContent?.trim() === text);
    const history = [
      ...HISTORY,
      ev('event.approval.request', 8, (e) => {
        e.event_id = '0199f3a2-7c10-7000-8000-0000000001d8';
        e.payload.request_id = 'req-2';
        e.payload.description = 'Remove the build\nrm -rf target';
        delete e.payload.expires_at;
      }),
    ];
    const { api, app } = setup('waiting', { history });
    await mount(app, true);
    // The first request is the sheet; the second stands in the feed, and a reply is typed there.
    const inFeed = $('.feed .perm')!;
    await act(async () => within(inFeed, 'Reply with text instead')!.click());
    await act(() => {
      const area = inFeed.querySelector<HTMLTextAreaElement>('.perm-reply textarea')!;
      area.value = 'Keep the build';
      area.dispatchEvent(new Event('input', { bubbles: true }));
    });
    await act(async () => {
      within($('.sheet-wrap')!, 'Allow')!.click();
      await new Promise((r) => setTimeout(r, 0));
    });
    expect(api.approve.mock.calls[0].slice(0, 2)).toEqual(['s1', 'req-1']);
    // The sheet is the second request now, with the reply typed on it.
    const area = $('.sheet-wrap .perm-reply textarea') as HTMLTextAreaElement | null;
    expect(area?.value).toBe('Keep the build');
    expect(JSON.parse(localStorage.getItem('hqc.answers')!)).toEqual({ 's1 req-2': { reply: 'Keep the build' } });
  });
});

describe('ArrowUp recalls the own messages', () => {
  const area = () => $('.composer-input') as HTMLTextAreaElement;
  const type = (text: string) =>
    act(() => {
      area().value = text;
      area().dispatchEvent(new Event('input', { bubbles: true }));
    });
  const key = async (k: string, init: KeyboardEventInit = {}) => {
    const e = new KeyboardEvent('keydown', { key: k, bubbles: true, cancelable: true, ...init });
    await act(() => {
      area().dispatchEvent(e);
    });
    return e.defaultPrevented;
  };
  const said = (seq: number, text: string, patch: (e: any) => void = (e) => (e.payload.human = true)) =>
    ev('event.user.message', seq, (e) => {
      e.payload.text = text;
      e.payload.artifact_ids = [];
      delete e.payload.human;
      patch(e);
    });
  const OWN = [
    said(1, 'first'),
    ev('event.agent.message', 2),
    // A schedule's run and a note of the hub are not the owner's typing.
    said(3, 'from a schedule', () => {}),
    said(4, 'second\nof two lines'),
    said(5, 'third'),
    said(6, 'the hub restarted', () => {}),
  ];

  it("walks back through the owner's typed messages, newest first, and forward to the empty field", async () => {
    const { app } = setup('idle', { history: OWN });
    await mount(app);
    app.chat('s1').timeline.addPending('op1', 'not stored yet');
    await act(() => {});
    expect(await key('ArrowUp')).toBe(true);
    expect(area().value).toBe('not stored yet');
    expect(area().selectionStart).toBe('not stored yet'.length);
    await key('ArrowUp');
    expect(area().value).toBe('third');
    await key('ArrowUp');
    expect(area().value).toBe('second\nof two lines');
    // The caret at the end of a message of two lines: ArrowUp moves it to the first line, as
    // always; from there it walks on.
    expect(await key('ArrowUp')).toBe(false);
    area().setSelectionRange(0, 0);
    await key('ArrowUp');
    expect(area().value).toBe('first');
    // The oldest: nothing further.
    expect(await key('ArrowUp')).toBe(false);
    expect(area().value).toBe('first');
    await key('ArrowDown');
    expect(area().value).toBe('second\nof two lines');
    await key('ArrowDown');
    await key('ArrowDown');
    expect(area().value).toBe('not stored yet');
    await key('ArrowDown');
    expect(area().value).toBe('');
    // At the empty field ArrowDown is the field's own.
    expect(await key('ArrowDown')).toBe(false);
    // Nothing was sent, and the draft stayed empty.
    expect(app.draft('s1')).toBe('');
  });

  it('a recalled message edited is an ordinary draft; ArrowUp then is the field\'s own', async () => {
    const { app } = setup('idle', { history: OWN });
    await mount(app);
    await key('ArrowUp');
    expect(area().value).toBe('third');
    await type('third, again');
    expect(app.draft('s1')).toBe('third, again');
    expect(await key('ArrowUp')).toBe(false);
    expect(await key('ArrowDown')).toBe(false);
    expect(area().value).toBe('third, again');
  });

  it('only from an empty field and without modifiers', async () => {
    const { app } = setup('idle', { history: OWN });
    await mount(app);
    await type('typed');
    expect(await key('ArrowUp')).toBe(false);
    expect(area().value).toBe('typed');
    await type('');
    expect(await key('ArrowUp', { shiftKey: true })).toBe(false);
    expect(area().value).toBe('');
  });

  it('leaves ArrowUp to the commands\' list while it is open', async () => {
    const { app } = setup('idle', { history: OWN, commands: ['compact', 'clear'] });
    await mount(app);
    await type('/c');
    expect($('.cmd-popup')).not.toBeNull();
    await key('ArrowUp');
    expect(area().value).toBe('/c');
  });
});

/** The listeners of `selectionchange` the chat registers (the Quote button's, the reactions' panel's), heard as one. */
const hear = (before: (() => void) | undefined, now: () => void) => () => {
  before?.();
  now();
};

describe('Quote', () => {
  const area = () => $('.composer-input') as HTMLTextAreaElement;
  /** The text node of the feed (or of `scope`) that reads `text`. */
  const textNode = (text: string, scope = '.feed') => {
    const w = document.createTreeWalker($(scope)!, NodeFilter.SHOW_TEXT);
    for (let n = w.nextNode(); n; n = w.nextNode()) if (n.textContent === text) return n;
    throw new Error(`no text «${text}»`);
  };
  /** Selects `node`'s text from `from` to `to` (all of it by default), or nothing. */
  const select = (node: Node | null, from = 0, to?: number) =>
    act(async () => {
      const sel = document.getSelection()!;
      sel.removeAllRanges();
      if (node) {
        const r = document.createRange();
        r.setStart(node, from);
        r.setEnd(node, to ?? node.textContent!.length);
        sel.addRange(r);
      }
      document.dispatchEvent(new Event('selectionchange'));
    });
  /** The Quote button over the composer's field. */
  const quoteButton = () => $('.composer-row .btn-quote') as HTMLButtonElement | null;
  const clipboard = () => {
    const writeText = vi.fn(async (_: string) => {});
    vi.stubGlobal('isSecureContext', true);
    Object.defineProperty(window.navigator, 'clipboard', { value: { writeText }, configurable: true });
    return writeText;
  };
  const typeDraft = (text: string) =>
    act(() => {
      area().value = text;
      area().dispatchEvent(new Event('input', { bubbles: true }));
    });

  it('quotes the text selected in the feed from the Quote button over the composer, after the draft, and focuses the field', async () => {
    const { app } = setup('idle');
    await mount(app);
    await typeDraft('Look at this');
    // Nothing selected: no button.
    expect(quoteButton()).toBeNull();
    await select(textNode('All tests pass.'), 4, 9);
    expect(quoteButton()!.textContent).toBe('Quote');
    // Over the field, taking no room: in the row, not a flex item.
    expect(quoteButton()!.parentElement!.classList.contains('composer-row')).toBe(true);
    await act(() => quoteButton()!.click());
    expect(area().value).toBe('Look at this\n\n> tests\n\n');
    expect(document.activeElement).toBe(area());
    expect(area().selectionStart).toBe(area().value.length);
    expect(document.getSelection()!.rangeCount).toBe(0);
    expect(quoteButton(), 'gone with the selection').toBeNull();
    // The next quote goes after the first.
    await select(textNode('All tests pass.'));
    await act(() => quoteButton()!.click());
    expect(area().value).toBe('Look at this\n\n> tests\n\n> All tests pass.\n\n');
  });

  it('shows the button for a selection in the user\'s message too, and none for one that starts outside the feed', async () => {
    const { app } = setup('idle');
    await mount(app);
    await select(textNode('Run the tests', '.msg-user'), 0, 3);
    expect(quoteButton()).not.toBeNull();
    // The header is no feed's.
    await select(textNode('test 12', '.chat-head'));
    expect(quoteButton()).toBeNull();
    // A selection that starts in the header and ends in the feed starts outside it.
    await selectRange([textNode('test 12', '.chat-head'), 0], [textNode('All tests pass.'), 5]);
    expect(quoteButton()).toBeNull();
    // The text of the composer's own field.
    await typeDraft('draft text');
    area().setSelectionRange(0, 5);
    await act(() => void document.dispatchEvent(new Event('selectionchange')));
    expect(quoteButton()).toBeNull();
  });

  it('is not shown where there is no input to quote into', async () => {
    const locked = setup('locked_vscode');
    await mount(locked.app);
    await select(textNode('All tests pass.'));
    expect(quoteButton()).toBeNull();
    expect($('.composer-row')).toBeNull();
  });

  it('is not shown on an archived session, where there is nothing to quote into', async () => {
    const { app } = setup('idle');
    app.sessions.set('s1', { ...app.sessions.get('s1')!, archived: true, state: 'archived' });
    await mount(app);
    await select(textNode('All tests pass.'));
    expect(quoteButton()).toBeNull();
  });

  const twoParagraphs = () => [HISTORY[0], ev('event.agent.message', 2, (e) => (e.payload.text = 'Para one.\n\nPara two.')), HISTORY[3]];
  const selectRange = (from: [Node, number], to: [Node, number]) =>
    act(async () => {
      const r = document.createRange();
      r.setStart(...from);
      r.setEnd(...to);
      document.getSelection()!.removeAllRanges();
      document.getSelection()!.addRange(r);
      document.dispatchEvent(new Event('selectionchange'));
    });

  it('a triple click, which ends at the start of the next block, quotes the message\'s paragraph only', async () => {
    const { app } = setup('idle', { history: twoParagraphs() });
    await mount(app);
    const next = $('.msg-agent')!.closest('.feed-block')!.nextElementSibling!;
    await selectRange([textNode('Para two.'), 0], [next, 0]);
    await act(() => quoteButton()!.click());
    expect(area().value).toBe('> Para two.\n\n');
  });

  it('a range from the last paragraph of the last message into the rows after the feed quotes that paragraph only', async () => {
    const { app } = setup('running', {
      subagents: 1,
      background_tasks: 1,
      history: [HISTORY[0], ev('event.agent.message', 2, (e) => (e.payload.text = 'Para one.\n\nPara two.'))],
    });
    await mount(app);
    await act(async () =>
      subscriber!.onEvent(
        ev('event.subagents.live', 0, (e) => {
          delete e.seq;
          e.payload.agents = [{ task_id: 'a52af2b436ded4cea', description: 'Fix the nets', duration_ms: 1000, call_id: 'toolu_ag' }];
        }),
      ),
    );
    // The row of the subagent stands after the feed, outside it; a triple click on the last
    // paragraph ends in what follows the feed.
    const row = textNode('Fix the nets', '.live-agents');
    expect(row.parentElement!.closest('.feed')).toBeNull();
    await selectRange([textNode('Para two.'), 0], [row, 3]);
    expect(quoteButton()).not.toBeNull();
    await act(() => quoteButton()!.click());
    expect(area().value).toBe('> Para two.\n\n');
  });

  it('quotes the paragraphs of a clipped range on separate lines, and a range that enters a message leaves its time out', async () => {
    const { app } = setup('idle', { history: twoParagraphs() });
    await mount(app);
    const next = $('.msg-agent')!.closest('.feed-block')!.nextElementSibling!;
    await selectRange([textNode('Para one.'), 0], [next, 0]);
    await act(() => quoteButton()!.click());
    expect(area().value).toBe('> Para one.\n>\n> Para two.\n\n');
    await typeDraft('');
    // From outside any message into the middle of one: its time (and buttons) are not text.
    await selectRange([$('.msg-agent')!.closest('.feed-block')!, 0], [textNode('Para two.'), 4]);
    await act(() => quoteButton()!.click());
    expect(area().value).toBe('> Para one.\n>\n> Para\n\n');
  });

  it('lets go of a held press the browser took over (pointercancel), and reads the selection anew at a press', async () => {
    // Without the open request of HISTORY: on a phone it would take the composer's place.
    vi.stubGlobal('matchMedia', (media: string) => ({ matches: true, media, addEventListener: () => {}, removeEventListener: () => {} }));
    try {
      const { app } = setup('idle', { history: HISTORY.slice(0, 3) });
      // The chat hears of the selection once, as it changed; what the test does after is not heard.
      let heard: (() => void) | undefined;
      const add = document.addEventListener.bind(document);
      vi.spyOn(document, 'addEventListener').mockImplementation(((type: string, ...rest: [any]) => {
        if (type === 'selectionchange') heard = hear(heard, rest[0]);
        else add(type, ...rest);
      }) as typeof document.addEventListener);
      await mount(app, true);
      await act(() => {
        const r = document.createRange();
        r.setStart(textNode('All tests pass.'), 0);
        r.setEnd(textNode('All tests pass.'), 3);
        document.getSelection()!.removeAllRanges();
        document.getSelection()!.addRange(r);
        heard!();
      });
      expect(quoteButton(), 'heard').not.toBeNull();
      // The selection moves, unheard: the press reads it anew.
      await act(() => {
        const r = document.createRange();
        r.selectNodeContents(textNode('All tests pass.'));
        document.getSelection()!.removeAllRanges();
        document.getSelection()!.addRange(r);
      });
      await act(() => void quoteButton()!.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true, cancelable: true })));
      await select(null);
      expect(quoteButton(), 'held').not.toBeNull();
      // The press read the whole line, not the part the chat had heard of.
      await act(() => quoteButton()!.click());
      expect(area().value).toBe('> All tests pass.\n\n');
      // A press the browser took over has no click: it is let go.
      await act(() => {
        const r = document.createRange();
        r.selectNodeContents(textNode('All tests pass.'));
        document.getSelection()!.addRange(r);
        heard!();
      });
      await act(() => void quoteButton()!.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true, cancelable: true })));
      await select(null);
      expect(quoteButton(), 'held').not.toBeNull();
      await act(() => void document.dispatchEvent(new Event('pointercancel')));
      expect(quoteButton(), 'let go').toBeNull();
    } finally {
      vi.restoreAllMocks();
      vi.unstubAllGlobals();
    }
  });

  it('quotes the earlier selection when iOS has cleared it before the click, and keeps the button until it', async () => {
    vi.stubGlobal('matchMedia', (media: string) => ({ matches: true, media, addEventListener: () => {}, removeEventListener: () => {} }));
    // The chat hears of the selection once, as it changed; what the test does after is not heard.
    let heard: (() => void) | undefined;
    const add = document.addEventListener.bind(document);
    vi.spyOn(document, 'addEventListener').mockImplementation(((type: string, ...rest: [any]) => {
      if (type === 'selectionchange') heard = hear(heard, rest[0]);
      else add(type, ...rest);
    }) as typeof document.addEventListener);
    try {
      const { app } = setup('idle', { history: HISTORY.slice(0, 3) });
      await mount(app, true);
      await act(() => {
        const r = document.createRange();
        r.setStart(textNode('All tests pass.'), 4);
        r.setEnd(textNode('All tests pass.'), 9);
        document.getSelection()!.removeAllRanges();
        document.getSelection()!.addRange(r);
        heard!();
      });
      expect(quoteButton()).not.toBeNull();
      // Cleared before the pointerdown reached the page.
      document.getSelection()!.removeAllRanges();
      let cancelled = false;
      let pointerCancelled = true;
      await act(() => {
        pointerCancelled = !quoteButton()!.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true, cancelable: true }));
        cancelled = !quoteButton()!.dispatchEvent(new MouseEvent('mousedown', { bubbles: true, cancelable: true }));
      });
      expect(cancelled, 'a press keeps the field\'s focus').toBe(true);
      expect(pointerCancelled, 'iOS keeps the mousedown that presses a tap whose end it keeps').toBe(false);
      expect(quoteButton(), 'still offered').not.toBeNull();
      await act(() => quoteButton()!.click());
      expect(area().value).toBe('> tests\n\n');
    } finally {
      vi.restoreAllMocks();
      vi.unstubAllGlobals();
    }
  });

  it('quotes a cleared selection of two paragraphs of one message on lines of their own', async () => {
    // The chat hears of the selection once, as it changed; what the test does after is not heard.
    let heard: (() => void) | undefined;
    const add = document.addEventListener.bind(document);
    vi.spyOn(document, 'addEventListener').mockImplementation(((type: string, ...rest: [any]) => {
      if (type === 'selectionchange') heard = hear(heard, rest[0]);
      else add(type, ...rest);
    }) as typeof document.addEventListener);
    try {
      const { app } = setup('idle', { history: twoParagraphs() });
      await mount(app);
      await act(() => {
        const r = document.createRange();
        r.setStart(textNode('Para one.'), 0);
        r.setEnd(textNode('Para two.'), 9);
        document.getSelection()!.removeAllRanges();
        document.getSelection()!.addRange(r);
        heard!();
      });
      // Cleared before the press (iOS): the copy of the range is quoted, by lines.
      document.getSelection()!.removeAllRanges();
      await act(() => void quoteButton()!.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true, cancelable: true })));
      await act(() => quoteButton()!.click());
      expect(area().value).toBe('> Para one.\n>\n> Para two.\n\n');
    } finally {
      vi.restoreAllMocks();
    }
  });

  it('keeps a pressed button while the selection goes (a phone\'s tap), and a press elsewhere lets it go', async () => {
    const { app } = setup('idle');
    await mount(app);
    await select(textNode('All tests pass.'), 4, 9);
    await act(() => void quoteButton()!.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true, cancelable: true })));
    await select(null);
    expect(quoteButton(), 'held though the selection is gone').not.toBeNull();
    await act(() => void $('.chat-head')!.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true })));
    expect(quoteButton()).toBeNull();
  });

  it('a range across two messages is quoted whole, from the first message\'s part to the second\'s', async () => {
    const { app } = setup('idle', { history: twoParagraphs() });
    await mount(app);
    await selectRange([textNode('Para two.'), 5], [[...root.querySelectorAll('.msg-user .msg-text')].pop()!.firstChild!, 3]);
    await act(() => quoteButton()!.click());
    expect(area().value).toBe('> two.\n>\n> Run\n\n');
  });

  it('has Copy on the message, with the buttons of the user\'s own message, and no Search or Quote', async () => {
    const { app } = setup('idle');
    await mount(app);
    const labels = (sel: string) => [...$(sel)!.querySelectorAll('button')].map((b) => b.getAttribute('aria-label'));
    expect(labels('.msg-user .msg-buttons')).toEqual(['Copy', 'Fork from here']);
    expect(labels('.msg-agent .msg-buttons')).toEqual(['Copy']);
    await select(textNode('Run the tests', '.msg-user'));
    expect(labels('.msg-user .msg-buttons')).toEqual(['Copy', 'Fork from here']);
  });

  it('copies the whole message, whatever is selected in it', async () => {
    const writeText = clipboard();
    const { app } = setup('idle');
    await mount(app);
    const copy = () => $(`.msg-agent .msg-buttons ${COPY}`) as HTMLButtonElement;
    await act(async () => copy().click());
    expect(writeText).toHaveBeenLastCalledWith('All tests pass.');
    await select(textNode('All tests pass.'), 4, 9);
    await act(async () => copy().click());
    expect(writeText).toHaveBeenLastCalledWith('All tests pass.');
    vi.unstubAllGlobals();
  });

  /** A right click on `node` (its parent for a text): the press first, then `between` (what a Mac
   *  does: it selects the word under the pointer), then `contextmenu`; whether the browser keeps
   *  its own menu (not prevented). All in one act: no `selectionchange` is heard in between. */
  const rightClick = async (node: Node, x = 300, y = 200, between?: () => void) => {
    let kept = true;
    await act(() => {
      const el = node instanceof Element ? node : node.parentElement!;
      el.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true, cancelable: true, button: 2 }));
      between?.();
      kept = el.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true, clientX: x, clientY: y }));
    });
    return kept;
  };
  const selecting = (node: Node, from: number, to: number) => () => {
    const r = document.createRange();
    r.setStart(node, from);
    r.setEnd(node, to);
    document.getSelection()!.removeAllRanges();
    document.getSelection()!.addRange(r);
  };
  /** `document.caretRangeFromPoint` that finds the click in `node`, at its third character. */
  const pointAt = (node: Node) => () => {
    const r = document.createRange();
    r.setStart(node, 2);
    r.collapse(true);
    return r;
  };

  it('opens the client\'s menu on a right click of selected text: Quote, Copy, Search in …', async () => {
    const writeText = clipboard();
    const open = vi.fn();
    vi.stubGlobal('open', open);
    const { app } = setup('idle');
    await mount(app);
    await select(textNode('All tests pass.'), 4, 9);
    expect(await rightClick(textNode('All tests pass.')), 'the browser\'s menu is prevented').toBe(false);
    expect([...document.querySelectorAll('.ctx-menu .menu-item')].map((b) => b.textContent!.trim())).toEqual(['Quote', 'Copy', 'Search in Google']);
    // Quote puts the text selected into the input and clears the selection.
    await act(async () => $('.ctx-menu .menu-quote')!.click());
    expect(area().value).toBe('> tests\n\n');
    expect(document.getSelection()!.rangeCount).toBe(0);
    expect($('.ctx-menu')).toBeNull();
    // Copy: the same text.
    await select(textNode('All tests pass.'), 4, 9);
    await rightClick(textNode('All tests pass.'));
    await act(async () => $('.ctx-menu .btn-copy-selection')!.click());
    expect(writeText).toHaveBeenLastCalledWith('tests');
    // Search: in a new tab, without the opener.
    await select(textNode('All tests pass.'), 4, 9);
    await rightClick(textNode('All tests pass.'));
    await act(async () => $('.ctx-menu .menu-web-search')!.click());
    expect(open).toHaveBeenCalledWith('https://www.google.com/search?q=tests', '_blank', 'noopener');
    // The search picked in Settings.
    await act(() => app.setWebSearch(WEB_SEARCHES.find((w) => w.id === 'yandex')!));
    await select(textNode('All tests pass.'), 4, 9);
    await rightClick(textNode('All tests pass.'));
    expect($('.ctx-menu .menu-web-search')!.textContent!.trim()).toBe('Search in Yandex');
    act(() => app.setWebSearch(WEB_SEARCHES[0]));
    vi.unstubAllGlobals();
  });

  /** A key pressed where the focus is (`code`: its place, as a layout-free key reads); whether
   *  the browser keeps it (not prevented). */
  const press = async (code: string, mods: { metaKey?: boolean; ctrlKey?: boolean; altKey?: boolean; shiftKey?: boolean; repeat?: boolean }) => {
    let kept = true;
    await act(() => {
      const at = document.activeElement ?? document.body;
      kept = at.dispatchEvent(new KeyboardEvent('keydown', { code, key: code === 'Quote' ? "'" : code.slice(3).toLowerCase(), bubbles: true, cancelable: true, ...mods }));
    });
    return kept;
  };

  it('⌘\' quotes the text selected in the feed and ⌘E searches it, with Ctrl off a Mac; else the keys are the browser\'s', async () => {
    const open = vi.fn();
    vi.stubGlobal('open', open);
    const platform = vi.spyOn(navigator, 'platform', 'get').mockReturnValue('MacIntel');
    try {
      const { app } = setup('idle');
      await mount(app);
      await typeDraft('Look at this');
      // Nothing selected.
      expect(await press('Quote', { metaKey: true })).toBe(true);
      await select(textNode('All tests pass.'), 4, 9);
      // Ctrl on a Mac, with Shift, another key.
      expect(await press('Quote', { ctrlKey: true })).toBe(true);
      expect(await press('Quote', { metaKey: true, shiftKey: true })).toBe(true);
      expect(await press('KeyQ', { metaKey: true })).toBe(true);
      expect(area().value).toBe('Look at this');
      // The tooltips name the keys.
      expect(quoteButton()!.title).toBe("Quote the selected text into the message (⌘')");
      await rightClick(textNode('All tests pass.'));
      expect($('.ctx-menu .menu-quote')!.getAttribute('title')).toBe("Quote into the message (⌘')");
      expect($('.ctx-menu .menu-web-search')!.getAttribute('title')).toBe('Search the selected text (⌘E)');
      // Quote, pressed while the menu is open: after the draft, the caret in the field, the
      // selection cleared, the menu gone as on a pick in it.
      expect(await press('Quote', { metaKey: true })).toBe(false);
      expect(area().value).toBe('Look at this\n\n> tests\n\n');
      expect(document.activeElement).toBe(area());
      expect(document.getSelection()!.rangeCount).toBe(0);
      expect($('.ctx-menu')).toBeNull();
      // Search: in a new tab, without the opener.
      await select(textNode('All tests pass.'), 4, 9);
      expect(await press('KeyE', { metaKey: true })).toBe(false);
      expect(open).toHaveBeenCalledWith('https://www.google.com/search?q=tests', '_blank', 'noopener');
      // The key held down repeats: still taken, no second tab.
      expect(await press('KeyE', { metaKey: true, repeat: true })).toBe(false);
      expect(open).toHaveBeenCalledTimes(1);
      // Off a Mac: Ctrl, not ⌘.
      platform.mockReturnValue('Linux x86_64');
      expect(await press('KeyE', { metaKey: true })).toBe(true);
      expect(open).toHaveBeenCalledTimes(1);
      expect(await press('Quote', { ctrlKey: true })).toBe(false);
      expect(area().value).toBe('Look at this\n\n> tests\n\n> tests\n\n');
      // A selection that starts in the header, or the field's own, is not the feed's.
      await select(textNode('test 12', '.chat-head'));
      expect(await press('KeyE', { ctrlKey: true })).toBe(true);
      await select(null);
      area().setSelectionRange(0, 4);
      expect(await press('Quote', { ctrlKey: true })).toBe(true);
      expect(open).toHaveBeenCalledTimes(1);
      expect(area().value).toBe('Look at this\n\n> tests\n\n> tests\n\n');
    } finally {
      platform.mockRestore();
      vi.unstubAllGlobals();
    }
  });

  it('searches with ⌘E where there is no input, where ⌘\' stays the browser\'s, and quotes once the input is back', async () => {
    const open = vi.fn();
    vi.stubGlobal('open', open);
    const platform = vi.spyOn(navigator, 'platform', 'get').mockReturnValue('MacIntel');
    try {
      const { api, app } = setup('locked_vscode');
      await mount(app);
      await select(textNode('All tests pass.'), 4, 9);
      expect(await press('Quote', { metaKey: true })).toBe(true);
      expect(await press('KeyE', { metaKey: true })).toBe(false);
      expect(open).toHaveBeenCalledWith('https://www.google.com/search?q=tests', '_blank', 'noopener');
      // VS Code lets go of the open chat's session: the input comes back, and ⌘' quotes into it.
      const idle = { ...app.sessions.get('s1')!, state: 'idle' as const };
      api.session.mockResolvedValue(idle);
      await act(async () =>
        app.mergeSummary([{ session_id: 's1', project_id: 'p1', title: idle.title, state: 'idle', queue_len: 0, unread: 0, last_seq: 7, last_read_seq: 7 }]),
      );
      expect(area(), 'the input is back').not.toBeNull();
      await select(textNode('All tests pass.'), 4, 9);
      expect(await press('Quote', { metaKey: true })).toBe(false);
      expect(area().value).toBe('> tests\n\n');
    } finally {
      platform.mockRestore();
      vi.unstubAllGlobals();
    }
  });

  it('quotes and searches by the keys picked in Settings, and names them in the tooltips; a key left without is the browser\'s and named nowhere', async () => {
    const open = vi.fn();
    vi.stubGlobal('open', open);
    const platform = vi.spyOn(navigator, 'platform', 'get').mockReturnValue('MacIntel');
    try {
      const { app } = setup('idle');
      await mount(app);
      await typeDraft('Look at this');
      await act(() => {
        app.setKey('quote', { code: 'KeyJ', meta: false, ctrl: false, alt: true, shift: false });
        app.setKey('search', { code: 'KeyL', meta: true, ctrl: false, alt: false, shift: true });
      });
      await select(textNode('All tests pass.'), 4, 9);
      // The old keys are the browser's now.
      expect(await press('Quote', { metaKey: true })).toBe(true);
      expect(await press('KeyE', { metaKey: true })).toBe(true);
      expect(area().value).toBe('Look at this');
      expect(open).not.toHaveBeenCalled();
      expect(quoteButton()!.title).toBe('Quote the selected text into the message (⌥J)');
      await rightClick(textNode('All tests pass.'));
      expect($('.ctx-menu .menu-quote')!.getAttribute('title')).toBe('Quote into the message (⌥J)');
      expect($('.ctx-menu .menu-web-search')!.getAttribute('title')).toBe('Search the selected text (⇧⌘L)');
      expect(await press('KeyL', { metaKey: true, shiftKey: true })).toBe(false);
      expect(open).toHaveBeenCalledWith('https://www.google.com/search?q=tests', '_blank', 'noopener');
      expect(await press('KeyJ', { altKey: true })).toBe(false);
      expect(area().value).toBe('Look at this\n\n> tests\n\n');
      // Without keys: the browser's, and no key in the tooltips.
      await act(() => {
        app.setKey('quote', null);
        app.setKey('search', null);
      });
      await select(textNode('All tests pass.'), 4, 9);
      expect(await press('KeyJ', { altKey: true })).toBe(true);
      expect(await press('KeyL', { metaKey: true, shiftKey: true })).toBe(true);
      expect(open).toHaveBeenCalledTimes(1);
      expect(quoteButton()!.title).toBe('Quote the selected text into the message');
      await rightClick(textNode('All tests pass.'));
      expect($('.ctx-menu .menu-quote')!.getAttribute('title')).toBe('Quote into the message');
      expect($('.ctx-menu .menu-web-search')!.getAttribute('title')).toBe('Search the selected text');
    } finally {
      platform.mockRestore();
      vi.unstubAllGlobals();
    }
  });

  it('takes any selection in the feed on a right click, and has no Quote where there is no input', async () => {
    const call = ev('event.tool.call', 3, (e) => ((e.payload.call_id = 'toolu_x'), (e.payload.args_preview = '{"command":"ls /"}')));
    const result = ev('event.tool.result', 4, (e) => ((e.payload.call_id = 'toolu_x'), (e.payload.error = false), (e.payload.result_preview = 'bin etc')));
    const { app } = setup('locked_vscode', { history: [HISTORY[0], HISTORY[1], call, result] });
    await mount(app);
    // A tool call's line is no message: the selection as the browser has it.
    const peek = document.createTreeWalker($('.feed .tool-group .tool-peek')!, NodeFilter.SHOW_TEXT).nextNode()!;
    expect(peek.parentElement!.closest('.msg-agent, .msg-user, .relay, .thinking')).toBeNull();
    await select(peek, 0, 1);
    expect(await rightClick(peek)).toBe(false);
    expect([...document.querySelectorAll('.ctx-menu .menu-item')].map((b) => b.textContent!.trim())).toEqual(['Copy', 'Search in Google']);
  });

  it('leaves the browser\'s menu to a right click with no selection, in the composer, in the header and on a phone', async () => {
    const { app } = setup('idle');
    await mount(app);
    expect(await rightClick(textNode('All tests pass.')), 'no selection').toBe(true);
    expect($('.ctx-menu')).toBeNull();
    // A selection in the composer's text is the field's own.
    await act(() => {
      area().value = 'draft text';
      area().dispatchEvent(new Event('input', { bubbles: true }));
      area().setSelectionRange(0, 5);
    });
    await select(textNode('All tests pass.'), 4, 9);
    expect(await rightClick(area()), 'in the composer').toBe(true);
    // Text outside the feed (the header) is not a message's.
    await select(textNode('test 12', '.chat-head'));
    expect(await rightClick(textNode('test 12', '.chat-head')), 'in the header').toBe(true);
    expect($('.ctx-menu')).toBeNull();
    vi.stubGlobal('matchMedia', (media: string) => ({ matches: true, media, addEventListener: () => {}, removeEventListener: () => {} }));
    try {
      const phone = setup('idle', { history: HISTORY.slice(0, 3) });
      await mount(phone.app, true);
      await select(textNode('All tests pass.'), 4, 9);
      expect(await rightClick(textNode('All tests pass.')), 'on a phone').toBe(true);
      expect($('.ctx-menu')).toBeNull();
    } finally {
      vi.unstubAllGlobals();
    }
  });

  const twoAgents = () => [
    HISTORY[0],
    ev('event.agent.message', 2, (e) => (e.payload.text = 'First part.')),
    ev('event.agent.message', 3, (e) => ((e.payload.text = 'Second part.'), (e.payload.final = true))),
  ];

  it('leaves the browser\'s menu when the press moved the selection (a Mac selects the word under the pointer)', async () => {
    const { app } = setup('idle', { history: twoAgents() });
    await mount(app);
    await select(textNode('First part.'), 0, 5);
    // The press lands on another message, and the browser selects the word there before `contextmenu`.
    const other = textNode('Second part.');
    expect(await rightClick(other, 300, 200, selecting(other, 0, 6))).toBe(true);
    expect($('.ctx-menu')).toBeNull();
  });

  it('leaves the browser\'s menu when there was no selection at the press, though one is made before the menu', async () => {
    const { app } = setup('idle', { history: twoAgents() });
    await mount(app);
    await select(null);
    const node = textNode('First part.');
    expect(await rightClick(node, 300, 200, selecting(node, 0, 5))).toBe(true);
    expect($('.ctx-menu')).toBeNull();
  });

  it('takes the whole selection across messages, without their times', async () => {
    const writeText = clipboard();
    const { app } = setup('idle', { history: twoAgents() });
    await mount(app);
    await selectRange([textNode('First part.'), 0], [textNode('Second part.'), 6]);
    expect(await rightClick(textNode('Second part.'))).toBe(false);
    await act(async () => $('.ctx-menu .btn-copy-selection')!.click());
    expect(writeText).toHaveBeenLastCalledWith('First part.\n\nSecond');
    vi.unstubAllGlobals();
  });

  it('leaves the hidden text of a folded block out of a selection across messages', async () => {
    const writeText = clipboard();
    const history = [
      HISTORY[0],
      ev('event.agent.message', 2, (e) => (e.payload.text = 'First part.')),
      ev('event.agent.thinking', 3, (e) => (e.payload.text = 'Hidden reasoning.')),
      ev('event.agent.message', 4, (e) => ((e.payload.text = 'Second part.'), (e.payload.final = true))),
    ];
    const { app } = setup('idle', { history });
    await mount(app);
    expect($('.feed .thinking:not([open])')).not.toBeNull();
    await selectRange([textNode('First part.'), 0], [textNode('Second part.'), 6]);
    expect(await rightClick(textNode('Second part.'))).toBe(false);
    await act(async () => $('.ctx-menu .btn-copy-selection')!.click());
    expect(writeText).toHaveBeenLastCalledWith('First part.\n\nSecond');
    vi.unstubAllGlobals();
  });

  it('leaves the browser\'s menu to a click outside the selection that did not move it', async () => {
    const { app } = setup('idle', { history: twoAgents() });
    await mount(app);
    const first = textNode('First part.');
    const second = textNode('Second part.');
    try {
      await select(first, 0, 5);
      Object.defineProperty(document, 'caretRangeFromPoint', { value: pointAt(second), configurable: true });
      expect(await rightClick(second), 'outside the selection').toBe(true);
      expect($('.ctx-menu')).toBeNull();
      Object.defineProperty(document, 'caretRangeFromPoint', { value: pointAt(first), configurable: true });
      expect(await rightClick(first), 'on the selection').toBe(false);
      expect($('.ctx-menu')).not.toBeNull();
    } finally {
      delete (document as { caretRangeFromPoint?: unknown }).caretRangeFromPoint;
    }
  });

  it('gives the selection back and opens the menu when the press cleared it and the click is inside it (WebKit off a Mac)', async () => {
    const writeText = clipboard();
    const { app } = setup('idle', { history: twoAgents() });
    await mount(app);
    const first = textNode('First part.');
    const clear = () => document.getSelection()!.removeAllRanges();
    try {
      await select(first, 0, 5);
      // Without the point under the pointer (Firefox) inside cannot be told: the browser's menu.
      expect(await rightClick(first, 300, 200, clear), 'no point').toBe(true);
      expect($('.ctx-menu')).toBeNull();
      Object.defineProperty(document, 'caretRangeFromPoint', { value: pointAt(first), configurable: true });
      await select(first, 0, 5);
      expect(await rightClick(first, 300, 200, clear), 'inside').toBe(false);
      expect(document.getSelection()!.toString()).toBe('First');
      await act(async () => $('.ctx-menu .btn-copy-selection')!.click());
      expect(writeText).toHaveBeenLastCalledWith('First');
    } finally {
      delete (document as { caretRangeFromPoint?: unknown }).caretRangeFromPoint;
      vi.unstubAllGlobals();
    }
  });

  it('leaves the browser\'s menu on the head, the composer\'s buttons and the rows above it, though the feed has a selection', async () => {
    const { app } = setup('idle', { history: twoAgents() });
    await mount(app);
    await select(textNode('First part.'), 0, 5);
    expect(await rightClick($('.chat-head')!), 'head').toBe(true);
    await select(textNode('First part.'), 0, 5);
    expect(await rightClick($('.composer button')!), 'a composer button').toBe(true);
    expect($('.ctx-menu')).toBeNull();
  });

  it("opens it on text selected in a subagent's history too", async () => {
    const { api, app } = setup('running', { subagents: 1, background_tasks: 1, history: HISTORY.slice(0, 3) });
    await mount(app);
    api.subagentHistory.mockImplementation(async () => ({
      events: [
        ev('event.agent.message', 0, (e) => {
          delete e.seq;
          e.event_id = '0199f3a2-7c10-7000-8000-0000000002e4';
          e.payload = { text: 'The import keeps the power nets.', final: false };
        }),
      ],
      truncated: false,
    }));
    const subagent = { task_id: 'a52af2b436ded4cea', description: 'Fix the nets', duration_ms: 1000, call_id: 'toolu_ag' };
    await act(async () =>
      subscriber!.onEvent(
        ev('event.subagents.live', 0, (e) => {
          delete e.seq;
          e.payload.agents = [subagent];
        }),
      ),
    );
    await act(async () => $('button.live-agents-opens')!.click());
    await act(async () => {});
    const node = textNode('The import keeps the power nets.', '.live-agents');
    await select(node, 4, 10);
    expect(await rightClick(node)).toBe(false);
    expect($('.ctx-menu .menu-quote')).not.toBeNull();
    await act(async () => $('.ctx-menu .menu-quote')!.click());
    expect(area().value).toBe('> import\n\n');
  });

  it('quotes every line, a blank one as a bare «>», after a blank line', () => {
    expect(withQuote('', 'one')).toBe('> one\n\n');
    expect(withQuote('  \n', 'one')).toBe('> one\n\n');
    expect(withQuote('draft\n\n', 'one\n\n  two\r\nthree')).toBe('draft\n\n> one\n>\n>   two\n> three\n\n');
  });
});

describe('A swipe to the left quotes a message', () => {
  const area = () => $('.composer-input') as HTMLTextAreaElement;
  const touch = (target: Element, type: string, x?: number) => {
    const fingers = x === undefined ? [] : [{ clientX: x, clientY: 30 }];
    const lift = type === 'touchend';
    target.dispatchEvent(Object.assign(new Event(type, { bubbles: true }), { touches: lift ? [] : fingers, changedTouches: fingers }));
  };
  /** Pulls `el`'s block 100 px to the left and lifts the finger. */
  const swipe = (el: Element) =>
    act(() => {
      touch(el, 'touchstart', 300);
      touch(el, 'touchmove', 250);
      touch(el, 'touchmove', 200);
      touch(el, 'touchend');
    });
  const THREE = 'First one. Second one. Third one.';

  it('puts the first two sentences of an agent\'s answer after the draft and focuses the field', async () => {
    const { app } = setup('idle', { history: [HISTORY[0], ev('event.agent.message', 2, (e) => (e.payload.text = THREE))] });
    await mount(app);
    await act(async () => {
      area().value = 'Look at this';
      area().dispatchEvent(new Event('input', { bubbles: true }));
    });
    const block = $('.msg-agent')!.closest('.feed-block')!;
    expect(block.classList.contains('feed-swipe')).toBe(true);
    expect(block.querySelector('.feed-swipe-icon')).not.toBeNull();
    await swipe($('.msg-agent')!);
    expect(area().value).toBe('Look at this\n\n> First one. Second one. …\n\n');
    expect(document.activeElement).toBe(area());
  });

  it('quotes a Markdown answer as text', async () => {
    const { app } = setup('idle', { history: [HISTORY[0], ev('event.agent.message', 2, (e) => (e.payload.text = '# Done\nThe **tests** pass.'))] });
    await mount(app);
    await swipe($('.msg-agent')!);
    expect(area().value).toBe('> Done\n>\n> The tests pass.\n\n');
  });

  it("quotes the user's message without its quote lines", async () => {
    const { app } = setup('idle', {
      history: [ev('event.user.message', 1, (e) => ((e.payload.text = '> earlier quote\nMy words. More words. And more.'), (e.payload.artifact_ids = [])))],
    });
    await mount(app);
    await swipe($('.msg-user')!);
    expect(area().value).toBe('> My words. More words. …\n\n');
  });

  it('quotes the intro and the first item of a list, not the list', async () => {
    const text = 'Done:\n\n- PR merged\n- branch rebased\n- workers updated\n- app rebuilt\n- notes written';
    const { app } = setup('idle', { history: [HISTORY[0], ev('event.agent.message', 2, (e) => (e.payload.text = text))] });
    await mount(app);
    await swipe($('.msg-agent')!);
    expect(area().value).toBe(withQuote('', 'Done:\n\nPR merged…'));
  });

  it("quotes the agent's answer to a message of another session", async () => {
    const q = ev('event.peer.message', 1, (e) => {
      e.event_id = '0199f3a2-7c10-7000-8000-0000000000a1';
      e.payload = { ...e.payload, mode: 'ask', text: 'Question?' };
    });
    const a = ev('event.agent.message', 2, (e) => (e.payload = { text: THREE, final: true, in_reply_to: q.event_id }));
    const { app } = setup('idle', { history: [q, a] });
    await mount(app);
    const block = $('.feed-block[data-seq="2"]')!;
    expect(block.classList.contains('feed-swipe')).toBe(true);
    await swipe(block.firstElementChild!);
    expect(area().value).toBe('> First one. Second one. …\n\n');
  });

  it("quotes a message of another session, not an empty one", async () => {
    const peer = (seq: number, text: string) => ev('event.peer.message', seq, (e) => (e.payload = { ...e.payload, mode: 'send', text }));
    const { app } = setup('idle', { history: [peer(1, THREE), peer(2, '  ')] });
    await mount(app);
    expect($('.feed-block[data-seq="2"]')?.classList.contains('feed-swipe') ?? false).toBe(false);
    const block = $('.feed-block[data-seq="1"]')!;
    expect(block.classList.contains('feed-swipe')).toBe(true);
    await swipe(block.firstElementChild!);
    expect(area().value).toBe('> First one. Second one. …\n\n');
  });

  it("is not offered on a user's message of nothing but quote lines", async () => {
    const { app } = setup('idle', {
      history: [ev('event.user.message', 1, (e) => ((e.payload.text = '> only a quote\n> more'), (e.payload.artifact_ids = [])))],
    });
    await mount(app);
    expect($('.msg-user')).not.toBeNull();
    expect($('.feed-swipe')).toBeNull();
  });

  it('is not offered on an archived session, nor on a tool group', async () => {
    const { app } = setup('idle');
    app.sessions.set('s1', { ...app.sessions.get('s1')!, archived: true, state: 'archived' });
    await mount(app);
    expect($('.feed-swipe')).toBeNull();
    render(null, root);
    const open = setup('idle');
    await mount(open.app);
    // Only the blocks of a message: the tool call and the permission request of the history are not.
    const blocks = [...document.querySelectorAll('.feed-block')];
    expect(blocks.length).toBeGreaterThan(3);
    for (const b of blocks) expect(b.classList.contains('feed-swipe'), b.className).toBe(!!b.querySelector('.msg-agent, .msg-user'));
    expect($('.feed-swipe')).not.toBeNull();
  });
});

describe('the first sentences', () => {
  it('are two, with «…» after a space when the head ends in a sentence mark, and a blank line between paragraphs is no sentence', () => {
    expect(firstSentences('Done.\n\nThe tests pass. Next.')).toBe('Done.\n\nThe tests pass. …');
    expect(firstSentences('Done.\n\nThe tests pass.')).toBe('Done.\n\nThe tests pass.');
    expect(firstSentences('One. Two. Three')).toBe('One. Two. …');
    expect(firstSentences('one\n\ntwo\n\nthree')).toBe('one\n\ntwo…');
  });
});

describe('picked files', () => {
  it('a HEIC still being decoded holds the message back, and shows when it is read', async () => {
    const { app } = setup('idle');
    await mount(app);
    // Brave on a computer: the browser does not decode HEIC, the worker answers when told to.
    let answer: (() => void) | null = null;
    vi.stubGlobal(
      'Worker',
      class {
        onmessage: ((e: { data: Blob }) => void) | null = null;
        onerror: (() => void) | null = null;
        postMessage() {
          answer = () => this.onmessage?.({ data: new Blob(['jpeg'], { type: 'image/jpeg' }) });
        }
        terminate() {}
      },
    );
    const decode = vi.spyOn(HTMLImageElement.prototype, 'decode').mockRejectedValue(new DOMException('', 'EncodingError'));
    try {
      // A text typed first: Send would be on but for the file being read.
      const area = $('.composer textarea') as HTMLTextAreaElement;
      await act(async () => {
        area.value = 'look';
        area.dispatchEvent(new Event('input', { bubbles: true }));
      });
      const input = $('input[type=file]') as HTMLInputElement;
      const heic = new File([new Uint8Array([0, 0, 0, 24, 102, 116, 121, 112])], 'HQC.heic', { type: 'image/heic' });
      Object.defineProperty(input, 'files', { value: [heic], configurable: true });
      await act(async () => void input.dispatchEvent(new Event('change', { bubbles: true })));
      await vi.waitFor(() => expect($('.composer-files .attachment-chip')?.textContent).toBe('reading 1 file…'));
      expect(($('button[type=submit]') as HTMLButtonElement).disabled).toBe(true);
      // The file is read before it goes to the worker.
      await vi.waitFor(() => expect(answer).not.toBeNull());
      expect(($('button[type=submit]') as HTMLButtonElement).disabled).toBe(true);
      await act(async () => answer!());
      await vi.waitFor(() => expect($('.composer-files .attachment-thumb')?.getAttribute('title')).toBe('HQC.jpg'));
      expect(root.querySelector('.composer-files')!.textContent).not.toContain('reading');
      expect(($('button[type=submit]') as HTMLButtonElement).disabled).toBe(false);
    } finally {
      decode.mockRestore();
      vi.unstubAllGlobals();
    }
  });
});

// The goal's row first in the block above the input (SPEC 0.218).
describe('goal banner', () => {
  const goalEv = (seq: number, state: string, extra: Record<string, unknown> = {}) =>
    ev('event.system.goal', seq, (e) => {
      e.event_id = `0199f3a2-7c10-7000-8000-0000000005${String(seq).padStart(2, '0')}`;
      e.payload = { text: 'x', code: 'goal', goal: { condition: 'all tests in packages/api pass', state, ...extra } };
    });
  const withGoal = (state: SessionState) => {
    const ctx = setup(state, {
      history: [goalEv(1, 'set'), goalEv(2, 'unmet', { reason: 'The suite has 2 failing tests.' }), goalEv(3, 'unmet', { reason: 'One test still fails.' })],
    });
    Object.assign(ctx.api, { input: vi.fn(() => new Promise(() => {})) });
    return ctx as typeof ctx & { api: { input: ReturnType<typeof vi.fn> } };
  };

  it('shows the goal as the first row while the session idles: the condition, the checks, the chevron opens it whole with the last reason', async () => {
    const { app } = withGoal('idle');
    await mount(app);
    const row = $('.live-goal .live-agents-row')!;
    expect($('.live-agents + .composer-wrap')).not.toBeNull();
    expect(row.querySelector('.live-agents-what')!.textContent).toBe('Goal: all tests in packages/api pass');
    expect(row.querySelector('.live-agents-stats')!.textContent).toBe('2 checks');
    expect($('.live-goal-detail')).toBeNull();
    const chevron = row.querySelector<HTMLButtonElement>('button[aria-expanded]')!;
    await act(async () => chevron.click());
    expect(chevron.getAttribute('aria-expanded')).toBe('true');
    expect($('.live-goal-detail')!.textContent).toBe('all tests in packages/api passLast check: One test still fails.');
    await act(async () => chevron.click());
    expect($('.live-goal-detail')).toBeNull();
  });

  it('is the first row before the main agent\'s, and goes with the goal\'s end', async () => {
    const { app } = withGoal('running');
    await mount(app);
    const rows = [...root.querySelectorAll('.live-agents-list > li')];
    expect(rows[0].classList.contains('live-goal')).toBe(true);
    expect(rows[1].textContent).toContain('Main agent:');
    await act(async () => subscriber!.onEvent(goalEv(4, 'met', { checks: 3 })));
    expect($('.live-goal')).toBeNull();
  });

  it('stands in the order goal, tasks, main agent', async () => {
    const { app } = withGoal('running');
    // Mounted, and subscribed: the subscription of an earlier test is not this chat's.
    subscriber = undefined;
    await mount(app);
    await act(async () => {
      for (let i = 0; i < 100 && !subscriber; i++) await new Promise((r) => setTimeout(r, 20));
    });
    await act(async () =>
      subscriber!.onEvent(
        ev('event.tasks', 8, (e) => {
          e.payload.items = [
            { subject: 'Fix the parser', status: 'in_progress', active_form: 'Fixing the parser' },
          ];
        }),
      ),
    );
    const rows = [...root.querySelectorAll('.live-agents-list > li')];
    expect(rows[0].classList.contains('live-goal')).toBe(true);
    expect(rows[1].textContent).toContain('Tasks0/1');
    expect(rows[2].textContent).toContain('Main agent:');
  });

  it('has no checks word before the first check, and no goal row in a service session', async () => {
    const { app } = setup('idle', { history: [goalEv(1, 'set')] });
    await mount(app);
    expect($('.live-goal')).not.toBeNull();
    expect($('.live-goal .live-agents-stats')).toBeNull();
    render(null, root);
    root = document.createElement('div');
    document.body.appendChild(root);
    await act(async () => {
      render(<Chat app={app} sessionId="sys" phone={false} />, root);
      await new Promise((r) => setTimeout(r, 50));
    });
    expect($('.live-goal')).toBeNull();
  });

  it('Clear while a turn runs stops it first, then sends /goal clear', async () => {
    const { api, app } = withGoal('running');
    await mount(app);
    const clear = $('button[aria-label="Clear goal"]') as HTMLButtonElement;
    expect(clear.title).toBe('Stop the turn and clear the goal');
    await act(async () => clear.click());
    await vi.waitFor(() => expect(api.input).toHaveBeenCalledTimes(1));
    expect(api.stop).toHaveBeenCalledWith('s1');
    expect(api.input).toHaveBeenCalledWith('s1', '/goal clear', expect.any(String), []);
    expect(api.stop.mock.invocationCallOrder[0]).toBeLessThan(api.input.mock.invocationCallOrder[0]);
  });

  it('Clear while idle only sends /goal clear', async () => {
    const { api, app } = withGoal('idle');
    await mount(app);
    const clear = $('button[aria-label="Clear goal"]') as HTMLButtonElement;
    expect(clear.title).toBe('Clear the goal');
    await act(async () => clear.click());
    await vi.waitFor(() => expect(api.input).toHaveBeenCalledWith('s1', '/goal clear', expect.any(String), []));
    expect(api.stop).not.toHaveBeenCalled();
  });

  it('a failed stop leaves the goal and says so; no Clear where the composer is not shown', async () => {
    const { api, app } = withGoal('running');
    api.stop.mockRejectedValueOnce(new Error('offline'));
    await mount(app);
    await act(async () => ($('button[aria-label="Clear goal"]') as HTMLButtonElement).click());
    await vi.waitFor(() => expect($('.notice')!.textContent).toBe('Goal not cleared: offline'));
    expect(api.input).not.toHaveBeenCalled();
    app.sessions.set('s1', { ...app.sessions.get('s1')!, archived: true });
    render(null, root);
    await mount(app);
    expect($('.live-goal')).not.toBeNull();
    expect($('button[aria-label="Clear goal"]')).toBeNull();
  });
});

// SPEC 0.219: the user's message that waits for the agent has Take back (its text and files return
// to the input) and, while a turn runs, Send now.
describe('a message that waits for the agent', () => {
  const WAITING = '0199f3a2-7c10-7000-8000-0000000001c8';
  const FILE = '0199f3a2-7c10-7000-8000-0000000000f1';
  const waiting = (artifacts: string[] = []) =>
    ev('event.user.message', 8, (e) => {
      e.event_id = WAITING;
      e.delivery = 'pending';
      delete e.delivered_at;
      e.payload = { text: 'Run it again', artifact_ids: artifacts, human: true };
    });
  const history = (artifacts: string[] = []) => [...HISTORY.slice(0, 3), waiting(artifacts)];
  const withdraw = () => $('.msg-user .btn-withdraw') as HTMLButtonElement | null;
  const sendNow = () => $('.msg-user .btn-send-now') as HTMLButtonElement | null;
  const press = (b: HTMLButtonElement | null) => act(async () => void b!.click());
  const area = () => $('.composer textarea') as HTMLTextAreaElement;
  const typeInto = (text: string) =>
    act(() => {
      area().value = text;
      area().dispatchEvent(new Event('input', { bubbles: true }));
    });

  it('has Take back whatever the state, and Send now only while a turn runs', async () => {
    for (const [state, now] of [['running', true], ['idle', false], ['waiting', false]] as const) {
      const { app } = setup(state, { history: history() });
      await mount(app);
      expect(withdraw()!.getAttribute('aria-label'), state).toBe('Take back');
      expect(sendNow() !== null, state).toBe(now);
      // Only the waiting message has them.
      expect(root.querySelectorAll('.btn-withdraw')).toHaveLength(1);
      render(null, root);
    }
  });

  it('is taken back: the bubble goes and its text stands in the input after what was typed', async () => {
    const { app, api } = setup('running', { history: history() });
    await mount(app);
    await typeInto('Also the logs');
    await press(withdraw());
    expect(api.withdrawInput).toHaveBeenCalledWith('s1', WAITING);
    await vi.waitFor(() => expect(area().value).toBe('Also the logs\n\nRun it again'));
    expect(root.textContent).not.toContain('awaiting delivery');
    expect([...root.querySelectorAll('.msg-user .msg-text')].map((t) => t.textContent)).not.toContain('Run it again');
  });

  it('is taken back into an empty input as it is', async () => {
    const { app } = setup('running', { history: history() });
    await mount(app);
    await press(withdraw());
    await vi.waitFor(() => expect(area().value).toBe('Run it again'));
  });

  it("returns the files too: read from the hub again, into the input's files", async () => {
    const { app, api } = setup('running', { history: history([FILE]) });
    Object.assign(api, {
      artifact: vi.fn(async () => ({ id: FILE, kind: 'file', name: 'notes.txt', mime: 'text/plain', size: 5, sha256: '', created_at: '2026-10-22T10:00:00Z' })),
      artifactLink: vi.fn(async () => ({ url: 'https://hub.test/a/notes', expires_at: new Date(Date.now() + 600_000).toISOString() })),
    });
    vi.stubGlobal('fetch', vi.fn(async () => new Response('hello', { status: 200 })));
    await mount(app);
    await press(withdraw());
    await vi.waitFor(() => expect($('.composer-files')?.textContent).toContain('notes.txt'));
    expect(area().value).toBe('Run it again');
  });

  it('says so when the agent took the message already, and leaves it and the input as they are', async () => {
    const { app, api } = setup('running', { history: history() });
    api.withdrawInput.mockRejectedValueOnce(new ApiError(409, 'the agent already took this message', 'already_taken'));
    await mount(app);
    await typeInto('typed');
    await press(withdraw());
    await vi.waitFor(() => expect($('.notice')?.textContent).toBe('The agent already took this message'));
    expect(area().value).toBe('typed');
    expect(withdraw()).not.toBeNull();
  });

  it('puts the text back of a message taken back already, as on success', async () => {
    const { app, api } = setup('running', { history: history() });
    api.withdrawInput.mockRejectedValueOnce(new ApiError(409, 'this message was taken back already', 'withdrawn'));
    await mount(app);
    await typeInto('typed');
    await press(withdraw());
    await vi.waitFor(() => expect(area().value).toBe('typed\n\nRun it again'));
    expect($('.notice')).toBeNull();
  });

  it('puts the text into the draft when the input is not shown (a request sheet on a phone)', async () => {
    const { app } = setup('waiting', { history: [...HISTORY, waiting()] });
    await mount(app, true);
    expect($('.composer textarea')).toBeNull();
    await press(withdraw());
    await vi.waitFor(() => expect(app.draft('s1')).toBe('Run it again'));
  });

  it('sends now, and a refusal of the hub is said', async () => {
    const { app, api } = setup('running', { history: history() });
    await mount(app);
    await press(sendNow());
    expect(api.inputNow).toHaveBeenCalledWith('s1', WAITING);
    expect($('.notice')).toBeNull();
    // The button is disabled while its call is out.
    await vi.waitFor(() => expect(sendNow()!.disabled).toBe(false));
    api.inputNow.mockRejectedValueOnce(new ApiError(409, 'the agent cannot take this message into its turn now', 'not_now'));
    await press(sendNow());
    await vi.waitFor(() => expect($('.notice')?.textContent).toBe('The agent cannot take this message into its turn now'));
    expect(withdraw()).not.toBeNull();
    // The agent had taken it: the hub says `sent_now: false`, and so does the notice.
    await vi.waitFor(() => expect(sendNow()!.disabled).toBe(false));
    api.inputNow.mockResolvedValueOnce(false);
    await press(sendNow());
    await vi.waitFor(() => expect($('.notice')?.textContent).toBe('Not sent now: the agent took it already, or it goes next'));
  });

  it('has neither button on a message of the hub or a schedule that is not the user\'s own', async () => {
    const note = ev('event.user.message', 8, (e) => {
      e.event_id = WAITING;
      e.delivery = 'pending';
      delete e.delivered_at;
      e.payload = { text: 'You were paused', artifact_ids: [] };
    });
    const { app } = setup('running', { history: [...HISTORY.slice(0, 3), note] });
    await mount(app);
    expect(withdraw()).toBeNull();
    expect(sendNow()).toBeNull();
  });

  it('is gone from the chat when the hub says it is withdrawn, from this device or another', async () => {
    const { app } = setup('running', { history: history() });
    await mount(app);
    expect(withdraw()).not.toBeNull();
    await act(async () => subscriber!.onDelivery({ session_id: 's1', event_id: WAITING, seq: 8, delivery: 'withdrawn' }));
    expect(withdraw()).toBeNull();
    expect([...root.querySelectorAll('.msg-user .msg-text')].map((t) => t.textContent)).not.toContain('Run it again');
    // And the hub's copy of it does not bring it back.
    expect(area().value).toBe('');
  });
});

// A Download in an iOS home-screen web app goes through the share sheet: a window with an attachment
// response stays on about:blank there. In a browser tab it is saved from the page itself.
describe('Download of an attachment', () => {
  const FILE = '0199f3a2-7c10-7000-8000-0000000000f1';
  const card = (kind: 'file' | 'text') => ev('event.attachment', 4, (e) => (e.payload = { artifact_id: FILE, kind, name: 'notes.txt' }));
  const download = () => button('Download')!;
  const press = (b: HTMLButtonElement) => act(async () => void b.click());
  const withNavigator = (standalone: boolean, share: ReturnType<typeof vi.fn>) => {
    Object.defineProperty(navigator, 'share', { value: share, configurable: true });
    if (standalone) Object.defineProperty(navigator, 'standalone', { value: true, configurable: true });
  };
  const open = vi.fn();

  /** `body`: the file's bytes come once it resolves. */
  const start = async (standalone: boolean, share: ReturnType<typeof vi.fn>, body?: Promise<void>, kind: 'file' | 'text' = 'file') => {
    const { app, api } = setup('idle', { history: [...HISTORY.slice(0, 3), card(kind)] });
    Object.assign(api, {
      artifact: vi.fn(async () => ({ id: FILE, kind, name: 'notes.txt', mime: 'text/plain', size: 5, sha256: '', created_at: '' })),
      artifactLink: vi.fn(async () => ({ url: 'https://hub.test/a/notes', expires_at: new Date(Date.now() + 600_000).toISOString() })),
    });
    vi.stubGlobal(
      'fetch',
      vi.fn(async () => {
        await body;
        return new Response('hello', { status: 200 });
      }),
    );
    vi.stubGlobal('open', open);
    withNavigator(standalone, share);
    await mount(app);
    return app;
  };

  afterEach(() => {
    vi.unstubAllGlobals();
    open.mockReset();
    // @ts-expect-error: removes what the test defined
    delete navigator.standalone;
    // @ts-expect-error: removes what the test defined
    delete navigator.share;
  });

  it('shares the file from the home-screen app, with no window, saying meanwhile that it loads', async () => {
    const share = vi.fn(async (_: { files: File[] }) => {});
    let release!: () => void;
    const app = await start(true, share, new Promise<void>((r) => (release = r)));
    const kept = vi.spyOn(app.artifactCache, 'putBlob');
    await press(download());
    await vi.waitFor(() => expect($('.notice-ready')?.textContent).toBe('Downloading notes.txt…'));
    expect(share).not.toHaveBeenCalled();
    release();
    await vi.waitFor(() => expect(share).toHaveBeenCalledTimes(1));
    const { files } = share.mock.calls[0][0];
    expect(files).toHaveLength(1);
    expect([files[0].name, files[0].type, await files[0].text()]).toEqual(['notes.txt', 'text/plain', 'hello']);
    expect(open).not.toHaveBeenCalled();
    expect($('.notice')).toBeNull();
    // A Download is not kept on the device (SPEC §12).
    expect(kept).not.toHaveBeenCalled();
  });

  describe('two files', () => {
    const OTHER = '0199f3a2-7c10-7000-8000-0000000000f2';
    const names: Record<string, string> = { [FILE]: 'a.txt', [OTHER]: 'b.zip' };
    const lines = () => [...root.querySelectorAll('.notice-ready')].map((n) => n.textContent);
    const downloads = () => [...root.querySelectorAll<HTMLButtonElement>('button')].filter((b) => b.textContent?.trim() === 'Download');

    /** `bodies`: each file's bytes come once its promise resolves. */
    const startTwo = async (share: ReturnType<typeof vi.fn>, bodies: Record<string, Promise<void>>) => {
      const att = (seq: number, id: string) =>
        ev('event.attachment', seq, (e) => (e.payload = { artifact_id: id, kind: 'file', name: names[id] }));
      const { app, api } = setup('idle', { history: [...HISTORY.slice(0, 3), att(4, FILE), att(5, OTHER)] });
      Object.assign(api, {
        artifact: vi.fn(async (id: string) => ({ id, kind: 'file', name: names[id], mime: 'text/plain', size: 5, sha256: '', created_at: '' })),
        artifactLink: vi.fn(async (id: string) => ({ url: `https://hub.test/a/${id}`, expires_at: new Date(Date.now() + 600_000).toISOString() })),
      });
      vi.stubGlobal(
        'fetch',
        vi.fn(async (url: string) => {
          await bodies[String(url).split('/a/')[1].split('?')[0]];
          return new Response('hello', { status: 200 });
        }),
      );
      vi.stubGlobal('open', open);
      withNavigator(true, share);
      await mount(app);
    };

    it('a file that comes while the sheet of another is open gets its Save', async () => {
      let releaseA!: () => void;
      let releaseB!: () => void;
      const share = vi
        .fn<(_: { files: File[] }) => Promise<void>>()
        .mockResolvedValueOnce(undefined)
        .mockRejectedValueOnce(new DOMException('share() is already in progress', 'InvalidStateError'))
        .mockResolvedValue(undefined);
      await startTwo(share, { [FILE]: new Promise((r) => (releaseA = r)), [OTHER]: new Promise((r) => (releaseB = r)) });
      await press(downloads()[0]);
      await press(downloads()[1]);
      await vi.waitFor(() => expect(lines()).toEqual(['Downloading a.txt…', 'Downloading b.zip…']));
      releaseA();
      await vi.waitFor(() => expect(lines()).toEqual(['Downloading b.zip…']));
      releaseB();
      await vi.waitFor(() => expect(lines()).toEqual(['b.zip is downloaded Save']));
      expect($('.notice:not(.notice-ready)')).toBeNull();
      await press(button('Save')!);
      expect(share.mock.calls.map((c) => c[0].files[0].name)).toEqual(['a.txt', 'b.zip', 'b.zip']);
      expect(lines()).toEqual([]);
    });

    it('a Save waiting for its press stays while another file loads and is shared', async () => {
      let releaseB!: () => void;
      const share = vi.fn<(_: { files: File[] }) => Promise<void>>().mockRejectedValueOnce(new DOMException('', 'NotAllowedError')).mockResolvedValue(undefined);
      await startTwo(share, { [OTHER]: new Promise((r) => (releaseB = r)) });
      await press(downloads()[0]);
      await vi.waitFor(() => expect(lines()).toEqual(['a.txt is downloaded Save']));
      await press(downloads()[1]);
      await vi.waitFor(() => expect(lines()).toEqual(['a.txt is downloaded Save', 'Downloading b.zip…']));
      releaseB();
      await vi.waitFor(() => expect(share).toHaveBeenCalledTimes(2));
      await act(async () => {});
      expect(lines()).toEqual(['a.txt is downloaded Save']);
    });
  });

  it('opens a window for "Open" in the home-screen app: only a download goes to the sheet', async () => {
    const share = vi.fn(async () => {});
    await start(true, share, undefined, 'text');
    await press(button('Open')!);
    expect(open).toHaveBeenCalledWith('about:blank', '_blank');
    expect(share).not.toHaveBeenCalled();
  });

  it('asks for a press of Save when the sheet came too late, and shares the same file then', async () => {
    const share = vi.fn<(_: { files: File[] }) => Promise<void>>().mockRejectedValueOnce(new DOMException('', 'NotAllowedError')).mockResolvedValue(undefined);
    await start(true, share);
    await press(download());
    await vi.waitFor(() => expect($('.notice-ready')?.textContent).toContain('notes.txt is downloaded'));
    await press(button('Save')!);
    expect(share).toHaveBeenCalledTimes(2);
    expect(share.mock.calls[1][0].files[0]).toBe(share.mock.calls[0][0].files[0]);
    expect($('.notice-ready')).toBeNull();
  });

  it('saves the file from the page in a browser tab: no window, which would stay blank', async () => {
    const share = vi.fn(async () => {});
    const clicked: HTMLAnchorElement[] = [];
    const click = vi.spyOn(HTMLAnchorElement.prototype, 'click').mockImplementation(function (this: HTMLAnchorElement) {
      clicked.push(this);
    });
    try {
      await start(false, share);
      await press(download());
      await vi.waitFor(() => expect(clicked).toHaveLength(1));
      expect(clicked[0].href).toBe('https://hub.test/a/notes?dl=1');
      expect(clicked[0].hasAttribute('download')).toBe(true);
      // The link is not left in the page.
      expect(clicked[0].isConnected).toBe(false);
      expect(open).not.toHaveBeenCalled();
      expect(share).not.toHaveBeenCalled();
    } finally {
      click.mockRestore();
    }
  });

  it('opens a window for "Open" in a browser tab, as before', async () => {
    await start(false, vi.fn(async () => {}), undefined, 'text');
    await press(button('Open')!);
    expect(open).toHaveBeenCalledWith('about:blank', '_blank');
  });
});
