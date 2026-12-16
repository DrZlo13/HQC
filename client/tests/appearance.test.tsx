// T49 through the UI against the mock hub: the project settings page (Appearance, the
// workspaces moved in from the sidebar, Project), the Appearance dialog with its live preview,
// Settings as sections in the column, the app theme there, and the theme on the document root
// following the user's theme and the current project.

import { afterAll, beforeAll, expect, it } from 'vitest';
import { render } from 'preact';
import { Window } from 'happy-dom';
// @ts-expect-error plain JS module without types
import { startMock } from '../mock/server.mjs';
import { Api } from '../src/api';
import { AppState } from '../src/app';
import { colorHex, themeVars } from '../src/theme';
import { App } from '../src/ui/App';
import { CLIENT_VERSION } from '../src/version';
import { ProjectSettings } from '../src/ui/ProjectSettings';
import { HubSocket } from '../src/ws';
import { reloadIs } from './reload-probe';

let mock: { url: string; close(): Promise<void> };
let win: Window;
let app: AppState;
let root: HTMLElement;
const saved: Record<string, PropertyDescriptor | undefined> = {};

function installGlobals(w: Window) {
  const g = globalThis as Record<string, unknown>;
  const map: Record<string, unknown> = {
    window: w,
    document: w.document,
    location: w.location,
    // The back arrows and the column of Settings step through it (nav.ts).
    history: w.history,
    addEventListener: w.addEventListener.bind(w),
    removeEventListener: w.removeEventListener.bind(w),
    prompt: () => '',
    confirm: () => true,
    requestAnimationFrame: w.requestAnimationFrame.bind(w),
    cancelAnimationFrame: w.cancelAnimationFrame.bind(w),
    getComputedStyle: w.getComputedStyle.bind(w),
  };
  for (const [k, v] of Object.entries(map)) {
    saved[k] = Object.getOwnPropertyDescriptor(g, k);
    Object.defineProperty(g, k, { value: v, configurable: true, writable: true });
  }
}

function restoreGlobals() {
  const g = globalThis as Record<string, unknown>;
  for (const [k, d] of Object.entries(saved)) {
    if (d) Object.defineProperty(g, k, d);
    else delete g[k];
  }
}

async function until<T>(what: string, fn: () => T | null | undefined | false, ms = 5000): Promise<T> {
  const end = Date.now() + ms;
  for (;;) {
    const v = fn();
    if (v) return v;
    if (Date.now() > end) throw new Error(`timeout waiting for ${what}\n${root.textContent}`);
    await new Promise((r) => setTimeout(r, 10));
  }
}

/** Waits until an answer of the hub passes `ok`. */
async function eventually<T>(what: string, read: () => Promise<T>, ok: (v: T) => boolean): Promise<T> {
  for (let i = 0; i < 100; i++) {
    const v = await read();
    if (ok(v)) return v;
    await new Promise((r) => setTimeout(r, 20));
  }
  throw new Error(`the hub never had: ${what}`);
}

const $ = <E extends Element = HTMLElement>(sel: string) => root.querySelector<E>(sel);
const $$ = (sel: string) => [...root.querySelectorAll<HTMLElement>(sel)];
/** Opens (or closes) the `i`th row of the rows `sel`: its form, Delete and the rest are there. */
const openRow = (sel: string, i: number) => $$(sel)[i].querySelector<HTMLButtonElement>('.lrow-chevron')!.click();
const button = (text: string, scope = '') =>
  $$(`${scope} button`).find((b) => b.textContent?.trim() === text) as HTMLButtonElement | undefined;
const rootVar = (k: string) => document.documentElement.style.getPropertyValue(k);

function pickFile(input: HTMLInputElement, file: File) {
  Object.defineProperty(input, 'files', { value: [file], configurable: true });
  input.dispatchEvent(new win.Event('change', { bubbles: true }) as unknown as Event);
}

/** A PNG header: the hub checks the magic bytes and the size in pixels, the mock the first. */
function png(): File {
  const b = new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 13, 0x49, 0x48, 0x44, 0x52, 0, 0, 1, 0, 0, 0, 1, 0]);
  return new File([b], 'logo.png', { type: 'image/png' });
}

/** While set, the answers to `GET …/sessions` wait for it: a refresh of the lists stays in
 *  flight, as on a hub with many sessions. */
let hold: Promise<void> | null = null;
let held = 0;
/** `GET /api/projects` requests: one per round of a refresh. */
let projectLists = 0;
/** `PATCH` requests: what the page sent the hub. */
let patches = 0;
const holdingFetch: typeof fetch = async (input, init) => {
  if (init?.method === 'GET' && /\/api\/projects$/.test(String(input))) projectLists++;
  if (init?.method === 'PATCH') patches++;
  const res = await fetch(input, init);
  if (hold && init?.method === 'GET' && /\/sessions$/.test(String(input))) {
    held++;
    await hold;
  }
  return res;
};

beforeAll(async () => {
  mock = await startMock({ speed: 0.05 });
  win = new Window({ url: 'http://hqc.test/' });
  installGlobals(win);
  app = new AppState(
    new Api(mock.url, holdingFetch),
    new HubSocket({ url: mock.url.replace('http', 'ws') + '/api/ws', WebSocketImpl: WebSocket }),
  );
  root = win.document.createElement('div') as unknown as HTMLElement;
  win.document.body.appendChild(root as never);
  render(<App app={app} />, root);
  await app.init();
});

afterAll(async () => {
  render(null, root);
  await new Promise((r) => setTimeout(r, 50));
  app.socket.stop();
  await mock.close();
  await win.happyDOM.close();
  restoreGlobals();
});

