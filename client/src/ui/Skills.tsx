// "Skills" of Settings (SPEC 0.245, iteration 8 T69): the owner's skills, which the agents of
// the projects they are given to get as `hqc:<name>` on workers with `hub_skills = true`. A
// skill is uploaded as a folder or a `.zip`; one with a name the owner has replaces it.
// "Agents" of Settings: the owner's agent definitions (one `.md` file each), kept in the same
// list as `kind: 'agent'` and given to projects the same way; both sections are one component.

import type { StateUpdater } from 'preact/hooks';
import { useEffect, useRef, useState } from 'preact/hooks';
import type { SkillUpload } from '../api';
import type { AppState } from '../app';
import { formatSize } from '../artifacts';
import type { Skill } from '../proto';
import { holdReload } from '../version';
import { projectName } from './Appearance';
import { ListHead, ListRow, useOpenRows } from './listrow';

/** Paths of a picked folder the hub drops anyway: not sent. */
const JUNK = new Set(['.DS_Store', '__MACOSX', '.git']);

/** A picked folder's files as the hub takes them: each path without the folder's own name,
 *  the junk left out; `name`: the folder's name. */
export function folderUpload(files: File[]): SkillUpload {
  let name = '';
  const out: { file: Blob; path: string }[] = [];
  for (const f of files) {
    const parts = (f.webkitRelativePath || f.name).split('/');
    if (parts.length > 1) name ||= parts[0];
    const path = parts.length > 1 ? parts.slice(1) : parts;
    if (path.some((p) => JUNK.has(p))) continue;
    out.push({ file: f, path: path.join('/') });
  }
  return { files: out, name };
}

/** The skills project `projectId` gets. */
export function skillsOf(list: Skill[], projectId: string): Skill[] {
  return list.filter((s) => s.all_projects || s.project_ids.includes(projectId));
}

/** The hub's skills and agents are one list: `kind` picks the half a section shows. */
type Kind = Skill['kind'];

/** What the owner's things of each kind are called in the texts, and the line of an empty list. */
const WORD: Record<Kind, { one: string; title: string; none: string }> = {
  skill: { one: 'skill', title: 'Skills', none: 'Skills your projects’ agents get from their next start.' },
  agent: {
    one: 'agent',
    title: 'Agents',
    none: 'An agent is one .md file; your projects’ sessions can call it as a subagent from their next start.',
  },
};

/** The skills and agents from the hub, one list; a stub without the call: a failure. */
export function loadSkills(app: AppState): Promise<Skill[]> {
  return Promise.resolve().then(() => app.api.skills());
}

function nameOfProject(app: AppState, id: string): string {
  const p = app.sortedProjects().find((x) => x.id === id) ?? app.project?.(id);
  return p ? projectName(p) : 'a deleted project';
}

function SkillInfo({ s }: { s: Skill }) {
  return (
    <>
      {s.description && <span class={`mcp-meta ${s.kind}-description`}>{s.description}</span>}
      <span class={`mcp-meta ${s.kind}-size`}>{sizeOf(s)}</span>
      {s.allowed_tools.length > 0 && <Allowed s={s} />}
    </>
  );
}

/** "12 KB · 3 files"; an agent is one file. */
const sizeOf = (s: Skill) => (s.kind === 'agent' ? formatSize(s.size) : `${formatSize(s.size)} · ${s.files} ${s.files === 1 ? 'file' : 'files'}`);

function Allowed({ s }: { s: Skill }) {
  return (
    <span class={`mcp-tools ${s.kind}-allowed`}>
      Runs without asking: <span class="mono">{s.allowed_tools.join(', ')}</span>
    </span>
  );
}

/** The section of one kind. `list`: the hub's skills and agents, loaded with Settings (`null`
 *  until they come); `setList` changes it for the summaries beside the sections' names as well;
 *  `loadError`: why the hub did not give them. Its class names start with the kind
 *  (`skill-row`, `agent-row`). */
