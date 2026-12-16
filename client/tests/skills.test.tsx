// @vitest-environment happy-dom
// T69 (iteration 8, SPEC 0.245): Settings → Skills (the rows, the upload of a folder or a
// `.zip`, the projects and Delete in an opened row) and the skills a project's settings list. The chat's `/` menu
// matching `hqc:<name>` by `<name>`: chat.test.tsx. The same list holds the owner's agents
// (`kind: 'agent'`): Settings → Agents and the agents of a project's settings.

import { afterEach, expect, it, vi } from 'vitest';
import { render } from 'preact';
import { act } from 'preact/test-utils';
import { Api, ApiError, type SkillUpload } from '../src/api';
import type { AppState } from '../src/app';
import { parseSkill, type Project, type Skill } from '../src/proto';
import { ProjectAgents, ProjectSkills, folderUpload } from '../src/ui/Skills';
import { Settings } from '../src/ui/Settings';
import { defaultKey, type KeyAction } from '../src/keys';
import { WEB_SEARCHES } from '../src/websearch';
import { reloadIs } from './reload-probe';

let root: HTMLElement;
afterEach(() => {
  if (root) render(null, root);
  document.body.innerHTML = '';
  vi.unstubAllGlobals();
});

const P1 = { id: 'p1', name: 'kiln', is_personal: false } as Project;
const P2 = { id: 'p2', name: 'hqc', is_personal: false } as Project;

const BENCH: Skill = {
  id: 'k1',
  kind: 'skill',
  name: 'bench',
  description: 'Runs the benchmarks.',
  allowed_tools: ['Bash(cargo bench:*)', 'Read'],
  sha256: 'a'.repeat(64),
  size: 5300,
  files: 2,
  all_projects: true,
  project_ids: [],
  updated_at: '2026-11-25T10:00:00Z',
};
const NOTES: Skill = {
  ...BENCH,
  id: 'k2',
  name: 'release-notes',
  description: undefined,
  allowed_tools: [],
  size: 900,
  files: 1,
  all_projects: false,
  project_ids: ['p1'],
};

const ARCHITECT: Skill = {
  ...BENCH,
  id: 'a1',
  kind: 'agent',
  name: 'architect',
  description: 'Plans a change.',
  allowed_tools: [],
  size: 2400,
  files: 1,
  all_projects: false,
  project_ids: ['p2'],
};
const REVIEWER: Skill = { ...ARCHITECT, id: 'a2', name: 'reviewer', description: undefined, all_projects: true, project_ids: [] };

/** An app Settings can show; it loads the workers and the MCP servers too. */
function stubApp(api: Partial<Api>) {
  return {
    api: { workers: vi.fn(async () => []), mcpServers: vi.fn(async () => ({ servers: [], local: [] })), ...api },
    sortedProjects: () => [P1, P2],
    project: (id: string) => [P1, P2].find((p) => p.id === id),
    me: { email: 'me@example.com' },
    theme: () => 'warm',
    lookName: () => 'spacious',
    thinkingName: () => 'separate',
    newSessionProject: () => undefined,
    webSearch: WEB_SEARCHES[0],
    providers: [],
    deviceUser: () => undefined,
    forgetDevice: async () => {},
    keyFor: (a: KeyAction) => defaultKey(a),
    setKey: () => {},
  } as unknown as AppState;
}

const agentsOf = (app: AppState) => <Settings app={app} section="agents" />;

async function mount(app: AppState, node = <Settings app={app} section="skills" />) {
  root = document.createElement('div');
  document.body.appendChild(root);
  await act(async () => render(node, root));
  await act(() => new Promise((r) => setTimeout(r, 0)));
}

const $ = <T extends Element = HTMLElement>(sel: string) => root.querySelector<T>(sel);
const $$ = <T extends Element = HTMLElement>(sel: string) => [...root.querySelectorAll<T>(sel)];
const rows = () => $$('.skill-row');
const names = () => rows().map((r) => r.querySelector('.skill-name')!.textContent);
const agentRows = () => $$('.agent-row');
const agentNames = () => agentRows().map((r) => r.querySelector('.agent-name')!.textContent);