it('opens the project settings from the column\'s "⋯": appearance, workspaces, project', async () => {
  const personal = app.me!.personal_project_id;
  (await until('project menu', () => $<HTMLButtonElement>('.side-head .btn-project-menu')))!.click();
  const gear = await until('settings item', () => $<HTMLAnchorElement>('.ctx-menu .btn-project-settings'));
  expect(gear.getAttribute('href')).toBe(`#/p/${personal}/settings`);
  gear.click();
  await until('menu closed', () => !$('.ctx-menu'));
  // The workspaces left the sidebar.
  expect($$('.sessions a').some((a) => a.textContent === 'Project workspaces')).toBe(false);
  location.hash = gear.getAttribute('href')!;
  await until('settings page', () => $('.project-settings'));
  expect($('.project-settings .bar .title')!.textContent).toBe('Project settings');
  expect($('.project-settings .bar .state')!.textContent).toBe('Personal');
  // The mock's MCP servers and skills load after the page: their sections come last, once they do.
  await until('mcp servers', () => $('.project-settings .mcp-project-servers'));
  await until('skills', () => $('.project-settings .skill-project-skills'));
  await until('agents', () => $('.project-settings .agent-project-agents'));
  expect($$('.project-settings h2').map((h) => h.textContent)).toEqual(['Appearance', 'Quick messages', 'Workspaces', 'MCP servers', 'Skills', 'Agents']);
  // The personal project gets an appearance, but no rename or delete (SPEC §3).
  expect($('.ps-look .ps-color')!.textContent).toBe('Slate');
  const row = await until('workspace row', () => $('.workspace-row'));
  expect(row.querySelector('.workspace-name')!.textContent).toBe('home-mac');
  // The worker's name once the workers are loaded.
  await until('worker name', () => row.querySelector('.workspace-path')!.textContent === 'home-mac:~/work/hqc');
  expect(row.querySelector('.tag')!.textContent).toBe('default');
  expect(row.querySelector('.mirror-toggle')!.textContent).toBe('VS Code sessions');
  expect(button('Remove', '.workspace-row')).toBeDefined();
  expect(button('Add a workspace')).toBeDefined();
  expect(button('Import from Claude Code')).toBeDefined();
  expect($('.btn-rename-project')).toBeNull();
  expect($('.btn-delete-project')).toBeNull();
});

it("keeps the project's quick messages: an added, an edited and a deleted one each leave the whole list on the hub", async () => {
  const pid = app.me!.personal_project_id;
  location.hash = `#/p/${pid}/settings`;
  await until('quick messages', () => $('.quick-messages'));
  const stored = async () => (await app.api.projects()).find((p) => p.id === pid)!.quick_messages;
  const type = async (text: string) => {
    const area = await until('the form', () => $<HTMLTextAreaElement>('.quick-input'));
    area.value = text;
    area.dispatchEvent(new win.Event('input', { bubbles: true }) as unknown as Event);
    await new Promise((r) => setTimeout(r, 10));
  };
  const save = async () => {
    $<HTMLButtonElement>('.btn-quick-save')!.click();
    await until('the form closed', () => !$('.quick-form'));
  };
  const texts = () => $$('.quick-text').map((t) => t.textContent);
  expect(texts()).toEqual([]);

  for (const text of ['Continue', 'Run the tests\nand fix what fails']) {
    $<HTMLButtonElement>('.btn-quick-add')!.click();
    await type(text);
    await save();
  }
  expect(await stored()).toEqual(['Continue', 'Run the tests\nand fix what fails']);
  expect(texts()).toEqual(['Continue', 'Run the tests\nand fix what fails']);

  // A blank text is not saved.
  $<HTMLButtonElement>('.btn-quick-add')!.click();
  await type('   ');
  expect($<HTMLButtonElement>('.btn-quick-save')!.disabled).toBe(true);
  $<HTMLButtonElement>('.btn-quick-cancel')!.click();
  await until('the form closed', () => !$('.quick-form'));

  // Edited in place: the row opens with its text in the form, the order stays.
  openRow('.quick-row', 0);
  expect(await until('the form', () => $<HTMLTextAreaElement>('.quick-input')).then((a) => a.value)).toBe('Continue');
  await type('Continue, please');
  await save();
  expect(await stored()).toEqual(['Continue, please', 'Run the tests\nand fix what fails']);

  // Deleted: gone from the hub at once, "Deleted «…» · Undo" in its place; Undo puts it back
  // where it was.
  openRow('.quick-row', 0);
  (await until('Delete', () => $<HTMLButtonElement>('.btn-quick-delete')))!.click();
  expect((await until('Undo', () => $('.quick-list .lrow-undo'))).textContent).toBe('Deleted «Continue, please»Undo');
  expect(texts()).toEqual(['Run the tests\nand fix what fails']);
  await eventually('deleted', stored, (l) => l.length === 1);
  $<HTMLButtonElement>('.quick-list .btn-undo')!.click();
  await eventually('restored', stored, (l) => l.length === 2);
  expect(await stored()).toEqual(['Continue, please', 'Run the tests\nand fix what fails']);
  await until('back', () => texts().length === 2 && !$('.quick-list .lrow-undo'));
  // Each delete goes on its own.
  for (const left of [1, 0]) {
    openRow('.quick-row', 0);
    (await until('Delete', () => $<HTMLButtonElement>('.btn-quick-delete')))!.click();
    await eventually('deleted', stored, (l) => l.length === left);
  }
});

