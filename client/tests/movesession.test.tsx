// @vitest-environment happy-dom
// The "Move session" window (SPEC §6): the head with the whole route, the project, then its
// folders on a machine and the path-field picker for another folder, the folders other projects
// hold, the machines menu, the view of the move under way, the phone's two steps.

import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { render } from 'preact';
import { act } from 'preact/test-utils';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { Api, ApiError, type WorkerInfo } from '../src/api';
import { AppState } from '../src/app';
import type { DirEntry, MoveSize, SessionInfo, SessionMove, Workspace } from '../src/proto';
import type { HubSocket } from '../src/ws';
import { MoveSession } from '../src/ui/ProjectSettings';

const at = (m: number) => new Date(Date.UTC(2026, 11, 3, 12, 0, 0) - m * 60_000).toISOString();

const ws = (id: string, project: string, worker: string, path: string, state: 'ready' | 'creating' = 'ready'): Workspace => ({
  id,
  project_id: project,
  worker_id: worker,
  path,
  label: '',
  environment: 'default',
  kind: 'dir',
  ephemeral: false,
  marked_for_deletion: false,
  created_by_hqc: false,
  mirror_enabled: true,
  hqc_rules: 0,
  missing: false,
  state,
  created_at: at(90),
});

/** The session sits in the folder `/w/phys` of "physics" on the machine wk1. */
const SESSION: SessionInfo = {
  id: 's1',
  project_id: 'p1',
  workspace_id: 'own',
  worker_id: 'wk1',
  cwd: '.',
  title: 'Network sync',
  slug: 's1',
  state: 'idle',
  queue_len: 0,
  unread: 0,
  last_seq: 1,
  last_read_seq: 1,
  archived: false,
  created_at: at(0),
  updated_at: at(0),
  system: false,
};

const WORKSPACES = [
  ws('own', 'p1', 'wk1', '/w/phys'),
  // "kiln": one folder on wk1, one on wk2.
  ws('k1', 'p2', 'wk1', '/w/kiln'),
  ws('k2', 'p2', 'wk2', '/w/kiln-b'),
  // "glaze": two folders on wk1, one of them in a folder `/w/lab` the tree shows.
  ws('g1', 'p3', 'wk1', '/w/glaze-a'),
  ws('g2', 'p3', 'wk1', '/w/lab/glaze-c'),
  // "bare": a folder still being made does not count.
  ws('b1', 'p4', 'wk1', '/w/bare', 'creating'),
];

type Machine = Pick<WorkerInfo, 'id' | 'name' | 'status' | 'capabilities'>;
/** The worker's `hello.capabilities` when it takes part in a move to another machine. */
const TRANSFERS = { claude_code: { transfers: true } };
const MACHINES: Machine[] = [
  { id: 'wk1', name: 'Alpha', status: 'online', capabilities: TRANSFERS },
  { id: 'wk2', name: 'Beta', status: 'online', capabilities: TRANSFERS },
  { id: 'wk3', name: 'Gamma', status: 'offline', capabilities: TRANSFERS },
];

const SIZE: MoveSize = { transcript_bytes: 690e6, folder_bytes: 67e6 };
/** The move of the session to Beta, as the hub's session object says it. */
const MOVING: SessionMove = { to_worker_id: 'wk2', to_worker: 'Beta', path: '/w/kiln-b', step: 'copying', bytes_done: 345e6, bytes_total: 1380e6 };

/** The tree of the machine wk1: one allowed root, `/w`. */
const TREE: Record<string, string[]> = {
  '/w': ['phys', 'kiln', 'lab', 'free'],
  '/w/kiln': ['sub'],
  '/w/lab': ['glaze-c', 'deep'],
};
const EXISTING = new Set(['/w', ...Object.entries(TREE).flatMap(([d, l]) => l.map((n) => `${d}/${n}`))]);
/** The worker's `fs.list_dirs`: the roots, the subfolders of an existing folder, and an error
 *  for a folder that is not there. */
const dirs = (_worker: string, path?: string): DirEntry[] => {
  if (!path) return [{ name: 'w', path: '/w' }];
  if (!EXISTING.has(path)) throw new Error(`${path}: No such file or directory (os error 2)`);
  return (TREE[path] ?? []).map((n) => ({ name: n, path: `${path}/${n}` }));
};

let root: HTMLElement;
beforeEach(() => {
  root = document.createElement('div');
  document.body.appendChild(root);
});
afterEach(() => {
  render(null, root);
  root.remove();
  vi.unstubAllGlobals();
});

function makeApp(api: Record<string, unknown>) {
  const app = new AppState(api as unknown as Api, { onState: () => () => {} } as unknown as HubSocket);
  app.me = { id: 'u', email: 'who@example.com', personal_project_id: 'p0', theme: 'warm', look: 'spacious', thinking: 'separate', project_sort: 'name', new_session_project_id: null, quick_messages: [], reactions: [], agent_reactions: [], agent_reactions_enabled: true, task_tools: false, notify_requests: true, notify_questions: true, notify_finished: true, dictation_stop_phrase: '', models: [] };
  const project = (id: string, name: string) =>
    app.projects.set(id, { id, name, slug: name.toLowerCase(), description: '', is_personal: id === 'p0', color: 'moss', quick_messages: [], created_at: at(100) });
  project('p0', 'Personal');
  project('p1', 'physics');
  project('p2', 'kiln');
  project('p3', 'glaze');
  project('p4', 'bare');
  project('p5', 'Free');
  project('p6', 'Phys');
  return app;
}

/** Opens the window; the hub's worker list is `machines` (the session's own by default),
 *  `moveSession` answers with `answer` (the session by default), rejects with `refuse` or waits
 *  for `gate` (a promise the test settles), `moveSize` answers with `size`. */
async function open(opts: { machines?: Machine[]; project?: string; refuse?: Error; gate?: Promise<void>; answer?: SessionInfo; size?: () => Promise<MoveSize>; session?: SessionInfo; workspaces?: () => Promise<Workspace[]>; dirs?: (w: string, p?: string) => DirEntry[] | Promise<DirEntry[]>; offline?: boolean } = {}) {
  const api = {
    workspaces: vi.fn(opts.workspaces ?? (async () => WORKSPACES)),
    workerDirs: vi.fn(async (w: string, p?: string) => (opts.dirs ?? dirs)(w, p)),
    workers: vi.fn(async () => {
      if (opts.offline) throw new Error('hub unavailable');
      return opts.machines ?? MACHINES.slice(0, 1);
    }),
    moveSize: vi.fn(opts.size ?? (async () => SIZE)),
    clearMove: vi.fn(async () => {}),
    // `refreshSession` after the hub's record of a failed move is gone.
    session: vi.fn(async () => SESSION),
  };
  const app = makeApp(api);
  if (opts.offline) app.sessions.set('svc', { ...SESSION, id: 'svc', system: true, worker_id: 'wk1', state: 'worker_offline' });
  app.moveSession = vi.fn(async () => {
    await opts.gate;
    if (opts.refuse) throw opts.refuse;
    return opts.answer ?? SESSION;
  });
  const onDone = vi.fn();
  const show = (session: SessionInfo) =>
    act(async () => {
      render(<MoveSession app={app} session={session} project={opts.project} onDone={onDone} />, root);
      await flush();
    });
  await show(opts.session ?? SESSION);
  // The window gets the session anew, as its parent passes the app's.
  return { api, app, onDone, show };
}