async function click(el: Element | null) {
  await act(async () => (el as HTMLElement).click());
  await act(() => new Promise((r) => setTimeout(r, 0)));
}
/** Opens a row: its projects, Delete and what it is in full are there. */
const openRow = (row: Element) => click(row.querySelector('.lrow-chevron'));

/** A file picked in a folder: `rel` is its `webkitRelativePath`. */
function fileAt(rel: string, text = 'x'): File {
  const f = new File([text], rel.split('/').pop()!);
  Object.defineProperty(f, 'webkitRelativePath', { value: rel });
  return f;
}

/** Picks `files` in the file input `name`, as the browser's dialog does. */
async function pick(name: string, files: File[]) {
  const input = $<HTMLInputElement>(`input[name="${name}"]`)!;
  Object.defineProperty(input, 'files', { value: files, configurable: true });
  await act(async () => void input.dispatchEvent(new Event('change', { bubbles: true })));
  await act(() => new Promise((r) => setTimeout(r, 0)));
}

it('lists the skills by name and description; opened, with their size, files, allowed tools and projects', async () => {
  await mount(stubApp({ skills: vi.fn(async () => [BENCH, NOTES]) }));
  expect($('.settings-page h1')!.textContent).toBe('Skills');
  expect($('.list-count')!.textContent).toBe('2');
  // How a machine takes the hub's skills is not this page's to tell.
  expect(root.textContent).not.toContain('hub_skills');
  expect(names()).toEqual(['bench', 'release-notes']);
  const [b, n] = rows();
  expect(b.querySelector('.skill-desc')!.textContent).toBe('Runs the benchmarks.');
  expect(b.querySelector('.lrow-body')).toBeNull();
  await openRow(b);
  await openRow(n);
  expect(b.querySelector('.skill-description')!.textContent).toBe('Runs the benchmarks.');
  expect(b.querySelector('.skill-projects')!.textContent).toBe('5.2 KB · 2 files · All projects');
  expect(b.querySelector('.skill-allowed')!.textContent).toBe('Runs without asking: Bash(cargo bench:*), Read');
  expect(n.querySelector('.skill-desc')).toBeNull();
  expect(n.querySelector('.skill-description')).toBeNull();
  expect(n.querySelector('.skill-allowed')).toBeNull();
  expect(n.querySelector('.skill-projects')!.textContent).toBe('900 B · 1 file · kiln');
  // The two ways to upload.
  expect($<HTMLInputElement>('input[name="skill_folder"]')!.hasAttribute('webkitdirectory')).toBe(true);
  expect($<HTMLInputElement>('input[name="skill_zip"]')!.accept).toBe('.zip,application/zip');
});

it('is a section of Settings, after MCP servers', async () => {
  const app = stubApp({ skills: vi.fn(async () => [BENCH, ARCHITECT]) });
  await mount(app, <Settings app={app} />);
  const heads = $$('.settings-list-row .settings-name').map((h) => h.textContent);
  expect(heads.indexOf('Skills')).toBe(heads.indexOf('MCP servers') + 1);
  expect(heads.indexOf('Agents')).toBe(heads.indexOf('Skills') + 1);
  // Each section counts and shows its own kind of the one list, read once.
  const summary = (name: string) => $$('.settings-list-row').find((r) => r.querySelector('.settings-name')!.textContent === name)!.querySelector('.settings-summary')!.textContent;
  expect([summary('Skills'), summary('Agents')]).toEqual(['1', '1']);
  render(null, root);
  await mount(app);
  expect(names()).toEqual(['bench']);
  expect(agentRows()).toHaveLength(0);
  render(null, root);
  await mount(app, agentsOf(app));
  expect(agentNames()).toEqual(['architect']);
  expect(rows()).toHaveLength(0);
});