it("sends the hub's list with the one change: what another device added is kept, and an error shows", async () => {
  const pid = app.me!.personal_project_id;
  location.hash = `#/p/${pid}/settings`;
  await until('quick messages', () => $('.quick-messages'));
  await app.api.patchProject(pid, { quick_messages: [] });
  await app.refreshProject(pid);
  const texts = () => $$('.quick-text').map((t) => t.textContent);
  const type = async (text: string) => {
    const area = await until('the form', () => $<HTMLTextAreaElement>('.quick-input'));
    area.value = text;
    area.dispatchEvent(new win.Event('input', { bubbles: true }) as unknown as Event);
    await new Promise((r) => setTimeout(r, 10));
  };
  const stored = async () => (await app.api.projects()).find((p) => p.id === pid)!.quick_messages;
  const add = async (text: string) => {
    $<HTMLButtonElement>('.btn-quick-add')!.click();
    await type(text);
    $<HTMLButtonElement>('.btn-quick-save')!.click();
    await until('the form closed', () => !$('.quick-form'));
  };
  await add('mine');
  expect(texts()).toEqual(['mine']);

  // Another device adds one and drops nothing of ours; this page has not heard of it.
  await app.api.patchProject(pid, { quick_messages: ['mine', 'from the phone'] });
  expect(texts()).toEqual(['mine']);
  await add('second');
  expect(await stored()).toEqual(['mine', 'from the phone', 'second']);
  expect(texts()).toEqual(['mine', 'from the phone', 'second']);

  // An edit replaces the message it started from, wherever it is now; one gone is added.
  openRow('.quick-row', 2);
  await type('second, edited');
  await app.api.patchProject(pid, { quick_messages: ['from the phone', 'mine', 'second'] });
  $<HTMLButtonElement>('.btn-quick-save')!.click();
  await until('the form closed', () => !$('.quick-form'));
  expect(await stored()).toEqual(['from the phone', 'mine', 'second, edited']);
  openRow('.quick-row', 0);
  await type('gone');
  await app.api.patchProject(pid, { quick_messages: ['mine', 'second, edited'] });
  $<HTMLButtonElement>('.btn-quick-save')!.click();
  await until('the form closed', () => !$('.quick-form'));
  expect(await stored()).toEqual(['mine', 'second, edited', 'gone']);
  expect(texts()).toEqual(['mine', 'second, edited', 'gone']);

  // A delete removes the message it was pressed on; one the hub no longer has sends nothing.
  await app.api.patchProject(pid, { quick_messages: ['mine', 'second, edited', 'gone', 'later'] });
  openRow('.quick-row', 1);
  (await until('Delete', () => $<HTMLButtonElement>('.btn-quick-delete')))!.click();
  await eventually('deleted', stored, (l) => l.length === 3);
  expect(await stored()).toEqual(['mine', 'gone', 'later']);
  await until('refreshed', () => texts().join('|') === 'mine|gone|later');
  await app.api.patchProject(pid, { quick_messages: ['mine', 'later'] });
  const sent = patches;
  openRow('.quick-row', 1);
  (await until('Delete', () => $<HTMLButtonElement>('.btn-quick-delete')))!.click();
  await until('refreshed', () => texts().join('|') === 'mine|later' && !$('.quick-list .lrow-undo'));
  expect(patches).toBe(sent);
  expect(await stored()).toEqual(['mine', 'later']);

  // The hub's refusal shows under the list, the form stays; Cancel clears it.
  openRow('.quick-row', 0);
  await type('x'.repeat(10001));
  $<HTMLButtonElement>('.btn-quick-save')!.click();
  await until('the hub\'s refusal', () => $('.quick-messages .error-text'));
  expect($('.quick-messages .error-text')!.textContent).toContain('longer than 10000 characters');
  expect($('.quick-form')).not.toBeNull();
  $<HTMLButtonElement>('.btn-quick-cancel')!.click();
  await until('closed', () => !$('.quick-form') && !$('.quick-messages .error-text'));

  // The list changes under an open edit: the row follows its message by text, and stands open
  // at the end when the message is gone, with what is typed, no Delete and a working Cancel.
  openRow('.quick-row', 1);
  await type('later, edited');
  await app.api.patchProject(pid, { quick_messages: ['new first', 'mine', 'later'] });
  await app.refreshProject(pid);
  await until('the row in its place', () => texts().join('|') === 'new first|mine|later');
  expect($<HTMLTextAreaElement>('.quick-row.is-open .quick-input')!.value).toBe('later, edited');
  await app.api.patchProject(pid, { quick_messages: ['mine'] });
  await app.refreshProject(pid);
  await until('the row at the end', () => texts().join('|') === 'mine|later');
  const left = $$('.quick-row')[1];
  expect(left.classList.contains('is-open')).toBe(true);
  expect(left.querySelector<HTMLTextAreaElement>('.quick-input')!.value).toBe('later, edited');
  expect(left.querySelector('.btn-quick-delete')).toBeNull();
  left.querySelector<HTMLButtonElement>('.btn-quick-cancel')!.click();
  await until('closed', () => !$('.quick-form') && texts().join('|') === 'mine');
  await app.api.patchProject(pid, { quick_messages: [] });
  await app.refreshProject(pid);
});

it("shows the client's version at the foot of the Settings column", async () => {
  const from = location.hash;
  location.hash = '#/settings';
  const line = await until('the version line', () => $<HTMLElement>('.settings-side .settings-foot .settings-version'));
  expect(line.textContent?.trim()).toBe(`Client ${CLIENT_VERSION.spec} · ${CLIENT_VERSION.commit}`);
  expect(line.title).toBe(`Built from SPEC ${CLIENT_VERSION.spec}, commit ${CLIENT_VERSION.commit}`);
  location.hash = from;
});