export function SkillsSection({
  app,
  kind,
  list,
  setList,
  loadError,
  phone,
}: {
  app: AppState;
  kind: Kind;
  list: Skill[] | null;
  setList: (f: StateUpdater<Skill[] | null>) => void;
  loadError: string | null;
  phone?: boolean;
}) {
  const word = WORD[kind];
  const skills = list?.filter((s) => s.kind === kind) ?? null;
  const rows = useOpenRows();
  // The skill whose projects are being chosen.
  const [picking, setPicking] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [done, setDone] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const folder = useRef<HTMLInputElement>(null);
  const zip = useRef<HTMLInputElement>(null);
  const agentFile = useRef<HTMLInputElement>(null);

  const put = (s: Skill) =>
    setList((cur) => [...(cur ?? []).filter((x) => x.id !== s.id), s].sort((a, b) => a.name.localeCompare(b.name)));

  const upload = async (send: () => Promise<{ skill: Skill; replaced: boolean }>) => {
    setError(null);
    setDone(null);
    setBusy(true);
    // What is being uploaded is kept nowhere until the hub has it: a reload would drop it. The
    // hold is the upload's, not the section's: leaving Settings does not cancel the request.
    const release = holdReload();
    try {
      const { skill, replaced } = await send();
      put(skill);
      setDone(`${replaced ? 'Replaced' : 'Added'} ${skill.name}`);
    } catch (e) {
      setError((e as Error).message);
    } finally {
      release();
      setBusy(false);
    }
  };

  const picked = (input: HTMLInputElement, asZip: boolean) => {
    const files = [...(input.files ?? [])];
    input.value = '';
    if (!files.length) return;
    if (asZip) void upload(() => app.api.uploadSkill({ zip: files[0], name: files[0].name.replace(/\.zip$/i, '') }));
    else void upload(() => app.api.uploadSkill(folderUpload(files)));
  };

  const pickedAgent = (input: HTMLInputElement) => {
    const file = input.files?.[0];
    input.value = '';
    if (file) void upload(() => app.api.uploadAgent(file));
  };

  // The hub cannot bring a deleted one back: asked first, no Undo.
  const remove = async (s: Skill) => {
    const gone = kind === 'agent' ? 'Sessions get it no more' : 'Agents get it no more';
    if (!confirm(`Delete the ${word.one} “${s.name}”? ${gone} from their next start.`)) return;
    setError(null);
    setDone(null);
    try {
      await app.api.deleteSkill(s.id);
      setList((cur) => (cur ?? []).filter((x) => x.id !== s.id));
    } catch (e) {
      setError((e as Error).message);
    }
  };

  const saveProjects = async (s: Skill, all: boolean, ids: string[]) => {
    setError(null);
    try {
      put(await app.api.updateSkill(s.id, { all_projects: all, project_ids: all ? [] : ids }));
      setPicking(null);
    } catch (e) {
      setError((e as Error).message);
    }
  };

  const projectsOf = (s: Skill) =>
    s.all_projects ? 'All projects' : s.project_ids.length ? s.project_ids.map((id) => nameOfProject(app, id)).join(', ') : 'No project yet';

  const shownError = error ?? loadError;
  return (
    <>
      <ListHead count={skills ? (skills.length ? String(skills.length) : 'none') : undefined}>
        {kind === 'agent' ? (
          <button type="button" class="btn btn-small btn-upload-agent" disabled={busy} onClick={() => agentFile.current?.click()}>
            Upload .md
          </button>
        ) : (
          <>
            <button type="button" class="btn btn-small btn-upload-skill-folder" disabled={busy} onClick={() => folder.current?.click()}>
              Upload folder
            </button>
            <button type="button" class="btn btn-small btn-upload-skill-zip" disabled={busy} onClick={() => zip.current?.click()}>
              Upload .zip
            </button>
          </>
        )}
      </ListHead>
      {kind === 'agent' ? (
        <input ref={agentFile} type="file" name="agent_file" hidden accept=".md,text/markdown" onChange={(e) => pickedAgent(e.currentTarget as HTMLInputElement)} />
      ) : (
        <>
          <input
            ref={folder}
            type="file"
            name="skill_folder"
            hidden
            multiple
            {...{ webkitdirectory: '' }}
            onChange={(e) => picked(e.currentTarget as HTMLInputElement, false)}
          />
          <input
            ref={zip}
            type="file"
            name="skill_zip"
            hidden
            accept=".zip,application/zip"
            onChange={(e) => picked(e.currentTarget as HTMLInputElement, true)}
          />
        </>
      )}
      {busy && <div class={`muted ${kind}-status`}>Uploading…</div>}
      {done && (
        <div class={`muted ${kind}-status`} role="status">
          {done}
        </div>
      )}
      {skills && skills.length === 0 && <p class="list-empty">{word.none}</p>}
      {skills && skills.length > 0 && (
        <div class={`lrows ${kind}-list`}>
          {skills.map((s) => (
            <ListRow
              key={s.id}
              open={rows.isOpen(s.id)}
              onToggle={() => rows.toggle(s.id)}
              label={s.name}
              cls={`${kind}-row`}
              head={
                phone ? (
                  <span class="lrow-text lrow-lines">
                    <span class={`skill-name mono ${kind}-name`}>{s.name}</span>
                    {s.description && <span class="lrow-line2 skill-desc">{s.description}</span>}
                  </span>
                ) : (
                  <span class="lrow-text skill-text">
                    <span class={`skill-name mono ${kind}-name`}>{s.name}</span>
                    {s.description && <span class="skill-desc">{s.description}</span>}
                  </span>
                )
              }
            >
              {s.description && <p class={`skill-full ${kind}-description`}>{s.description}</p>}
              <div class={`lrow-line ${kind}-projects`}>
                {sizeOf(s)} · {projectsOf(s)}
              </div>
              {s.allowed_tools.length > 0 && (
                <div class="lrow-line">
                  <Allowed s={s} />
                </div>
              )}
              {picking === s.id ? (
                <ProjectPicker app={app} skill={s} onSave={(all, ids) => saveProjects(s, all, ids)} onCancel={() => setPicking(null)} />
              ) : (
                <div class="lrow-actions">
                  <button type="button" class={`btn btn-small btn-ghost btn-${kind}-projects`} onClick={() => setPicking(s.id)}>
                    Projects
                  </button>
                  <button type="button" class={`btn btn-small btn-ghost lrow-delete btn-delete-${kind}`} onClick={() => void remove(s)}>
                    Delete
                  </button>
                </div>
              )}
            </ListRow>
          ))}
        </div>
      )}
      {shownError && <div class={`error-text ${kind}-error`}>{shownError}</div>}
    </>
  );
}