it('a folder goes as its files, paths without the folder, the junk left out', async () => {
  const uploadSkill = vi.fn(async (_: SkillUpload) => ({ skill: { ...BENCH, id: 'k3', name: 'deploy' }, replaced: false }));
  await mount(stubApp({ skills: vi.fn(async () => [BENCH]), uploadSkill }));
  await pick('skill_folder', [
    fileAt('deploy/SKILL.md'),
    fileAt('deploy/.DS_Store'),
    fileAt('deploy/scripts/run.sh'),
    fileAt('deploy/scripts/.DS_Store'),
    fileAt('deploy/.git/HEAD'),
    fileAt('deploy/__MACOSX/._SKILL.md'),
  ]);
  expect(uploadSkill).toHaveBeenCalledTimes(1);
  const u = uploadSkill.mock.calls[0][0] as Extract<SkillUpload, { files: unknown }>;
  expect(u.name).toBe('deploy');
  expect(u.files.map((f) => f.path)).toEqual(['SKILL.md', 'scripts/run.sh']);
  expect($('.skill-status')!.textContent).toBe('Added deploy');
  expect(names()).toEqual(['bench', 'deploy']);
});

it('a .zip goes as one part, named after the file; a skill of that name is replaced', async () => {
  const uploadSkill = vi.fn(async (_: SkillUpload) => ({ skill: { ...BENCH, size: 7000 }, replaced: true }));
  await mount(stubApp({ skills: vi.fn(async () => [BENCH, NOTES]), uploadSkill }));
  const zip = new File(['PK'], 'bench.ZIP', { type: 'application/zip' });
  await pick('skill_zip', [zip]);
  const u = uploadSkill.mock.calls[0][0] as Extract<SkillUpload, { zip: unknown }>;
  expect(u.zip).toBe(zip);
  expect(u.name).toBe('bench');
  expect($('.skill-status')!.textContent).toBe('Replaced bench');
  expect(names()).toEqual(['bench', 'release-notes']);
  await openRow(rows()[0]);
  expect(rows()[0].querySelector('.skill-projects')!.textContent).toBe('6.8 KB · 2 files · All projects');
});

it('holds the reload while a skill is being uploaded, also after the section is left, and lets it go when the hub answered', async () => {
  let answer!: () => void;
  const uploadSkill = vi.fn(() => new Promise<{ skill: Skill; replaced: boolean }>((r) => (answer = () => r({ skill: BENCH, replaced: false }))));
  await mount(stubApp({ skills: vi.fn(async () => []), uploadSkill }));
  await reloadIs(true);
  await pick('skill_folder', [fileAt('bench/SKILL.md')]);
  expect($('.skill-status')!.textContent).toBe('Uploading…');
  await reloadIs(false);
  // Settings left: the request goes on without the section.
  await act(async () => render(null, root));
  expect($('.skill-status')).toBeNull();
  await reloadIs(false);
  await act(async () => answer());
  await act(() => new Promise((r) => setTimeout(r, 0)));
  await reloadIs(true);
});

it('lets the reload go when the upload is refused', async () => {
  const uploadSkill = vi.fn(async () => {
    throw new ApiError(422, 'SKILL.md has hooks', 'skill_hooks');
  });
  await mount(stubApp({ skills: vi.fn(async () => []), uploadSkill }));
  await pick('skill_folder', [fileAt('bench/SKILL.md')]);
  await act(() => new Promise((r) => setTimeout(r, 0)));
  expect($('.skill-error')?.textContent ?? $('.skill-status')?.textContent).toBeTruthy();
  await reloadIs(true);
});

it("shows the hub's reason when an upload is refused", async () => {
  const uploadSkill = vi.fn(async () => {
    throw new ApiError(422, 'SKILL.md has hooks, which would run outside the deny', 'skill_hooks');
  });
  await mount(stubApp({ skills: vi.fn(async () => []), uploadSkill }));
  await pick('skill_folder', [fileAt('x/SKILL.md')]);
  expect($('.skill-error')!.textContent).toBe('SKILL.md has hooks, which would run outside the deny');
  expect($('.skill-status')).toBeNull();
  expect(rows()).toHaveLength(0);
});