it("Settings has the user's own quick messages: add, edit in place, delete; each save sends the hub's list with the one change, and a refusal shows", async () => {
  const from = location.hash;
  location.hash = '#/settings/messages';
  await until('the section', () => $('.settings-quick'));
  expect($('.settings-quick .list-title')!.textContent).toBe('Quick messages');
  const stored = async () => (await app.api.me()).quick_messages;
  const texts = () => $$('.quick-text').map((t) => t.textContent);
  const type = async (text: string) => {
    const area = await until('the form', () => $<HTMLTextAreaElement>('.quick-input'));
    area.value = text;
    area.dispatchEvent(new win.Event('input', { bubbles: true }) as unknown as Event);
    await new Promise((r) => setTimeout(r, 10));
  };
  const save = async () => {
    $<HTMLButtonElement>('.btn-quick-save')!.click();
    await until('the form closed', () => !$('.quick-form'));
  };
  const add = async (text: string) => {
    $<HTMLButtonElement>('.btn-quick-add')!.click();
    await type(text);
    await save();
  };
  expect(texts()).toEqual([]);

  await add('What is going on?');
  await add('Merge');
  expect(await stored()).toEqual(['What is going on?', 'Merge']);
  expect(texts()).toEqual(['What is going on?', 'Merge']);
  expect(app.me!.quick_messages).toEqual(['What is going on?', 'Merge']);

  // Another device adds one: nothing of it is dropped by the next save.
  await app.api.setUserQuickMessages(['What is going on?', 'Merge', 'from the phone']);
  await add('last');
  expect(await stored()).toEqual(['What is going on?', 'Merge', 'from the phone', 'last']);

  // Edited in place, the order stays; deleted, the one pressed goes at once.
  openRow('.quick-row', 1);
  await type('Merge it');
  await save();
  expect(await stored()).toEqual(['What is going on?', 'Merge it', 'from the phone', 'last']);
  openRow('.quick-row', 2);
  (await until('Delete', () => $<HTMLButtonElement>('.btn-quick-delete')))!.click();
  await until('Undo', () => $('.quick-list .lrow-undo'));
  expect(texts()).toEqual(['What is going on?', 'Merge it', 'last']);
  await eventually('deleted', stored, (l) => l.length === 3);
  expect(await stored()).toEqual(['What is going on?', 'Merge it', 'last']);

  // The hub's refusal shows under the list, and the form stays.
  openRow('.quick-row', 0);
  await type('x'.repeat(10001));
  $<HTMLButtonElement>('.btn-quick-save')!.click();
  await until("the hub's refusal", () => $('.page-body .error-text'));
  expect($('.page-body .error-text')!.textContent).toContain('longer than 10000 characters');
  expect($('.quick-form')).not.toBeNull();
  expect(await stored()).toEqual(['What is going on?', 'Merge it', 'last']);
  $<HTMLButtonElement>('.btn-quick-cancel')!.click();
  await until('closed', () => !$('.quick-form') && !$('.page-body .error-text'));

  await app.api.setUserQuickMessages([]);
  await app.refreshUserQuickMessages();
  location.hash = from;
  await until('the project settings again', () => $('.quick-messages'));
});