function ProjectPicker({
  app,
  skill,
  onSave,
  onCancel,
}: {
  app: AppState;
  skill: Skill;
  onSave: (all: boolean, ids: string[]) => void;
  onCancel: () => void;
}) {
  const [all, setAll] = useState(skill.all_projects);
  const [ids, setIds] = useState<string[]>(skill.project_ids);
  return (
    <form
      class={`mcp-form ${skill.kind}-projects-form`}
      onSubmit={(e) => {
        e.preventDefault();
        onSave(all, ids);
      }}
    >
      <fieldset class="mcp-projects">
        <legend class="field-label">Projects</legend>
        <label class="mcp-all">
          <input type="checkbox" name={`${skill.kind}_all_projects`} checked={all} onChange={(e) => setAll((e.currentTarget as HTMLInputElement).checked)} />
          <span>All projects</span>
        </label>
        {!all &&
          app.sortedProjects().map((p) => (
            <label key={p.id} class="mcp-project">
              <input
                type="checkbox"
                name={`${skill.kind}_project`}
                value={p.id}
                checked={ids.includes(p.id)}
                onChange={(e) => {
                  const on = (e.currentTarget as HTMLInputElement).checked;
                  setIds((cur) => (on ? [...cur.filter((x) => x !== p.id), p.id] : cur.filter((x) => x !== p.id)));
                }}
              />
              <span>{projectName(p)}</span>
            </label>
          ))}
      </fieldset>
      <div class="actions">
        <button type="submit" class={`btn btn-primary btn-small btn-save-${skill.kind}`}>
          Save
        </button>
        <button type="button" class={`btn btn-ghost btn-small btn-cancel-${skill.kind}`} onClick={onCancel}>
          Cancel
        </button>
      </div>
    </form>
  );
}

/** A project's settings: the skills its agents get, read-only (they are uploaded and given to
 *  projects in Settings → Skills). Nothing at all when the owner has none. */
export function ProjectSkills({ app, projectId }: { app: AppState; projectId: string }) {
  return <ProjectBlock app={app} projectId={projectId} kind="skill" />;
}

/** The same for the agents its sessions get (Settings → Agents). */
export function ProjectAgents({ app, projectId }: { app: AppState; projectId: string }) {
  return <ProjectBlock app={app} projectId={projectId} kind="agent" />;
}

function ProjectBlock({ app, projectId, kind }: { app: AppState; projectId: string; kind: Kind }) {
  const word = WORD[kind];
  const [skills, setSkills] = useState<Skill[] | null>(null);
  useEffect(() => {
    loadSkills(app).then((list) => setSkills(list.filter((s) => s.kind === kind)), () => setSkills(null));
  }, [app, kind]);
  if (!skills || skills.length === 0) return null;
  const mine = skillsOf(skills, projectId);
  return (
    <section class={`ps-section ${kind}-project-${kind}s`} aria-labelledby={`ps-${kind}s`}>
      <h2 id={`ps-${kind}s`}>{word.title}</h2>
      <p class="ps-text">
        {kind === 'agent'
          ? 'Agents this project’s sessions get, as hqc:<name> (a subagent is called by that name). '
          : 'Skills this project’s agents get, as hqc:<name>. '}
        They are uploaded and given to projects in <a href={`#/settings/${kind}s`}>Settings → {word.title}</a>.
      </p>
      {mine.length === 0 ? (
        <p class="empty-inline">None for this project.</p>
      ) : (
        mine.map((s) => (
          <div key={s.id} class={`mcp-row ps-card ${kind}-row`}>
            <div class="mcp-head">
              <span class={`mcp-name mono ${kind}-name`}>{s.name}</span>
              {s.all_projects && <span class="muted small">all projects</span>}
            </div>
            <SkillInfo s={s} />
          </div>
        ))
      )}
    </section>
  );
}