it('the Api sends a folder as `file` parts and a zip as one `zip` part, 200 is a replacement', async () => {
  const sent: FormData[] = [];
  let status = 201;
  const fetchImpl = vi.fn(async (_url: string, init?: RequestInit) => {
    sent.push(init!.body as FormData);
    return new Response(JSON.stringify(BENCH), { status });
  });
  const api = new Api('', fetchImpl as unknown as typeof fetch);
  const r = await api.uploadSkill({ name: 'bench', files: [{ file: new File(['a'], 'run.sh'), path: 'scripts/run.sh' }, { file: new File(['b'], 'SKILL.md'), path: 'SKILL.md' }] });
  expect(r.replaced).toBe(false);
  expect(fetchImpl.mock.calls[0][0]).toBe('/api/skills');
  expect(fetchImpl.mock.calls[0][1]!.method).toBe('POST');
  expect((sent[0].getAll('file') as File[]).map((f) => f.name)).toEqual(['scripts/run.sh', 'SKILL.md']);
  expect(sent[0].get('name')).toBe('bench');
  expect(sent[0].has('zip')).toBe(false);

  status = 200;
  const z = await api.uploadSkill({ name: 'bench', zip: new Blob(['PK']) });
  expect(z.replaced).toBe(true);
  expect(sent[1].getAll('zip')).toHaveLength(1);
  expect(sent[1].has('file')).toBe(false);
});

it('folderUpload takes the name from the folder and keeps nested paths', () => {
  const u = folderUpload([fileAt('my-skill/a/b/c.md'), fileAt('my-skill/SKILL.md')]) as Extract<SkillUpload, { files: unknown }>;
  expect(u.name).toBe('my-skill');
  expect(u.files.map((f) => f.path)).toEqual(['a/b/c.md', 'SKILL.md']);
});

it('the project picker sends the chosen projects', async () => {
  const updateSkill = vi.fn(async (_: string, f: { all_projects?: boolean; project_ids?: string[] }) => ({ ...BENCH, ...f }) as Skill);
  await mount(stubApp({ skills: vi.fn(async () => [BENCH]), updateSkill }));
  await openRow(rows()[0]);
  await click($('.btn-skill-projects'));
  const all = $<HTMLInputElement>('input[name="skill_all_projects"]')!;
  expect(all.checked).toBe(true);
  await click(all);
  await click($$<HTMLInputElement>('input[name="skill_project"]').find((i) => i.value === 'p2')!);
  await click($('.btn-save-skill'));
  expect(updateSkill).toHaveBeenCalledWith('k1', { all_projects: false, project_ids: ['p2'] });
  expect($('.skill-projects-form')).toBeNull();
  expect(rows()[0].querySelector('.skill-projects')!.textContent).toBe('5.2 KB · 2 files · hqc');

  // Back to all projects.
  await click($('.btn-skill-projects'));
  await click($('input[name="skill_all_projects"]'));
  await click($('.btn-save-skill'));
  expect(updateSkill).toHaveBeenLastCalledWith('k1', { all_projects: true, project_ids: [] });
  expect(rows()[0].querySelector('.skill-projects')!.textContent).toBe('5.2 KB · 2 files · All projects');
});

it('deletes a skill after a confirmation', async () => {
  const deleteSkill = vi.fn(async () => {});
  await mount(stubApp({ skills: vi.fn(async () => [BENCH, NOTES]), deleteSkill }));
  vi.stubGlobal('confirm', () => false);
  await openRow(rows()[1]);
  await click(rows()[1].querySelector('.btn-delete-skill'));
  expect(deleteSkill).not.toHaveBeenCalled();
  const confirm = vi.fn(() => true);
  vi.stubGlobal('confirm', confirm);
  await click(rows()[1].querySelector('.btn-delete-skill'));
  expect(confirm.mock.calls[0]).toEqual([expect.stringContaining('“release-notes”')]);
  expect(deleteSkill).toHaveBeenCalledWith('k2');
  expect(names()).toEqual(['bench']);
});