const $ = <E extends Element = HTMLElement>(sel: string) => root.querySelector<E>(sel);
const $$ = (sel: string) => [...root.querySelectorAll<HTMLElement>(sel)];
/** The mocked hub answers in microtasks, Preact runs effects after the next frame: both, a few rounds. */
const flush = async () => {
  for (let i = 0; i < 3; i++) {
    for (let j = 0; j < 10; j++) await Promise.resolve();
    await new Promise((r) => setTimeout(r, 20));
  }
};
/** Waits for `fn`, the hub's answers and Preact's effects being slow to come: outside `act`,
 *  which holds the renders back. */
const until = async (fn: () => unknown) => {
  for (let i = 0; i < 50 && !fn(); i++) await new Promise((r) => setTimeout(r, 20));
  await flush();
};
/** The picker reads the roots, enters the only one and reads that. */
const treeLoaded = () => until(() => names().includes('phys'));
const click = (el: Element | null | undefined) =>
  act(async () => {
    (el as HTMLElement).click();
    await flush();
  });
const project = (name: string) => $$('.move-prow').find((b) => b.querySelector('.move-name')?.textContent === name);
const pick = (name: string) => click(project(name));
const folders = () => $$('[role=radio]');
const another = () => click($$('button').find((b) => b.textContent === 'Another folder…'));
const field = () => $<HTMLTextAreaElement>('textarea[name=folder-path]')!;
/** The rows of the picker's list (without "Up to …"), by their names. */
const rows = () => $$('.folder-picker-trow:not(.is-up)');
const names = () => rows().map((r) => r.querySelector('.folder-picker-pname')!.textContent);
const row = (name: string) => rows().find((r) => r.querySelector('.folder-picker-pname')!.textContent === name)!;
/** Waits for the list to show exactly these folders (a folder is read after the field changes). */
const listed = (want: string[]) => until(() => names().join('|') === want.join('|'));
const typePath = (value: string) =>
  act(async () => {
    const el = field();
    el.value = value;
    el.dispatchEvent(new Event('input', { bubbles: true }));
    await flush();
  });
/** A key pressed in the path field; the event says whether the picker took it. */
const press = async (k: string, init: KeyboardEventInit = {}) => {
  const ev = new KeyboardEvent('keydown', { key: k, bubbles: true, cancelable: true, ...init });
  await act(async () => {
    field().dispatchEvent(ev);
    await flush();
  });
  return ev;
};
/** A press and release on the scrim itself; `downOn` is where the press went down. */
const clickScrim = (downOn: Element | null = $('.modal-scrim')) =>
  act(async () => {
    downOn!.dispatchEvent(new Event('pointerdown', { bubbles: true }));
    $('.modal-scrim')!.click();
    await flush();
  });
/** The body of the move request, as it goes over the wire (a field left `undefined` is not sent). */
const sent = (app: AppState) => JSON.parse(JSON.stringify((app.moveSession as ReturnType<typeof vi.fn>).mock.calls[0][1]));
const moveButton = () => $<HTMLButtonElement>('.move-foot .btn-primary')!;
const key = (k: string) =>
  act(async () => {
    window.dispatchEvent(new KeyboardEvent('keydown', { key: k, bubbles: true }));
    await flush();
  });
/** The two lines of the head: where the session is now and where it goes. */
const route = () => $$('.move-route').map((l) => l.querySelector('.move-rv')!.textContent);
const summary = () => $('.move-summary')?.textContent ?? null;