it("Settings has the user's reactions: the five defaults, then add, edit in place, read with the next message, delete; each save sends the hub's list with the one change, and a refusal shows", async () => {
  const from = location.hash;
  location.hash = '#/settings/reactions';
  await until('the section', () => $('.settings-reactions'));
  expect($$('.list-title').map((t) => t.textContent)).toEqual(['Yours', 'Agent reactions']);
  const stored = async () => (await app.api.me()).reactions.map((o) => [o.emoji, o.meaning, o.quiet]);
  const shown = () => $$('.reaction-row').map((r) => [r.querySelector('.reaction-emoji')!.textContent, r.querySelector('.reaction-text')!.textContent, !!r.querySelector('.reaction-quiet-tag')]);
  const storedBy = async (what: string, ok: (list: (string | boolean)[][]) => boolean) => {
    for (let i = 0; i < 100; i++) {
      if (ok(await stored())) return;
      await new Promise((r) => setTimeout(r, 20));
    }
    throw new Error(`the hub never stored: ${what}`);
  };
  const typeInto = async (name: string, value: string) => {
    const input = await until('the form', () => $<HTMLInputElement>(`input[name=${name}]`));
    input.value = value;
    input.dispatchEvent(new win.Event('input', { bubbles: true }) as unknown as Event);
    await new Promise((r) => setTimeout(r, 10));
  };
  const save = async () => {
    $<HTMLButtonElement>('.btn-reaction-save')!.click();
    await until('the form closed', () => !$('.reaction-form'));
  };
  // The defaults are what the hub gives until the list is changed; only 👌 is no turn.
  await until('the five', () => $$('.reaction-row').length === 5);
  expect(shown().map((r) => [r[0], r[2]])).toEqual([['👍', false], ['👎', false], ['✋', false], ['❓', false], ['👌', true]]);
  expect(shown()[0][1]).toBe('Done');
  expect($('.reaction-quiet-tag')!.textContent).toBe('read with your next message');

  $<HTMLButtonElement>('.btn-reaction-add')!.click();
  await typeInto('reaction-emoji', '🤡');
  expect($<HTMLButtonElement>('.btn-reaction-save')!.disabled, 'no meaning yet').toBe(true);
  await typeInto('reaction-meaning', 'This is a clown show');
  const quiet = $<HTMLInputElement>('.reaction-form input[name=reaction-quiet]')!;
  expect(quiet.parentElement!.textContent).toBe('The agent reads it with your next message: it does not answer it on its own');
  quiet.checked = true;
  quiet.dispatchEvent(new win.Event('change', { bubbles: true }) as unknown as Event);
  await new Promise((r) => setTimeout(r, 10));
  await save();
  expect((await stored())[5]).toEqual(['🤡', 'This is a clown show', true]);
  expect(shown()[5]).toEqual(['🤡', 'This is a clown show', true]);
  expect(app.me!.reactions).toHaveLength(6);

  // Another device changes the list: nothing of it is dropped by the next change.
  const other = (await app.api.me()).reactions.filter((o) => o.emoji !== '✋');
  await app.api.setUserReactions([...other, { emoji: '🙈', meaning: 'from the phone', quiet: false }]);
  openRow('.reaction-row', 0);
  (await until('the form', () => $<HTMLInputElement>('.reaction-row.is-open input[name=reaction-quiet]')))!.click();
  await new Promise((r) => setTimeout(r, 10));
  await save();
  await storedBy('toggled', (l) => l[0][2] === true);
  expect((await stored()).map((o) => o[0])).toEqual(['👍', '👎', '❓', '👌', '🤡', '🙈']);
  await until('the tag', () => shown()[0][2] === true);

  // Edited in place, the order stays; deleted, the one pressed goes at once.
  openRow('.reaction-row', 1);
  expect((await until('the form', () => $<HTMLInputElement>('input[name=reaction-emoji]'))).value).toBe('👎');
  await typeInto('reaction-meaning', 'Wrong');
  await save();
  expect((await stored())[1]).toEqual(['👎', 'Wrong', false]);
  openRow('.reaction-row', 2);
  (await until('Delete', () => $<HTMLButtonElement>('.btn-reaction-delete')))!.click();
  expect((await until('Undo', () => $('.reaction-list .lrow-undo'))).textContent).toBe('Deleted «❓ Explain, I did not understand»Undo');
  await storedBy('deleted', (l) => l.length === 5);
  expect((await stored()).map((o) => o[0])).toEqual(['👍', '👎', '👌', '🤡', '🙈']);
  await until('the rows', () => $$('.reaction-row').length === 5);

  // The hub's refusal (the emoji twice) shows under the list, and the form stays.
  $<HTMLButtonElement>('.btn-reaction-add')!.click();
  await typeInto('reaction-emoji', '🤡');
  await typeInto('reaction-meaning', 'again');
  $<HTMLButtonElement>('.btn-reaction-save')!.click();
  await until("the hub's refusal", () => $('.page-body .error-text'));
  expect($('.page-body .error-text')!.textContent).toContain('twice');
  expect($('.reaction-form')).not.toBeNull();
  $<HTMLButtonElement>('.btn-reaction-cancel')!.click();
  await until('closed', () => !$('.reaction-form') && !$('.page-body .error-text'));

  await app.api.setUserReactions([]);
  await app.refreshUserReactions();
  await until('no rows', () => $$('.reaction-row').length === 0);
  location.hash = from;
  await until('the project settings again', () => $('.quick-messages'));
});

it('previews in the dialog, changes nothing on Cancel and saves color and icon', async () => {
  const pid = app.me!.personal_project_id;
  expect(rootVar('--accent')).toBe(colorHex('slate'));
  expect(rootVar('--bg')).toBe('#1D1B18');
  button('Change icon and color')!.click();
  const dialog = await until('dialog', () => $('[role=dialog][aria-label="Project appearance"]'));
  expect(dialog.querySelector('.sub')!.textContent).toContain('Personal');
  // No icon yet: Letters, with the first letters.
  expect(dialog.querySelector('.seg.is-on')!.textContent).toBe('Letters');
  expect($<HTMLInputElement>('input[name=letters]')!.value).toBe('P');

  button('Emoji', '[role=dialog]')!.click();
  (await until('emoji grid', () => $<HTMLButtonElement>('button[aria-label="Use 🛰️"]')))!.click();
  $<HTMLButtonElement>('button.color-pick[aria-label="Plum"]')!.click();
  // The app theme is on the Settings page, not here.
  expect(button('Graphite', '[role=dialog]')).toBeUndefined();
  // Live: the dialog and its preview take the choice, in the app theme; the app does not
  // until Save.
  await until('preview', () => $('.preview-tile.is-current')?.textContent === '🛰️');
  const preview = themeVars(colorHex('plum'), 'warm');
  const box = $('[role=dialog]')!;
  expect(box.style.getPropertyValue('--accent')).toBe(preview['--accent']);
  expect(box.style.getPropertyValue('--rail')).toBe(preview['--rail']);
  expect(box.style.getPropertyValue('--mark-bg')).toBe(preview['--mark-bg']);
  expect(rootVar('--accent')).toBe(colorHex('slate'));
  expect($$('.preview-row .preview-sub').map((s) => s.textContent)).toEqual(['Running', 'Waiting for permission', 'Idle']);

  button('Cancel', '[role=dialog]')!.click();
  await until('closed', () => !$('[role=dialog]'));
  expect(app.projects.get(pid)!.color).toBe('slate');
  expect(app.theme()).toBe('warm');

  button('Change icon and color')!.click();
  await until('dialog again', () => $('[role=dialog]'));
  button('Emoji', '[role=dialog]')!.click();
  (await until('emoji grid', () => $<HTMLButtonElement>('button[aria-label="Use 🛰️"]')))!.click();
  $<HTMLButtonElement>('button.color-pick[aria-label="Plum"]')!.click();
  await until('picked', () => $('.color-pick.is-on')?.getAttribute('aria-label') === 'Plum');
  button('Save', '[role=dialog]')!.click();
  await until('saved', () => !$('[role=dialog]'));
  expect(app.projects.get(pid)).toMatchObject({ color: 'plum', icon: { kind: 'emoji', value: '🛰️' } });
  expect(app.me!.theme).toBe('warm');
  // On the hub, as another device sees it after a reload.
  expect((await app.api.projects()).find((p) => p.id === pid)).toMatchObject({ color: 'plum', icon: { value: '🛰️' } });
  // The root follows: the project's accent, the neutrals of the theme; the rail shows the emoji.
  await until('root vars', () => rootVar('--accent') === colorHex('plum'));
  expect(rootVar('--bg')).toBe('#1D1B18');
  expect(rootVar('--waiting')).toBe('#F2B35B');
  expect($('.rail-project.is-current')!.textContent).toBe('🛰️');
  expect($('.ps-look .ps-color')!.textContent).toBe('Plum');
});