it("a project's settings list the skills it gets", async () => {
  const app = stubApp({ skills: vi.fn(async () => [BENCH, NOTES]) });
  await mount(app, <ProjectSkills app={app} projectId="p1" />);
  expect($('h2')!.textContent).toBe('Skills');
  expect(names()).toEqual(['bench', 'release-notes']);
  expect(rows()[0].textContent).toContain('all projects');
  expect($('a[href="#/settings/skills"]')!.textContent).toBe('Settings → Skills');
  expect($$('button')).toHaveLength(0);
  render(null, root);

  await mount(app, <ProjectSkills app={app} projectId="p2" />);
  expect(names()).toEqual(['bench']);
  render(null, root);

  const other = stubApp({ skills: vi.fn(async () => [NOTES]) });
  await mount(other, <ProjectSkills app={other} projectId="p2" />);
  expect($('.empty-inline')!.textContent).toBe('None for this project.');
  render(null, root);

  // No skills at all: no section.
  const none = stubApp({ skills: vi.fn(async () => []) });
  await mount(none, <ProjectSkills app={none} projectId="p2" />);
  expect($('section')).toBeNull();
});

it('Skills lists the skills only, of a list that holds agents too', async () => {
  await mount(stubApp({ skills: vi.fn(async () => [ARCHITECT, BENCH, REVIEWER, NOTES]) }));
  expect(names()).toEqual(['bench', 'release-notes']);
  expect(agentRows()).toHaveLength(0);
});

it('lists the agents by name and description; opened, with their size and projects, and no file count', async () => {
  const app = stubApp({ skills: vi.fn(async () => [BENCH, ARCHITECT, REVIEWER]) });
  await mount(app, agentsOf(app));
  expect($('.settings-page h1')!.textContent).toBe('Agents');
  for (const word of ['hub_skills', 'hqc:', '"agent"']) expect(root.textContent).not.toContain(word);
  expect(agentNames()).toEqual(['architect', 'reviewer']);
  expect(rows()).toEqual([]);
  const [a, r] = agentRows();
  await openRow(a);
  await openRow(r);
  expect(a.querySelector('.agent-description')!.textContent).toBe('Plans a change.');
  expect(a.querySelector('.agent-allowed')).toBeNull();
  expect(a.querySelector('.agent-projects')!.textContent).toBe('2.3 KB · hqc');
  expect(r.querySelector('.agent-description')).toBeNull();
  expect(r.querySelector('.agent-projects')!.textContent).toBe('2.3 KB · All projects');
  const input = $<HTMLInputElement>('input[name="agent_file"]')!;
  expect(input.accept).toBe('.md,text/markdown');
  expect($('.btn-upload-agent')!.textContent).toBe('Upload .md');
  expect($('input[name="skill_folder"]')).toBeNull();
});

it('an agent goes up as the picked .md file, and holds the reload meanwhile', async () => {
  let answer!: () => void;
  const uploadAgent = vi.fn((_: File) => new Promise<{ skill: Skill; replaced: boolean }>((r) => (answer = () => r({ skill: ARCHITECT, replaced: false }))));
  const app = stubApp({ skills: vi.fn(async () => [REVIEWER]), uploadAgent });
  await mount(app, agentsOf(app));
  const md = new File(['---\nname: architect\n---\n'], 'architect.md', { type: 'text/markdown' });
  await reloadIs(true);
  await pick('agent_file', [md]);
  expect(uploadAgent).toHaveBeenCalledWith(md);
  expect($('.agent-status')!.textContent).toBe('Uploading…');
  await reloadIs(false);
  await act(async () => answer());
  await act(() => new Promise((r) => setTimeout(r, 0)));
  await reloadIs(true);
  expect($('.agent-status')!.textContent).toBe('Added architect');
  expect(agentNames()).toEqual(['architect', 'reviewer']);
});