describe('the Move session window', () => {
  it('is a dialog whose head says which session moves from where to where, with the search focused', async () => {
    await open({ machines: MACHINES.slice(0, 1) });
    const dialog = $('.move-dialog')!;
    expect([dialog.getAttribute('role'), dialog.getAttribute('aria-modal')]).toEqual(['dialog', 'true']);
    expect($('.move-title .title')!.textContent).toBe('Move «Network sync»');
    // The old sub line is gone; "to" has nothing to say yet, in muted italics.
    expect($('.move-title .sub')).toBeNull();
    expect(route()).toEqual(['physics › phys · Alpha', 'pick a project']);
    expect($$('.move-k').map((k) => k.textContent)).toEqual(['from', 'to']);
    expect($('.move-route .move-missing')!.textContent).toBe('pick a project');
    expect(document.activeElement).toBe($('input[name=q]'));
    // The projects, the session's own marked, "New project" last.
    expect($$('.move-prow').map((b) => b.textContent)).toEqual(['bare', 'Free', 'glaze', 'kiln', 'Personal', 'Phys', 'physicscurrent', '+New project']);
    expect(summary()).toBe('Pick a project');
    expect(moveButton().disabled).toBe(true);
    expect(moveButton().title).toBe('Pick a project');
    expect($('.move-placeholder')).not.toBeNull();
  });

  it('Esc and a press on the scrim close it', async () => {
    const a = await open();
    await key('Escape');
    expect(a.onDone).toHaveBeenCalledTimes(1);
    await clickScrim();
    expect(a.onDone).toHaveBeenCalledTimes(2);
    await click($('.move-dialog'));
    expect(a.onDone).toHaveBeenCalledTimes(2);
  });

  it('a project with one folder there has it picked: no summary, Move at the right, and the head names the target', async () => {
    const a = await open();
    await pick('kiln');
    expect($('.move-pane-head')!.textContent).toContain('kiln on');
    expect(folders().map((r) => [r.getAttribute('aria-checked'), r.textContent])).toEqual([['true', 'kiln/w/kiln']]);
    expect(route()).toEqual(['physics › phys · Alpha', 'kiln › kiln · Alpha']);
    // The foot holds the summary only while Move is impossible.
    expect(summary()).toBeNull();
    expect($$('.move-foot > *').map((b) => b.textContent)).toEqual(['Cancel', 'Move']);
    expect(moveButton().disabled).toBe(false);
    // The picker stays folded away behind "Another folder…".
    expect($('textarea[name=folder-path]')).toBeNull();
    await click(moveButton());
    expect(a.app.moveSession).toHaveBeenCalledWith('s1', { path: '/w/kiln', project: 'p2', create: undefined });
    expect(a.onDone).toHaveBeenCalled();
  });

  it('a project with two folders there has none picked: the foot says so; the one being made does not count', async () => {
    await open();
    await pick('glaze');
    expect(folders().map((r) => r.getAttribute('aria-checked'))).toEqual(['false', 'false']);
    expect(moveButton().disabled).toBe(true);
    expect(moveButton().title).toBe('Pick a folder');
    expect(summary()).toBe('Pick a folder');
    expect(route()[1]).toBe('pick a folder');
    await pick('bare');
    expect(folders()).toHaveLength(0);
    expect($('.move-hint')!.textContent).toBe('bare has no folder on Alpha yet. The folder you pick is added to it.');
    // No folder there: the picker is open at once, with the cursor in its field.
    await treeLoaded();
    expect(field()).not.toBeNull();
    expect(document.activeElement).toBe(field());
  });

  it('a project with no folder on the machine has the folder named after it picked, and Move makes it', async () => {
    const a = await open();
    await pick('Personal');
    expect($('.move-hint')!.textContent).toBe('Personal has no folder on Alpha yet. The folder you pick is added to it.');
    // `/w` is the machine's first allowed root; the folder is not in its listing yet.
    expect(folders().map((r) => [r.getAttribute('aria-checked'), r.textContent])).toEqual([['true', 'personalnew folder/w/personal']]);
    expect(route()[1]).toBe('Personal › personal new folder · Alpha');
    expect($('.move-route .move-tag')!.textContent).toContain('new folder');
    expect(summary()).toBeNull();
    expect(moveButton().textContent).toBe('Create folder and move');
    // The row says "new folder" itself; the note is for a path typed in the picker.
    expect($('.move-note.is-warn')).toBeNull();
    expect($('textarea[name=folder-path]')).toBeNull();
    await click(moveButton());
    expect(a.app.moveSession).toHaveBeenCalledWith('s1', { path: '/w/personal', project: 'p0', create: true });
  });

  it('"Another folder…" opens the picker at the machine\'s root with nothing selected; a row of the project sets the field to it', async () => {
    await open();
    await pick('Personal');
    await another();
    await treeLoaded();
    expect(field().value).toBe('/w/');
    expect(folders()[0].getAttribute('aria-checked')).toBe('false');
    expect(route()[1]).toBe('pick a folder');
    expect(summary()).toBe('Pick a folder');
    expect(moveButton().disabled).toBe(true);
    await click(folders()[0]);
    expect(field().value).toBe('/w/personal/');
    expect(folders()[0].getAttribute('aria-checked')).toBe('true');
    // The folder is not in the machine's listing: the picker finds it out.
    await until(() => moveButton().textContent === 'Create folder and move');
    expect(moveButton().textContent).toBe('Create folder and move');
  });

  it('the named folder that is on the machine already is an ordinary pick: no tag, nothing to create', async () => {
    const a = await open();
    await pick('Free');
    expect(folders().map((r) => [r.getAttribute('aria-checked'), r.textContent])).toEqual([['true', 'free/w/free']]);
    expect(moveButton().textContent).toBe('Move');
    expect($('.move-route .move-tag')).toBeNull();
    await click(moveButton());
    expect(a.app.moveSession).toHaveBeenCalledWith('s1', { path: '/w/free', project: 'p5', create: undefined });
  });

  it('no row for the named folder when a workspace is in its way: the picker opens', async () => {
    await open();
    // `/w/phys` is the session's own folder.
    await pick('Phys');
    expect(folders()).toHaveLength(0);
    await treeLoaded();
    expect(field()).not.toBeNull();
    expect(moveButton().disabled).toBe(true);
  });

  it("the session's own folder is shown disabled as current; the picker is open under the hint", async () => {
    await open({ project: 'p1' });
    const own = folders()[0] as HTMLButtonElement;
    expect([own.disabled, own.textContent]).toEqual([true, 'phys/w/physcurrent']);
    expect(moveButton().disabled).toBe(true);
    expect($('.move-hint')!.textContent).toBe('Another folder on Alpha: it is added to physics.');
    expect(field()).not.toBeNull();
  });

  it('a project dropped on opens with it chosen', async () => {
    await open({ project: 'p3' });
    expect($('.move-prow.is-on .move-name')!.textContent).toBe('glaze');
    expect(folders()).toHaveLength(2);
  });

  it('a folder row shows the whole path of its folder', async () => {
    await open({ project: 'p3' });
    expect(folders().map((r) => r.querySelector('.move-fpath')!.textContent)).toEqual(['/w/glaze-a', '/w/lab/glaze-c']);
  });

  describe('the folder picker', () => {
    it('opens the only root, lists it, and reads each folder once', async () => {
      const a = await open();
      await pick('New project');
      await treeLoaded();
      expect($('.move-hint')!.textContent).toBe('The new project is named after the folder.');
      expect(field().value).toBe('/w/');
      expect(names()).toEqual(['phys', 'kiln', 'lab', 'free']);
      expect(a.api.workerDirs.mock.calls.map((c) => c[1])).toEqual([undefined, '/w']);
      // The root itself is no selection.
      expect(route()[1]).toBe('pick a folder');
      expect(summary()).toBe('Pick a folder');
      // No "Up" at the root.
      expect($('.folder-picker-trow.is-up')).toBeNull();
    });

    it('a press on a row opens it: the field is `<path>/`, that folder is the selection and the list shows what is in it', async () => {
      const a = await open();
      await pick('New project');
      await treeLoaded();
      await click(row('lab').querySelector('button'));
      expect(field().value).toBe('/w/lab/');
      await listed(['glaze-c', 'deep']);
      // `lab` holds a folder of glaze: opened all the same, but not a place to move to.
      expect(route()[1]).toBe('pick another folder');
      expect(a.api.workerDirs).toHaveBeenLastCalledWith('wk1', '/w/lab');
      // A leaf says so; "Up to" goes back, from the cache.
      await click(row('deep').querySelector('button'));
      await until(() => $('.folder-picker-tree')!.textContent!.includes('deep has no folders inside'));
      expect($('.folder-picker-tree')!.textContent).toContain('deep has no folders inside');
      const calls = a.api.workerDirs.mock.calls.length;
      expect($('.folder-picker-trow.is-up')!.textContent).toBe('Up to lab');
      await click($('.folder-picker-trow.is-up button'));
      expect(field().value).toBe('/w/lab/');
      await listed(['glaze-c', 'deep']);
      await click($('.folder-picker-trow.is-up button'));
      expect(field().value).toBe('/w/');
      await listed(['phys', 'kiln', 'lab', 'free']);
      expect(a.api.workerDirs.mock.calls.length).toBe(calls);
    });

    it('the field is a textarea that never takes a newline', async () => {
      await open();
      await pick('New project');
      await treeLoaded();
      expect(field().tagName).toBe('TEXTAREA');
      expect(field().getAttribute('rows')).toBe('1');
      await typePath('/w/fr\nee');
      expect(field().value).toBe('/w/free');
      expect((await press('Enter')).defaultPrevented).toBe(true);
    });

    it('a typed name narrows the list to the names that hold it, those starting with it first, the match in bold; the folder is read once', async () => {
      const a = await open();
      await pick('New project');
      await treeLoaded();
      const reads = a.api.workerDirs.mock.calls.length;
      await typePath('/w/l');
      expect(names()).toEqual(['lab', 'kiln']);
      expect(row('lab').querySelector('mark')!.textContent).toBe('l');
      expect(row('kiln').querySelector('mark')!.textContent).toBe('l');
      await typePath('/w/LA');
      expect(names()).toEqual(['lab']);
      await typePath('/w/zzz');
      expect(rows()).toHaveLength(0);
      expect($('.folder-picker-tree')!.textContent).toContain('No folder in w has “zzz” in its name');
      // Typing after the folder does not read it again.
      expect(a.api.workerDirs.mock.calls.length).toBe(reads);
      // The selection is the field's path.
      expect(route()[1]).toContain('zzz');
    });

    it('keys: the first match is lit; ↑ and ↓ move round; Enter and Tab open; Esc takes the light off, then closes the window', async () => {
      const a = await open();
      await pick('New project');
      await treeLoaded();
      await typePath('/w/l');
      const lit = () => rows().filter((r) => r.classList.contains('is-lit')).map((r) => r.querySelector('.folder-picker-pname')!.textContent);
      expect(lit()).toEqual(['lab']);
      expect(field().getAttribute('aria-activedescendant')).toBe(row('lab').id);
      await press('ArrowDown');
      expect(lit()).toEqual(['kiln']);
      await press('ArrowDown');
      expect(lit()).toEqual(['lab']);
      await press('ArrowUp');
      expect(lit()).toEqual(['kiln']);
      // Enter opens the lit row.
      await press('Enter');
      expect(field().value).toBe('/w/kiln/');
      expect(names()).toEqual(['sub']);
      // Nothing lit and a lone match: Tab opens it.
      await typePath('/w/kiln/su');
      expect(lit()).toEqual(['sub']);
      await press('Escape');
      expect(lit()).toEqual([]);
      expect(a.onDone).not.toHaveBeenCalled();
      expect(field().hasAttribute('aria-activedescendant')).toBe(false);
      const tab = await press('Tab');
      expect(tab.defaultPrevented).toBe(true);
      expect(field().value).toBe('/w/kiln/sub/');
      // Esc with nothing lit closes the window.
      await press('Escape');
      expect(a.onDone).toHaveBeenCalledTimes(1);
    });

    it('Enter with nothing lit presses Move when it is enabled, and does nothing when it is not', async () => {
      const a = await open();
      await pick('New project');
      await treeLoaded();
      await press('Enter');
      expect(a.app.moveSession).not.toHaveBeenCalled();
      await typePath('/w/free/');
      expect(route()[1]).toBe('new project “free” › free · Alpha');
      await press('Enter');
      expect(a.app.moveSession).toHaveBeenCalledWith('s1', { path: '/w/free', project: undefined, create: undefined });
    });

    it('the field above every root lists the roots', async () => {
      await open();
      await pick('New project');
      await treeLoaded();
      await typePath('/');
      expect(names()).toEqual(['/w']);
      expect(route()[1]).toBe('pick a folder');
      await typePath('');
      expect(names()).toEqual(['/w']);
      await click(row('/w').querySelector('button'));
      expect(field().value).toBe('/w/');
      expect(names()).toEqual(['phys', 'kiln', 'lab', 'free']);
    });

    it('outside the roots the list says where folders can be, and the foot what to pick', async () => {
      await open();
      await pick('New project');
      await treeLoaded();
      await typePath('/etc/');
      expect($('.folder-picker-tree')!.textContent).toContain('Only folders inside /w');
      expect(summary()).toBe('Pick a folder inside /w');
      expect(route()[1]).toBe('pick a folder inside /w');
      expect(moveButton().disabled).toBe(true);
    });

    it('a folder that is not on the machine: the list says so, the head tags it, Move creates it at any depth', async () => {
      const a = await open();
      await pick('New project');
      await treeLoaded();
      await typePath('/w/new/');
      await until(() => $('.folder-picker-tree')!.textContent!.includes('is not on Alpha yet'));
      expect($('.folder-picker-tree')!.textContent).toContain('/w/new is not on Alpha yet');
      expect(route()[1]).toBe('new project “new” › new new folder · Alpha');
      expect($('.move-note.is-warn')!.textContent).toBe('/w/new is not on Alpha yet: Move creates it.');
      expect(moveButton().textContent).toBe('Create folder and move');
      await typePath('/w/new/deeper/still');
      await until(() => $('.move-note.is-warn')?.textContent?.includes('deeper'));
      expect($('.move-note.is-warn')!.textContent).toBe('/w/new/deeper/still is not on Alpha yet: Move creates it.');
      await click(moveButton());
      expect(a.app.moveSession).toHaveBeenCalledWith('s1', { path: '/w/new/deeper/still', project: undefined, create: true });
      // There is no checkbox to make the folder.
      expect($('input[type=checkbox]')).toBeNull();
    });

    it('a name typed after an existing folder that is not there yet is a new folder too', async () => {
      const a = await open();
      await pick('New project');
      await treeLoaded();
      await typePath('/w/fresh');
      await until(() => route()[1].includes('new folder'));
      expect(route()[1]).toContain('new folder');
      await click(moveButton());
      expect(a.app.moveSession).toHaveBeenCalledWith('s1', { path: '/w/fresh', project: undefined, create: true });
    });

    it('a folder another project holds is muted and tagged in the list, and still opens', async () => {
      await open({ project: 'p3' });
      await another();
      await treeLoaded();
      const tag = (n: string) => row(n).querySelector('.folder-picker-tag')?.textContent ?? null;
      const off = (n: string) => row(n).classList.contains('is-off');
      // The session's own, another project's, one that holds a folder of a project, a free one.
      expect(['phys', 'kiln', 'lab', 'free'].map((n) => [tag(n), off(n), (row(n).querySelector('button') as HTMLButtonElement).disabled])).toEqual([
        ['current', true, false],
        ['kiln', true, false],
        ['holds glaze’s folder', true, false],
        [null, false, false],
      ]);
      await click(row('kiln').querySelector('button'));
      expect(field().value).toBe('/w/kiln/');
      await listed(['sub']);
      // A row inside a project's folder.
      expect(['sub'].map((n) => [tag(n), off(n)])).toEqual([['inside kiln’s folder', true]]);
    });

    it('a folder of the chosen project in the list is tagged with it and is not muted', async () => {
      await open({ project: 'p2' });
      await another();
      await treeLoaded();
      expect([row('kiln').querySelector('.folder-picker-tag')!.textContent, row('kiln').classList.contains('is-off')]).toEqual(['kiln', false]);
    });

    it('a selection another project holds gets a neutral note, and Move stays disabled', async () => {
      const a = await open();
      await pick('New project');
      await treeLoaded();
      const note = () => $('.move-pane-head ~ .move-note, .move-right > .move-note');
      await typePath('/w/kiln/');
      expect(note()!.textContent).toBe('kiln is the folder of kiln');
      expect(note()!.classList.contains('is-error')).toBe(false);
      expect(summary()).toBe('Pick another folder');
      expect(moveButton().disabled).toBe(true);
      await typePath('/w/kiln/sub/');
      expect(note()!.textContent).toBe('sub is inside kiln’s folder');
      await typePath('/w/lab');
      expect(note()!.textContent).toBe('lab holds glaze’s folder: pick a folder in it');
      await typePath('/w/phys');
      expect(note()!.textContent).toBe('The session is in this folder now');
      await typePath('/w/free/');
      expect(note()).toBeNull();
      expect(summary()).toBeNull();
      expect(moveButton().disabled).toBe(false);
      expect(a.app.moveSession).not.toHaveBeenCalled();
    });

    it('a computer gets the cursor in the field after a click and a key hint; a phone neither', async () => {
      await open();
      await pick('New project');
      await treeLoaded();
      await click(row('lab').querySelector('button'));
      expect(document.activeElement).toBe(field());
      expect($('.folder-picker-pkeys')!.textContent).toBe('Type to filter · ↑↓ and Enter open · Tab completes · Backspace after “/” goes up');
    });

    it('is a combobox over a listbox', async () => {
      await open();
      await pick('New project');
      await treeLoaded();
      expect([field().getAttribute('role'), field().getAttribute('aria-controls')]).toEqual(['combobox', $('.folder-picker-tree')!.id]);
      expect($('.folder-picker-tree')!.getAttribute('role')).toBe('listbox');
      expect(rows().map((r) => r.getAttribute('role'))).toEqual(['option', 'option', 'option', 'option']);
      expect(rows().every((r) => r.querySelector('button')!.tabIndex === -1)).toBe(true);
    });
  });

  describe('the move under way', () => {
    it('shows "Moving…" with the head kept and no foot while the request runs; the window closes on success', async () => {
      let go!: () => void;
      const gate = new Promise<void>((r) => (go = r));
      const a = await open({ gate });
      await pick('kiln');
      await click(moveButton());
      expect($('.move-step.is-now')!.textContent).toBe('Moving…');
      expect($('.move-foot')).toBeNull();
      expect(route()).toEqual(['physics › phys · Alpha', 'kiln › kiln · Alpha']);
      expect($('.move-left')).toBeNull();
      go();
      await until(() => a.onDone.mock.calls.length);
      expect(a.onDone).toHaveBeenCalled();
    });

    it('a failed request is shown in place with Close and Back; Back returns to the choice, the selection kept', async () => {
      const a = await open({ refuse: new Error('the session is driven from VS Code') });
      await pick('kiln');
      await click(moveButton());
      const fail = $('.move-step.is-fail')!;
      expect(fail.textContent).toContain('the session is driven from VS Code');
      expect($('.move-steps')!.getAttribute('aria-live')).toBe('polite');
      expect($$('.move-foot button').map((b) => b.textContent)).toEqual(['Close', 'Back']);
      expect(route()[1]).toBe('kiln › kiln · Alpha');
      expect(a.onDone).not.toHaveBeenCalled();
      await click($$('.move-foot button')[1]);
      expect($('.move-step')).toBeNull();
      expect(folders()[0].getAttribute('aria-checked')).toBe('true');
      expect(moveButton().textContent).toBe('Move');
      await click(moveButton());
      await click($$('.move-foot button')[0]);
      expect(a.onDone).toHaveBeenCalledTimes(1);
    });

    it('a folder the hub says is missing goes back to the choice, which then offers to create it', async () => {
      const a = await open({ refuse: new ApiError(400, 'the folder does not exist', 'path_not_found') });
      await pick('kiln');
      await click(moveButton());
      expect($('.move-step')).toBeNull();
      expect($('.move-note.is-warn')!.textContent).toBe('/w/kiln is not on Alpha yet: Move creates it.');
      expect(moveButton().textContent).toBe('Create folder and move');
      await click(moveButton());
      expect(a.app.moveSession).toHaveBeenLastCalledWith('s1', { path: '/w/kiln', project: 'p2', create: true });
    });
  });

  describe('the move to another machine under way', () => {
    /** The session as the hub's object says it while the move goes on. */
    const going = (move: Partial<SessionMove> = {}): SessionInfo => ({ ...SESSION, move: { ...MOVING, ...move } });
    const stepsOf = () => $$('.move-step').map((s) => [s.className.replace('move-step is-', ''), s.querySelector('.move-sbody > span')?.textContent]);

    it('the hub\'s answer starts it: the window stays and follows the session\'s `move`', async () => {
      const a = await open({ machines: MACHINES, answer: going({ step: 'waiting', bytes_done: undefined, bytes_total: undefined }) });
      await pick('kiln');
      await click($('.move-mpill'));
      await click($$('.move-mrow')[1]);
      await click(moveButton());
      // Not closed; the answer's move is shown before the session object has it.
      expect(a.onDone).not.toHaveBeenCalled();
      expect(stepsOf()[0]).toEqual(['now', 'Stopping the agent']);
      expect($('.move-left')).toBeNull();
      expect(route()).toEqual(['physics › phys · Alpha', 'kiln-b · Beta']);
      // The session object brings the progress, then the next step.
      await a.show(going({ step: 'copying' }));
      expect(stepsOf().slice(0, 2)).toEqual([['done', 'Stopping the agent'], ['now', 'Copying the conversation, 690 MB']]);
      expect($('.move-bar')!.getAttribute('aria-valuenow')).toBe('25');
      await a.show(going({ step: 'starting' }));
      expect(stepsOf().slice(0, 3).map((x) => x[0])).toEqual(['done', 'done', 'now']);
      // Closing leaves the move to the hub.
      expect($$('.move-foot button').map((b) => b.textContent)).toEqual(['Close']);
      await click($('.move-foot button'));
      expect(a.onDone).toHaveBeenCalledTimes(1);
    });

    it('a window opened on a move another client started shows it at once', async () => {
      const a = await open({ session: going({ step: 'copying' }) });
      expect($('.move-left')).toBeNull();
      expect($('.move-step.is-now')!.textContent).toContain('Copying the conversation, 690 MB');
      expect(a.app.moveSession).not.toHaveBeenCalled();
    });

    it('ends with Moved when the field is gone and the session is on the new machine', async () => {
      const a = await open({ session: going({ step: 'starting' }) });
      await a.show({ ...SESSION, worker_id: 'wk2', workspace_id: 'k2', project_id: 'p2' });
      expect(stepsOf().map((x) => x[0])).toEqual(['done', 'done', 'done', 'done']);
      expect(stepsOf()[3][1]).toBe('Moved: the chat opens on Beta');
      // The head still says where it was; the foot has Close alone.
      expect(route()).toEqual(['physics › phys · Alpha', 'kiln-b · Beta']);
      expect($$('.move-foot button').map((b) => b.textContent)).toEqual(['Close']);
    });

    it('a field gone while the session stays on its machine shows the choice again', async () => {
      const a = await open({ session: going({ step: 'copying' }) });
      await a.show(SESSION);
      expect($('.move-step')).toBeNull();
      expect($('.move-left')).not.toBeNull();
    });

    it('a failure stays with its reason and the step marked; Back ends the hub\'s record and returns to the choice', async () => {
      const a = await open({ session: going({ step: 'failed', failed_at: 'copying', error: 'a copy of this conversation is already on Beta' }) });
      expect(stepsOf().map((x) => x[0])).toEqual(['done', 'fail', 'todo', 'todo']);
      expect($('.move-step.is-fail')!.textContent).toContain('a copy of this conversation is already on Beta');
      expect($$('.move-foot button').map((b) => b.textContent)).toEqual(['Close', 'Back']);
      expect(a.api.clearMove).not.toHaveBeenCalled();
      await click($('.btn-move-back'));
      expect(a.api.clearMove).toHaveBeenCalledWith('s1');
      // The session read again has no `move`: the choice is back, no "Moved".
      await a.show(SESSION);
      expect($('.move-step')).toBeNull();
      expect($('.move-left')).not.toBeNull();
    });

    it('a failure at the start leaves the session on the new machine: after Back the choice is shown, not "Moved"', async () => {
      const onNew = { ...SESSION, worker_id: 'wk2' };
      const a = await open({ session: { ...onNew, move: { ...MOVING, step: 'failed', failed_at: 'starting', error: 'the agent did not start' } } });
      await click($('.btn-move-back'));
      await a.show(onNew);
      expect($('.move-step')).toBeNull();
      expect($('.move-left')).not.toBeNull();
    });

    it('after a failure at the start the session is on the new machine: the old one is another machine to move to, and the head says where the session is', async () => {
      const a = await open({ machines: MACHINES });
      const onNew = { ...SESSION, worker_id: 'wk2', workspace_id: 'k2', project_id: 'p2' };
      await a.show({ ...onNew, move: { ...MOVING, step: 'failed', failed_at: 'starting', error: 'the agent did not start' } });
      // While the failure is shown the head still says where the session was.
      expect(route()[0]).toBe('physics › phys · Alpha');
      await click($('.btn-move-back'));
      await a.show(onNew);
      expect(route()[0]).toBe('kiln › kiln-b · Beta');
      // Alpha is the machine the choice stands on, and the session is not on it: a move across.
      await pick('kiln');
      await click(moveButton());
      expect(a.app.moveSession).toHaveBeenLastCalledWith('s1', { path: '/w/kiln', project: 'p2', create: undefined, worker_id: 'wk1' });
    });

    it('a Back the hub refused is told under the steps, the failure kept', async () => {
      const a = await open({ session: going({ step: 'failed', failed_at: 'waiting', error: 'the agent did not stop' }) });
      a.api.clearMove.mockRejectedValueOnce(new ApiError(404, 'no such move'));
      await click($('.btn-move-back'));
      expect($('.move-step.is-fail')).not.toBeNull();
      expect($('.move-moving + .move-note.is-error')!.textContent).toBe('no such move');
    });
  });

  describe('keys and the way out', () => {
    it('Esc is taken in the capture phase and prevented, so the request card of the chat behind and the column stay out of it', async () => {
      const a = await open();
      const heard = vi.fn((e: Event) => e.defaultPrevented);
      document.addEventListener('keydown', heard);
      try {
        await act(async () => void document.body.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true })));
        expect(a.onDone).toHaveBeenCalledTimes(1);
        expect(heard.mock.results.map((r) => r.value)).toEqual([true]);
      } finally {
        document.removeEventListener('keydown', heard);
      }
      expect($('.move-dialog')!.getAttribute('aria-modal')).toBe('true');
    });

    it('while the request runs there is no cross and Esc and the scrim do nothing, so its error cannot be lost', async () => {
      let go!: () => void;
      const gate = new Promise<void>((r) => (go = r));
      const a = await open({ gate, refuse: new Error('no luck') });
      await pick('kiln');
      await click(moveButton());
      expect($('button[aria-label=Close]')).toBeNull();
      await key('Escape');
      await clickScrim();
      expect(a.onDone).not.toHaveBeenCalled();
      go();
      await until(() => $('.move-step.is-fail'));
      expect($('.move-step.is-fail')!.textContent).toContain('no luck');
      // The failure view can be closed.
      expect($('button[aria-label=Close]')).not.toBeNull();
      await key('Escape');
      expect(a.onDone).toHaveBeenCalledTimes(1);
    });

    it('a selection that began in the window and ends over the scrim does not close it', async () => {
      const a = await open();
      await clickScrim($('.move-dialog'));
      expect(a.onDone).not.toHaveBeenCalled();
      await clickScrim();
      expect(a.onDone).toHaveBeenCalledTimes(1);
    });

    it('the window is as tall as its steps while the request runs and on its failure, not on a phone', async () => {
      let go!: () => void;
      const gate = new Promise<void>((r) => (go = r));
      await open({ gate, refuse: new Error('no luck') });
      expect($('.move-dialog')!.classList.contains('is-moving')).toBe(false);
      await pick('kiln');
      await click(moveButton());
      expect($('.move-dialog')!.classList.contains('is-moving')).toBe(true);
      go();
      await until(() => $('.move-step.is-fail'));
      expect($('.move-dialog')!.classList.contains('is-moving')).toBe(true);
      await click($$('.move-foot button')[1]);
      expect($('.move-dialog')!.classList.contains('is-moving')).toBe(false);
      const css = readFileSync(join(import.meta.dirname, '../src/styles.css'), 'utf8');
      expect(css).toMatch(/\.move-dialog\.is-moving\s*\{\s*height:\s*auto;/);
    });
  });

  describe('when the folders of the projects do not load', () => {
    it('the pane says so with Retry, nothing can be moved, and Retry brings the project of a drop back', async () => {
      let fail = true;
      const a = await open({ project: 'p3', workspaces: async () => (fail ? Promise.reject(new Error('hub is down')) : WORKSPACES) });
      expect($('.move-right .move-note.is-error')!.textContent).toContain('Could not load the folders: hub is down');
      expect($$('.move-prow').every((b) => (b as HTMLButtonElement).disabled)).toBe(true);
      expect(moveButton().disabled).toBe(true);
      expect(summary()).toBe('The folders did not load');
      // Not "the session was not moved".
      expect($('.move-step')).toBeNull();
      expect($$('.move-foot button').map((b) => b.textContent)).toEqual(['Cancel', 'Move']);
      fail = false;
      await click($('.btn-retry-folders'));
      expect($('.move-note.is-error')).toBeNull();
      expect($('.move-prow.is-on .move-name')!.textContent).toBe('glaze');
      expect(folders()).toHaveLength(2);
      expect(a.api.workspaces).toHaveBeenCalledTimes(2);
    });

    it('on a phone the error is on the first screen', async () => {
      vi.stubGlobal('matchMedia', (media: string) => ({ matches: true, media, addEventListener: () => {}, removeEventListener: () => {} }));
      await open({ workspaces: async () => Promise.reject(new Error('hub is down')) });
      expect($('.move-left .move-note.is-error')!.textContent).toContain('hub is down');
    });
  });

  describe('smaller things', () => {
    it('roots that could not be read say why and rule nothing out', async () => {
      await open({
        dirs: (_w, p) => {
          if (!p) throw new Error('worker is offline');
          return dirs(_w, p);
        },
      });
      await pick('New project');
      await until(() => $('.folder-picker-tree')?.textContent?.includes('Could not read the folders of Alpha: worker is offline'));
      await typePath('/anywhere/x');
      expect(summary()).toBeNull();
      expect(route()[1]).not.toContain('inside');
    });

    it('the root "/" holds every folder: a folder in it is picked and the list goes up to "/"', async () => {
      const a = await open({ dirs: (w, p) => (!p ? [{ name: '/', path: '/' }] : p === '/' ? [{ name: 'w', path: '/w' }] : dirs(w, p)) });
      await pick('New project');
      await until(() => names().includes('w'));
      // The picker opened the only root, "/" itself, and offers nothing above it.
      expect(field().value).toBe('/');
      expect($('.folder-picker-trow.is-up')).toBeNull();
      await typePath('/w/lab/deep');
      await listed(['deep']);
      expect($('.folder-picker-trow.is-up')!.textContent).toContain('Up to');
      expect(summary()).toBeNull();
      await click(moveButton());
      expect(a.app.moveSession).toHaveBeenCalledWith('s1', { path: '/w/lab/deep', project: undefined, create: undefined });
    });

    it('a hidden name or a listing cut at the worker\'s cap is not called new: the hub says if it is missing', async () => {
      const many = Array.from({ length: 500 }, (_, i) => ({ name: `d${i}`, path: `/w/big/d${i}` }));
      const a = await open({
        dirs: (w, p) => (p === '/w/big' ? many : p === '/w' ? [...dirs(w, p), { name: 'big', path: '/w/big' }] : dirs(w, p)),
      });
      await pick('New project');
      await treeLoaded();
      // The worker never lists a hidden folder.
      await typePath('/w/.config');
      expect(route()[1]).not.toContain('new folder');
      expect(moveButton().textContent).toBe('Move');
      // A listing of 500 may be cut: a name past it may be there.
      await typePath('/w/big/zzz');
      await until(() => names().length === 0);
      expect(moveButton().textContent).toBe('Move');
      expect($('.move-note.is-warn')).toBeNull();
      await click(moveButton());
      expect(a.app.moveSession).toHaveBeenLastCalledWith('s1', { path: '/w/big/zzz', project: undefined, create: undefined });
    });

    it('a phone does not put the cursor in the project search', async () => {
      vi.stubGlobal('matchMedia', (media: string) => ({ matches: true, media, addEventListener: () => {}, removeEventListener: () => {} }));
      await open();
      expect(document.activeElement).not.toBe($('input[name=q]'));
    });

    it('the "new folder" tag stands apart from the name by a space of the text, not inside the tag', async () => {
      await open();
      await pick('Personal');
      const tag = $('.move-route .move-tag')!;
      expect(tag.textContent).toBe('new folder');
      expect(tag.previousSibling!.textContent!.endsWith(' ')).toBe(true);
    });

    it('a project\'s tag does not break inside the row', () => {
      const css = readFileSync(join(import.meta.dirname, '../src/styles.css'), 'utf8');
      expect(css).toMatch(/\.move-prow \.move-tag\s*\{\s*flex:\s*none;/);
    });

    it('a folder whose directory is gone is picked as one the move makes', async () => {
      const gone = { ...ws('x1', 'p5', 'wk1', '/w/gone'), missing: true };
      const a = await open({ workspaces: async () => [...WORKSPACES, gone] });
      await pick('Free');
      expect(folders().map((r) => r.getAttribute('aria-checked'))).toEqual(['true']);
      expect(moveButton().textContent).toBe('Create folder and move');
      await click(moveButton());
      expect(a.app.moveSession).toHaveBeenCalledWith('s1', { path: '/w/gone', project: 'p5', create: true });
    });

    it('the session\'s machine shows offline when its service session says it is', async () => {
      await open({ offline: true });
      await pick('kiln');
      expect($('.move-mpill .move-mdot')!.classList.contains('is-off')).toBe(true);
    });

    it('a listing of an older folder that answers after the newer one is dropped', async () => {
      let release!: () => void;
      const hold = new Promise<void>((r) => (release = r));
      await open({
        dirs: async (w, p) => {
          if (p === '/w/lab') await hold;
          return dirs(w, p);
        },
      });
      await pick('New project');
      await treeLoaded();
      await typePath('/w/lab/');
      await typePath('/w/kiln/');
      await listed(['sub']);
      release();
      await flush();
      expect(names()).toEqual(['sub']);
      expect(field().value).toBe('/w/kiln/');
    });
  });

  describe('machines', () => {
    it('with one machine the pill is a plain label; with several it opens a menu', async () => {
      await open();
      await pick('kiln');
      expect($('.move-mpill')!.tagName).toBe('SPAN');
      render(null, root);
      await open({ machines: MACHINES });
      await pick('kiln');
      expect($('.move-mpill')!.tagName).toBe('BUTTON');
      expect($('.move-mmenu')).toBeNull();
    });

    it('the menu hangs under the pane\'s head row and names the folders of the project on each machine', async () => {
      const a = await open({ machines: MACHINES });
      await pick('kiln');
      const pill = $('.move-mpill')!;
      await click(pill);
      expect(pill.getAttribute('aria-expanded')).toBe('true');
      // Anchored to the pane's head row, not to the pill.
      expect($('.move-pane-headrow > .move-mmenu')).not.toBeNull();
      expect($('.move-machine .move-mmenu')).toBeNull();
      const rowsOf = $$('.move-mrow');
      expect(rowsOf.map((r) => r.textContent)).toEqual(['Alphanow here1 folder', 'Beta1 folder', 'Gammaoffline']);
      expect(rowsOf[0].querySelector('.move-mname .move-tag')!.textContent).toBe('now here');
      expect(rowsOf.map((r) => (r as HTMLButtonElement).disabled)).toEqual([false, false, true]);
      await click(rowsOf[1]);
      expect($('.move-mmenu')).toBeNull();
      // The folder list, the preselected folder and the head follow the machine.
      expect(folders().map((r) => r.textContent)).toEqual(['kiln-b/w/kiln-b']);
      expect(folders()[0].getAttribute('aria-checked')).toBe('true');
      expect($('.move-pane-head')!.textContent).toContain('Beta');
      // Move on another machine asks the hub for it there, naming the machine; no folder is made.
      expect(route()).toEqual(['physics › phys · Alpha', 'kiln › kiln-b · Beta']);
      expect(moveButton().disabled).toBe(false);
      await click(moveButton());
      expect(a.app.moveSession).toHaveBeenCalledTimes(1);
      expect(sent(a.app)).toEqual({ path: '/w/kiln-b', project: 'p2', worker_id: 'wk2' });
    });

    it('a move inside the session\'s own machine names no machine', async () => {
      const a = await open({ machines: MACHINES });
      await pick('kiln');
      await click(moveButton());
      expect(sent(a.app)).toEqual({ path: '/w/kiln', project: 'p2' });
    });

    it('a machine that is online but does not carry out moves is grey, with the reason', async () => {
      await open({ machines: [MACHINES[0], MACHINES[1], { id: 'wk4', name: 'Delta', status: 'online', capabilities: { claude_code: { version: '2.1.329' } } }] });
      await pick('kiln');
      await click($('.move-mpill'));
      const rowsOf = $$('.move-mrow');
      expect(rowsOf.map((r) => r.querySelector('.move-msub')?.textContent)).toEqual(['1 folder', '1 folder', 'update the worker']);
      expect(rowsOf.map((r) => (r as HTMLButtonElement).disabled)).toEqual([false, false, true]);
      expect(rowsOf[2].querySelector('.move-mdot')!.classList.contains('is-off')).toBe(true);
    });

    it('a folder the other machine lacks is not made by the move', async () => {
      // "glaze" has no folder on Beta: the named one is offered as new, and Move stays shut.
      const a = await open({ machines: MACHINES, project: 'p3' });
      await click($('.move-mpill'));
      await click($$('.move-mrow')[1]);
      expect(folders().map((r) => r.textContent)).toEqual(['glazenew folder/w/glaze']);
      expect(moveButton().disabled).toBe(true);
      expect(moveButton().textContent).toBe('Move');
      expect(summary()).toBe('The folder is not on Beta: pick one that is');
      await click(moveButton());
      expect(a.app.moveSession).not.toHaveBeenCalled();
    });

    it('Esc closes the menu first and the window second', async () => {
      const a = await open({ machines: MACHINES });
      await pick('kiln');
      await click($('.move-mpill'));
      await key('Escape');
      expect($('.move-mmenu')).toBeNull();
      expect(a.onDone).not.toHaveBeenCalled();
      await key('Escape');
      expect(a.onDone).toHaveBeenCalledTimes(1);
    });

    it('another machine shows what the move carries, counting until the hub says', async () => {
      let go!: () => void;
      const gate = new Promise<void>((r) => (go = r));
      const a = await open({ machines: MACHINES, size: async () => (await gate, SIZE) });
      await pick('kiln');
      expect($('.move-size')).toBeNull();
      expect(a.api.moveSize).not.toHaveBeenCalled();
      await click($('.move-mpill'));
      await click($$('.move-mrow')[1]);
      expect(a.api.moveSize).toHaveBeenCalledWith('s1');
      expect($('.move-size')!.textContent).toContain('Moves to Beta: the conversation, counting…');
      expect($('.move-size')!.textContent).toContain('deleted on Alpha: subagent histories and saved outputs, counting…');
      expect($('.move-size')!.textContent).toContain('Files of the folder on Alpha are not copied. The agent is told it was moved.');
      go();
      await flush();
      expect($('.move-size')!.textContent).toContain('Moves to Beta: the conversation, 690 MB.');
      expect($('.move-size')!.textContent).toContain('deleted on Alpha: subagent histories and saved outputs, 67 MB.');
    });

    it('a size the hub cannot give is told in place of the note', async () => {
      const a = await open({ machines: MACHINES, size: async () => { throw new ApiError(504, 'the machine did not answer in time', 'worker_timeout'); } });
      await pick('kiln');
      await click($('.move-mpill'));
      await click($$('.move-mrow')[1]);
      await flush();
      expect($('.move-size')).toBeNull();
      expect($('.move-note.is-error')!.textContent).toBe('Could not count what moves: the machine did not answer in time');
      // Back on the session's own machine, nothing is counted.
      a.api.moveSize.mockClear();
      await click($('.move-mpill'));
      await click($$('.move-mrow')[0]);
      expect($('.move-note.is-error')).toBeNull();
      expect(a.api.moveSize).not.toHaveBeenCalled();
    });

    it('a machine without a folder of the project offers the named one and the picker names the machine', async () => {
      const a = await open({ machines: MACHINES, project: 'p3' });
      await click($('.move-mpill'));
      expect($$('.move-mrow').map((r) => r.querySelector('.move-msub')?.textContent ?? null)).toEqual(['2 folders', 'no folder', 'offline']);
      await click($$('.move-mrow')[1]);
      expect($('.move-hint')!.textContent).toBe('glaze has no folder on Beta yet. The folder you pick is added to it.');
      expect(folders().map((r) => r.textContent)).toEqual(['glazenew folder/w/glaze']);
      await another();
      await treeLoaded();
      expect(field().placeholder).toContain('Beta');
      expect(a.api.workerDirs).toHaveBeenLastCalledWith('wk2', '/w');
      // A press elsewhere closes an open menu.
      await click($('.move-mpill'));
      expect($('.move-mmenu')).not.toBeNull();
      await act(async () => {
        document.body.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true }));
      });
      expect($('.move-mmenu')).toBeNull();
    });
  });

  describe('on a phone', () => {
    beforeEach(() => {
      vi.stubGlobal('matchMedia', (media: string) => ({ matches: true, media, addEventListener: () => {}, removeEventListener: () => {} }));
    });

    it('is a sheet of two steps: the projects, then the folder with a back button', async () => {
      await open();
      expect($('.modal-scrim')!.classList.contains('modal-phone')).toBe(true);
      // Step one: the projects with chevrons, Cancel alone in the foot.
      expect($('.move-right')).toBeNull();
      expect($$('.move-prow .icon')).toHaveLength(8);
      expect(summary()).toBe('Pick a project');
      expect($$('.move-foot button').map((b) => b.textContent)).toEqual(['Cancel']);
      expect($('.move-back')).toBeNull();
      await pick('kiln');
      // Step two.
      expect($('.move-left')).toBeNull();
      expect(route()).toEqual(['physics › phys · Alpha', 'kiln › kiln · Alpha']);
      expect(folders()).toHaveLength(1);
      expect($$('.move-foot button').map((b) => b.textContent)).toEqual(['Cancel', 'Move']);
      await click($('.move-back'));
      expect($('.move-right')).toBeNull();
      expect($$('.move-prow')).toHaveLength(8);
      expect($('.move-back')).toBeNull();
    });

    it('a project dropped on goes straight to its folder', async () => {
      await open({ project: 'p3' });
      expect($('.move-back')).not.toBeNull();
      expect(folders()).toHaveLength(2);
    });

    it('does not put the cursor in the path field after a tap, and has no key hint', async () => {
      await open();
      await pick('New project');
      await treeLoaded();
      expect(document.activeElement).not.toBe(field());
      await click(row('lab').querySelector('button'));
      expect(field().value).toBe('/w/lab/');
      expect(document.activeElement).not.toBe(field());
      expect($('.folder-picker-pkeys')).toBeNull();
    });
  });
});
