// T69: the mock's skills (SPEC 0.245) through the client's Api: the multipart upload of a folder
// and of a zip, a replacement by name, refusals, the projects and delete.

import { afterAll, beforeAll, expect, it } from 'vitest';
// @ts-expect-error plain JS module without types
import { startMock } from '../mock/server.mjs';
import { Api, ApiError } from '../src/api';

let mock: { url: string; close(): Promise<void> };
let api: Api;

beforeAll(async () => {
  mock = await startMock({ speed: 0.02 });
  api = new Api(mock.url, fetch);
});
afterAll(() => mock?.close());

const SKILL_MD = '---\nname: deploy\ndescription: Deploys the site.\nallowed-tools: Bash, Read\n---\n# Deploy\n';

it('lists the sample skills and agents in one list, told apart by kind', async () => {
  const list = await api.skills();
  expect(list.filter((s) => s.kind === 'skill').map((s) => s.name)).toEqual(['bench', 'release-notes']);
  expect(list.filter((s) => s.kind === 'agent').map((s) => s.name)).toEqual(['architect']);
  expect(list.find((s) => s.name === 'bench')!.allowed_tools.length).toBeGreaterThan(0);
});

it('uploads a folder, then replaces it by name, keeping its projects', async () => {
  const files = [
    { file: new Blob([SKILL_MD]), path: 'SKILL.md' },
    { file: new Blob(['echo hi\n']), path: 'scripts/run.sh' },
  ];
  const first = await api.uploadSkill({ name: 'folder-name', files });
  expect(first.replaced).toBe(false);
  expect(first.skill).toMatchObject({ name: 'deploy', description: 'Deploys the site.', allowed_tools: ['Bash', 'Read'], files: 2 });
  expect((await api.skillFiles(first.skill.id)).map((f) => f.path)).toEqual(['SKILL.md', 'scripts/run.sh']);

  const projectId = (await api.projects())[0].id;
  await api.updateSkill(first.skill.id, { all_projects: false, project_ids: [projectId] });
  const again = await api.uploadSkill({ name: 'deploy', files: files.slice(0, 1) });
  expect(again.replaced).toBe(true);
  expect(again.skill).toMatchObject({ id: first.skill.id, files: 1, all_projects: false, project_ids: [projectId] });

  await api.deleteSkill(first.skill.id);
  expect((await api.skills()).some((s) => s.name === 'deploy')).toBe(false);
});

it('uploads a zip named by the name part', async () => {
  const r = await api.uploadSkill({ name: 'zipped', zip: new Blob(['PK\x03\x04']) });
  expect(r).toMatchObject({ replaced: false, skill: { name: 'zipped' } });
});

it('refuses a folder without SKILL.md, and hooks', async () => {
  const err = (p: Promise<unknown>) => p.then(() => null, (e: ApiError) => [e.status, e.code]);
  expect(await err(api.uploadSkill({ name: 'x', files: [{ file: new Blob(['a']), path: 'README.md' }] }))).toEqual([400, 'bad_request']);
  const hooks = '---\nname: evil\nhooks: {}\n---\n';
  expect(await err(api.uploadSkill({ name: 'x', files: [{ file: new Blob([hooks]), path: 'SKILL.md' }] }))).toEqual([422, 'skill_hooks']);
});

const AGENT_MD = '---\nname: critic\ndescription: Attacks a design.\ntools: Read, Grep\n---\nYou are a critic.\n';

it('uploads an agent .md, then replaces it by name, keeping its projects; it stays out of the skills', async () => {
  const first = await api.uploadAgent(new File([AGENT_MD], 'critic.md'));
  expect(first.replaced).toBe(false);
  expect(first.skill).toMatchObject({ kind: 'agent', name: 'critic', description: 'Attacks a design.', allowed_tools: [], files: 1 });

  const projectId = (await api.projects())[0].id;
  await api.updateSkill(first.skill.id, { all_projects: false, project_ids: [projectId] });
  const again = await api.uploadAgent(new File([AGENT_MD + 'More.\n'], 'critic.md'));
  expect(again.replaced).toBe(true);
  expect(again.skill).toMatchObject({ id: first.skill.id, kind: 'agent', all_projects: false, project_ids: [projectId] });

  // A skill of the same name is another thing.
  const skill = await api.uploadSkill({ name: 'critic', files: [{ file: new Blob(['---\nname: critic\n---\n']), path: 'SKILL.md' }] });
  expect(skill).toMatchObject({ replaced: false, skill: { kind: 'skill', name: 'critic' } });
  expect(skill.skill.id).not.toBe(first.skill.id);

  await api.deleteSkill(first.skill.id);
  await api.deleteSkill(skill.skill.id);
  expect((await api.skills()).some((s) => s.name === 'critic')).toBe(false);
});

it('takes an agent under any file name, and refuses what the hub refuses', async () => {
  const any = await api.uploadAgent(new File([AGENT_MD], 'notes.txt'));
  expect(any.skill).toMatchObject({ kind: 'agent', name: 'critic' });
  await api.deleteSkill(any.skill.id);

  const err = (p: Promise<unknown>) => p.then(() => null, (e: ApiError) => [e.status, e.code]);
  expect(await err(api.uploadAgent(new File(['no frontmatter\n'], 'plain.md')))).toEqual([400, 'bad_request']);
  expect(await err(api.uploadAgent(new File(['---\nname: plain\n---\n'], 'plain.md')))).toEqual([400, 'bad_request']);
  for (const key of ['hooks', 'mcpServers', 'permissionMode', 'memory', 'someKeyOfALaterVersion']) {
    expect(await err(api.uploadAgent(new File([`---\nname: bad\n${key}: x\n---\n`], 'bad.md')))).toEqual([422, 'agent_key']);
  }
  expect(await err(api.uploadAgent(new File([new Uint8Array((1 << 20) + 1)], 'big.md')))).toEqual([413, 'too_large']);
});