it('saves letters in upper case and uploads an image; a wrong file never leaves the client', async () => {
  const pid = app.me!.personal_project_id;
  button('Change icon and color')!.click();
  await until('dialog', () => $('[role=dialog]'));
  expect($('[role=dialog] .seg.is-on')!.textContent).toBe('Emoji');
  button('Letters', '[role=dialog]')!.click();
  const input = await until('letters', () => $<HTMLInputElement>('input[name=letters]'));
  input.value = 'hq';
  input.dispatchEvent(new win.Event('input', { bubbles: true }) as unknown as Event);
  await until('preview letters', () => $('.preview-tile.is-current')?.textContent === 'HQ');
  button('Save', '[role=dialog]')!.click();
  await until('saved', () => !$('[role=dialog]'));
  expect(app.projects.get(pid)!.icon).toEqual({ kind: 'letters', value: 'HQ' });
  expect($('.rail-project.is-current')!.textContent).toBe('HQ');

  button('Change icon and color')!.click();
  await until('dialog', () => $('[role=dialog]'));
  button('Image', '[role=dialog]')!.click();
  const file = await until('file input', () => $<HTMLInputElement>('.drop-zone input[type=file]'));
  expect(file.getAttribute('accept')).toBe('image/png,image/jpeg,image/webp');
  // SVG: refused here, nothing uploaded; Save without an image says so.
  pickFile(file, new File(['<svg/>'], 'logo.svg', { type: 'image/svg+xml' }));
  await until('svg refused', () => $('.appearance-error')?.textContent === 'PNG, JPEG or WebP only');
  pickFile(file, new File([new Uint8Array(256 * 1024 + 1)], 'big.png', { type: 'image/png' }));
  await until('too large', () => $('.appearance-error')?.textContent === 'At most 256 KB');
  button('Save', '[role=dialog]')!.click();
  await until('no image', () => $('.appearance-error')?.textContent === 'Choose an image first');
  expect(app.projects.get(pid)!.icon?.kind).toBe('letters');

  pickFile(file, png());
  await until('picked', () => $('.drop-main')?.textContent === 'logo.png');
  button('Save', '[role=dialog]')!.click();
  await until('saved', () => !$('[role=dialog]'));
  const icon = app.projects.get(pid)!.icon;
  expect(icon?.kind).toBe('image');
  const url = icon?.kind === 'image' ? icon.url : '';
  expect(url).toMatch(new RegExp(`^/api/projects/${pid}/icon\\?v=`));
  expect($<HTMLImageElement>('.rail-project.is-current img')!.getAttribute('src')).toBe(url);
  const res = await fetch(mock.url + url);
  expect(res.headers.get('content-type')).toBe('image/png');
});

it('waits for a reload while the appearance dialog is open, and lets it go when it is closed', async () => {
  await reloadIs(true);
  button('Change icon and color')!.click();
  await until('dialog', () => $('[role=dialog]'));
  await reloadIs(false);
  button('Cancel', '[role=dialog]')!.click();
  await until('closed', () => !$('[role=dialog]'));
  await reloadIs(true);
});

it('waits for a reload once a quick message is typed, and lets it go when the form is cancelled', async () => {
  location.hash = `#/p/${app.me!.personal_project_id}/settings`;
  await until('quick messages', () => $('.quick-messages'));
  await reloadIs(true);
  $<HTMLButtonElement>('.btn-quick-add')!.click();
  const field = await until('the form', () => $<HTMLTextAreaElement>('.quick-form .quick-input'));
  // An empty form loses nothing.
  await reloadIs(true);
  field.value = 'Merge it';
  field.dispatchEvent(new win.Event('input', { bubbles: true }) as never);
  await reloadIs(false);
  $<HTMLButtonElement>('.btn-quick-cancel')!.click();
  await until('the form closed', () => !$('.quick-form'));
  await reloadIs(true);
});