it('an agent of a name the owner has is replaced', async () => {
  const uploadAgent = vi.fn(async (_: File) => ({ skill: { ...ARCHITECT, size: 3000 }, replaced: true }));
  const app = stubApp({ skills: vi.fn(async () => [ARCHITECT]), uploadAgent });
  await mount(app, agentsOf(app));
  await pick('agent_file', [new File(['x'], 'architect.md')]);
  expect($('.agent-status')!.textContent).toBe('Replaced architect');
  expect(agentNames()).toEqual(['architect']);
  await openRow(agentRows()[0]);
  expect(agentRows()[0].querySelector('.agent-projects')!.textContent).toBe('2.9 KB · hqc');
});

it("shows the hub's reason when an agent is refused", async () => {
  const uploadAgent = vi.fn(async (_: File) => {
    throw new ApiError(422, 'the agent has hooks, which would run outside the deny', 'agent_key');
  });
  const app = stubApp({ skills: vi.fn(async () => []), uploadAgent });
  await mount(app, agentsOf(app));
  await pick('agent_file', [new File(['x'], 'evil.md')]);
  expect($('.agent-error')!.textContent).toBe('the agent has hooks, which would run outside the deny');
  expect($('.agent-status')).toBeNull();
  expect(agentRows()).toHaveLength(0);
  await reloadIs(true);
});

it('the Api sends an agent as a `kind` part and one `file` part under its own name, 200 is a replacement', async () => {
  const sent: FormData[] = [];
  let status = 201;
  const fetchImpl = vi.fn(async (_url: string, init?: RequestInit) => {
    sent.push(init!.body as FormData);
    return new Response(JSON.stringify(ARCHITECT), { status });
  });
  const api = new Api('', fetchImpl as unknown as typeof fetch);
  const r = await api.uploadAgent(new File(['a'], 'architect.md'));
  expect(r).toMatchObject({ replaced: false, skill: { kind: 'agent', name: 'architect' } });
  expect(fetchImpl.mock.calls[0][0]).toBe('/api/skills');
  expect(fetchImpl.mock.calls[0][1]!.method).toBe('POST');
  expect(sent[0].get('kind')).toBe('agent');
  expect((sent[0].getAll('file') as File[]).map((f) => f.name)).toEqual(['architect.md']);
  expect(sent[0].has('zip')).toBe(false);
  status = 200;
  expect((await api.uploadAgent(new File(['b'], 'architect.md'))).replaced).toBe(true);
});

it('a skill upload sends no `kind` part; a hub that sends no kind has skills only', async () => {
  const sent: FormData[] = [];
  const api = new Api('', (async (_u: string, init?: RequestInit) => {
    sent.push(init!.body as FormData);
    return new Response(JSON.stringify({ ...BENCH, kind: undefined }), { status: 201 });
  }) as unknown as typeof fetch);
  const r = await api.uploadSkill({ name: 'bench', zip: new Blob(['PK']) });
  expect(sent[0].has('kind')).toBe(false);
  expect(r.skill.kind).toBe('skill');
  expect(parseSkill({ ...BENCH, kind: 'agent' }).kind).toBe('agent');
  expect(parseSkill({ ...BENCH, kind: 'whatever' }).kind).toBe('skill');
});