it('Settings are sections in the column: Appearance first, one section beside them, the rail on Settings', async () => {
  const pid = app.me!.personal_project_id;
  location.hash = `#/p/${pid}`;
  await until('the project', () => $('.rail-project.is-current'));
  const nav = await until('the gear', () => $<HTMLAnchorElement>('a.rail-btn[href="#/settings"]'));
  location.hash = '#/settings';
  await until('the sections', () => $('.settings-side'));
  // The column has the sections, grouped, in place of the sessions.
  expect($('.settings-side .project-title')!.textContent).toBe('Settings');
  expect($$('.settings-nav-row .settings-name').map((n) => n.textContent)).toEqual([
    'Appearance',
    'Sessions',
    'Messages',
    'Reactions',
    'Workers',
    'MCP servers',
    'Skills',
    'Agents',
    'Models',
    'This device',
  ]);
  expect($$('.settings-caption').map((c) => c.textContent)).toEqual(['Workers and tools']);
  expect($('aside[aria-label="Project sessions"]')).toBeNull();
  // Appearance is shown; its row is the current one.
  expect($('.settings-page .bar h1')!.textContent).toBe('Appearance');
  expect($('.settings-nav-row.is-current .settings-name')!.textContent).toBe('Appearance');
  // The rail's Settings is the current place; no project is.
  expect(nav.classList.contains('is-current')).toBe(true);
  expect(nav.getAttribute('aria-current')).toBe('page');
  expect($('.rail-project.is-current')).toBeNull();
  // The arrow closes Settings, back to where they were opened (the macOS app finds it by its name).
  const back = $<HTMLAnchorElement>('.settings-side .btn-back')!;
  expect([back.getAttribute('aria-label'), back.getAttribute('href')]).toEqual(['Back to sessions', `#/p/${pid}`]);

  // A section of the column: its route, one section on the page, no arrow there.
  $<HTMLAnchorElement>('.settings-nav-row[href="#/settings/workers"]')!.click();
  await until('Workers', () => $('.settings-page .bar h1')!.textContent === 'Workers');
  expect(location.hash).toBe('#/settings/workers');
  expect($('.settings-nav-row.is-current .settings-name')!.textContent).toBe('Workers');
  expect($('.settings-page .worker-rows')).not.toBeNull();
  expect($('.settings-page .theme-group')).toBeNull();
  expect($('.settings-page .bar .back')).toBeNull();
  location.hash = '#/settings/device';
  await until('This device', () => $('.settings-page .bar h1')!.textContent === 'This device');
  // Keys on a computer.
  expect($('.settings-keys')).not.toBeNull();
  expect($('.settings-page .worker-rows')).toBeNull();
  back.click();
  await until('closed', () => location.hash === `#/p/${pid}` && !$('.settings-side'));
  expect(nav.classList.contains('is-current')).toBe(false);
});

it('picks the app theme on the Settings page: a light tile applies at once and goes to the hub', async () => {
  location.hash = '#/settings';
  await until('theme tiles', () => $$('.theme-group .base-pick').length === 6);
  expect($$('.settings-page .setting-label').map((h) => h.textContent)).toEqual(['Theme', 'Look', 'Thinking']);
  expect($$('.theme-group-label').map((l) => l.textContent)).toEqual(['Dark', 'Light']);
  expect($('.base-pick[aria-pressed=true]')!.textContent).toBe('Warm');
  button('Graphite', '[aria-label="Light themes"]')!.click();
  await until('picked', () => app.me?.theme === 'graphite_light');
  // On the hub (`PATCH /api/me`), as another device sees it after a reload.
  expect((await app.api.me()).theme).toBe('graphite_light');
  // No "Save": the root takes it at once, light neutrals and a light color scheme.
  await until('root vars', () => rootVar('--bg') === '#F6F7F9');
  expect(document.documentElement.style.getPropertyValue('color-scheme')).toBe('light');
  const on = $$('.base-pick[aria-pressed=true]');
  expect(on.map((b) => b.closest('.theme-group')!.getAttribute('aria-label') + ' ' + b.textContent)).toEqual(['Light themes Graphite']);
});

it('keeps a change saved while the lists are loading again', async () => {
  const pid = app.me!.personal_project_id;
  let release!: () => void;
  hold = new Promise((r) => (release = r));
  held = 0;
  // A session imported elsewhere makes the client fetch the projects and their sessions.
  const refresh = app.refreshSessions();
  try {
    await until('lists in flight', () => held > 0);

    location.hash = `#/p/${pid}/settings`;
    (await until('appearance button', () => button('Change icon and color')))!.click();
    await until('dialog', () => $('[role=dialog]'));
    button('Emoji', '[role=dialog]')!.click();
    (await until('emoji grid', () => $<HTMLButtonElement>('button[aria-label="Use 🦊"]')))!.click();
    await until('preview', () => $('.preview-tile.is-current')?.textContent === '🦊');
    button('Save', '[role=dialog]')!.click();
    await until('saved', () => !$('[role=dialog]'));
    expect($('.rail-project.is-current')!.textContent).toBe('🦊');
  } finally {
    hold = null;
    release();
  }
  await refresh;
  // The lists fetched before the save do not put the image back.
  expect(app.projects.get(pid)!.icon).toEqual({ kind: 'emoji', value: '🦊' });
  await new Promise((r) => setTimeout(r, 50));
  expect($('.rail-project.is-current')!.textContent).toBe('🦊');
});

it('loads the lists again when asked after a hub change made while they were loading', async () => {
  const pid = app.me!.personal_project_id;
  let release!: () => void;
  hold = new Promise((r) => (release = r));
  held = 0;
  const refresh = app.refreshSessions();
  let reload: Promise<void>;
  try {
    await until('lists in flight', () => held > 0);
    // As a takeover or a revoked worker: the hub changes, only the lists bring it.
    await app.api.patchProject(pid, { description: 'Changed on the hub' });
    reload = app.reloadSessions();
  } finally {
    hold = null;
    release();
  }
  await refresh;
  await reload!;
  expect(app.projects.get(pid)!.description).toBe('Changed on the hub');
});

it('does not fetch the lists again for what the hub pushes or a read while they load', async () => {
  const s = [...app.sessions.values()].find((x) => !x.system)!;
  let release!: () => void;
  hold = new Promise((r) => (release = r));
  held = 0;
  projectLists = 0;
  const refresh = app.refreshSessions();
  try {
    await until('lists in flight', () => held > 0);
    // An open chat of a working agent: a summary and a read on every event.
    const summary = { session_id: s.id, project_id: s.project_id, title: s.title, queue_len: 0, last_seq: s.last_seq + 1, last_read_seq: s.last_read_seq };
    app.mergeSummary([{ ...summary, state: 'running', unread: 1 }]);
    app.markRead(s.id, summary.last_seq);
  } finally {
    hold = null;
    release();
  }
  await refresh;
  expect(projectLists).toBe(1);
});