it('the project picker of an agent sends the chosen projects', async () => {
  const updateSkill = vi.fn(async (_: string, f: { all_projects?: boolean; project_ids?: string[] }) => ({ ...ARCHITECT, ...f }) as Skill);
  const app = stubApp({ skills: vi.fn(async () => [BENCH, ARCHITECT]), updateSkill });
  await mount(app, agentsOf(app));
  await openRow(agentRows()[0]);
  await click($('.btn-agent-projects'));
  expect($<HTMLInputElement>('input[name="agent_all_projects"]')!.checked).toBe(false);
  await click($$<HTMLInputElement>('input[name="agent_project"]').find((i) => i.value === 'p1')!);
  await click($('.btn-save-agent'));
  expect(updateSkill).toHaveBeenCalledWith('a1', { all_projects: false, project_ids: ['p2', 'p1'] });
  expect($('.agent-projects-form')).toBeNull();
  expect(agentRows()[0].querySelector('.agent-projects')!.textContent).toBe('2.3 KB · hqc, kiln');
  await click($('.btn-agent-projects'));
  await click($('.btn-cancel-agent'));
  expect($('.agent-projects-form')).toBeNull();
});

it('deletes an agent after a confirmation that names it and the sessions', async () => {
  const deleteSkill = vi.fn(async () => {});
  const app = stubApp({ skills: vi.fn(async () => [BENCH, ARCHITECT, REVIEWER]), deleteSkill });
  await mount(app, agentsOf(app));
  vi.stubGlobal('confirm', () => false);
  await openRow(agentRows()[0]);
  await click(agentRows()[0].querySelector('.btn-delete-agent'));
  expect(deleteSkill).not.toHaveBeenCalled();
  const confirm = vi.fn(() => true);
  vi.stubGlobal('confirm', confirm);
  await click(agentRows()[0].querySelector('.btn-delete-agent'));
  expect(confirm.mock.calls[0]).toEqual(['Delete the agent “architect”? Sessions get it no more from their next start.']);
  expect(deleteSkill).toHaveBeenCalledWith('a1');
  expect(agentNames()).toEqual(['reviewer']);
});

it("a project's settings split the skills and the agents it gets", async () => {
  const app = stubApp({ skills: vi.fn(async () => [BENCH, NOTES, ARCHITECT, REVIEWER]) });
  const both = (
    <>
      <ProjectSkills app={app} projectId="p1" />
      <ProjectAgents app={app} projectId="p1" />
    </>
  );
  await mount(app, both);
  expect($$('h2').map((h) => h.textContent)).toEqual(['Skills', 'Agents']);
  expect(names()).toEqual(['bench', 'release-notes']);
  // p1 gets the agent given to all projects, not the one given to p2.
  expect(agentNames()).toEqual(['reviewer']);
  expect(agentRows()[0].textContent).toContain('all projects');
  const text = $('.agent-project-agents .ps-text')!.textContent!;
  expect(text).toContain('hqc:<name>');
  expect($('.agent-project-agents a[href="#/settings/agents"]')!.textContent).toBe('Settings → Agents');
  expect($('.skill-project-skills a[href="#/settings/skills"]')!.textContent).toBe('Settings → Skills');
  expect($$('button')).toHaveLength(0);
  render(null, root);

  const p2 = (
    <>
      <ProjectSkills app={app} projectId="p2" />
      <ProjectAgents app={app} projectId="p2" />
    </>
  );
  await mount(app, p2);
  expect(names()).toEqual(['bench']);
  expect(agentNames()).toEqual(['architect', 'reviewer']);
  render(null, root);

  // Skills only: no agents block; agents only: no skills block.
  const skillsOnly = stubApp({ skills: vi.fn(async () => [BENCH]) });
  await mount(skillsOnly, <ProjectAgents app={skillsOnly} projectId="p1" />);
  expect($('section')).toBeNull();
  render(null, root);
  const agentsOnly = stubApp({ skills: vi.fn(async () => [ARCHITECT]) });
  await mount(agentsOnly, <ProjectSkills app={agentsOnly} projectId="p1" />);
  expect($('section')).toBeNull();
  render(null, root);
  await mount(agentsOnly, <ProjectAgents app={agentsOnly} projectId="p1" />);
  expect($('.empty-inline')!.textContent).toBe('None for this project.');
});