it('sets the look from "Settings" on the document root and on the hub', async () => {
  const five = ['feed-column', 'feed-wide', 'font-system', 'list-compact', 'rail-names'];
  const on = () => five.filter((c) => document.documentElement.classList.contains(c));
  expect(on()).toEqual([]);
  location.hash = '#/settings';
  const look = (label: string) => button(label, '[aria-label=Look]');
  (await until('look switch', () => look('Compact')))!.click();
  await until('compact', () => on().length === 5);
  expect(look('Compact')!.getAttribute('aria-pressed')).toBe('true');
  // On the hub (`PATCH /api/me`), as another device sees it after a reload.
  expect((await app.api.me()).look).toBe('compact');
  // Compact names the projects on the bar.
  await until('names on the bar', () => $('.rail-name'));
  look('Spacious')!.click();
  await until('spacious', () => on().length === 0);
  expect((await app.api.me()).look).toBe('spacious');
  expect($('.rail-name')).toBeNull();
  expect($$('.settings-page input[type=checkbox]')).toEqual([]);
});

it('sets the thinking look from "Settings" on the hub', async () => {
  location.hash = '#/settings';
  const pick = (label: string) => button(label, '[aria-label=Thinking]');
  (await until('thinking switch', () => pick('Folded')))!.click();
  await until('folded', () => app.thinkingName() === 'folded');
  expect(pick('Folded')!.getAttribute('aria-pressed')).toBe('true');
  // On the hub (`PATCH /api/me`), as another device sees it after a reload.
  expect((await app.api.me()).thinking).toBe('folded');
  pick('Separate')!.click();
  await until('separate', () => app.thinkingName() === 'separate');
  expect((await app.api.me()).thinking).toBe('separate');
});

it('picks the web search of selected text in "Settings → This device"', async () => {
  location.hash = '#/settings/device';
  const pick = (label: string) => button(label, '[aria-label="Web search"]');
  expect((await until('web search switch', () => pick('Google')))!.getAttribute('aria-pressed')).toBe('true');
  pick('DuckDuckGo')!.click();
  await until('duckduckgo', () => pick('DuckDuckGo')!.getAttribute('aria-pressed') === 'true');
  expect(app.webSearch.id).toBe('duckduckgo');
  pick('Google')!.click();
  await until('google', () => app.webSearch.id === 'google');
});

it('adds a model provider in "Settings → Models" and lists the workers that allow it', async () => {
  location.hash = '#/settings/models';
  (await until('add a provider', () => $<HTMLButtonElement>('.btn-add-provider')))!.click();
  const input = (name: string) => $<HTMLInputElement>(`input[name=${name}]`)!;
  await until('the form', () => $('.provider-form'));
  for (const [name, value] of [
    ['provider_label', 'Qwen 3.8 (local)'],
    ['provider_name', 'qwen-local'],
    ['provider_base_url', 'http://192.168.1.229:8082/'],
    ['provider_model', 'qwen3.8-27b'],
  ]) {
    input(name).value = value;
    input(name).dispatchEvent(new win.Event('input', { bubbles: true }) as unknown as Event);
  }
  await new Promise((r) => setTimeout(r, 10));
  $('.btn-save-provider')!.click();
  const row = await until('the provider', () => $('.provider-row'));
  expect(row.querySelector('.provider-label')!.textContent).toBe('Qwen 3.8 (local)');
  expect(row.querySelector('.provider-on')!.textContent).toMatch(/^on /);
  expect(app.providers.map((p) => p.name)).toEqual(['qwen-local']);
  openRow('.provider-row', 0);
  await until('opened', () => row.querySelector('.provider-meta'));
  expect(row.querySelector('.provider-meta')!.textContent).toContain('qwen3.8-27b · http://192.168.1.229:8082');
  expect(row.querySelector('.provider-workers')!.textContent).toMatch(/^on /);

  // Edited: the form starts from the whole provider, and only its fields go to the hub.
  row.querySelector<HTMLButtonElement>('.btn-edit-provider')!.click();
  await until('the edit form', () => $('.provider-form'));
  input('provider_base_url').value = 'http://192.168.1.229:8083';
  input('provider_base_url').dispatchEvent(new win.Event('input', { bubbles: true }) as unknown as Event);
  await new Promise((r) => setTimeout(r, 10));
  $<HTMLButtonElement>('.btn-save-provider')!.click();
  await until('the edited provider', () => app.providers[0]?.base_url === 'http://192.168.1.229:8083');
  // The form closes once the lists are loaded again after the save, a request later (#100).
  await until('the form closed', () => $('.provider-form') === null);
});

it('is a full-screen sheet on a phone, with the same sections', async () => {
  const pid = app.me!.personal_project_id;
  location.hash = '#/';
  render(<ProjectSettings app={app} projectId={pid} phone />, root);
  const change = await until('appearance card', () => $<HTMLButtonElement>('.is-phone button.ps-look'));
  expect(change.querySelector('.ps-change')!.textContent).toBe('Change');
  expect(change.querySelector('.ps-color')!.textContent).toBe('Plum');
  await until('workspace card', () => $('.is-phone .workspace-row'));
  change.click();
  const scrim = await until('sheet', () => $('.modal-scrim.modal-phone'));
  expect(scrim.querySelector('[role=dialog]')).not.toBeNull();
  expect($$('.modal-phone .ap-label').map((l) => l.textContent)).toEqual(['Icon', 'Project color']);
  button('Cancel', '[role=dialog]')!.click();
  await until('closed', () => !$('.modal-scrim'));
  render(<App app={app} />, root);
});
