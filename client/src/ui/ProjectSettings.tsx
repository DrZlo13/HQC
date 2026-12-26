import { useEffect, useRef, useState } from 'preact/hooks';
import { ApiError, type WorkerInfo } from '../api';
import type { AppState } from '../app';
import { goUp, onBack } from '../nav';
import {
  parseWorkspaceConflict,
  type Candidate,
  type MoveSize,
  type Project,
  type SessionInfo,
  type SessionMove,
  type Workspace,
  type WorkspaceInspection,
} from '../proto';
import { colorHex, colorLabel, themeVars } from '../theme';
import { FolderPicker, LISTING_CAP, makeDirCache, type DirCache, type PickedFolder, type TakenFolder } from './FolderPicker';
import { MovingView, MoveSizeNote, type ShownMove } from './MoveParts';
import { AppearanceDialog, ProjectGlyph, projectName } from './Appearance';
import { useIsPhone, useSubscription } from './hooks';
import { QuickMessagesEditor } from './QuickMessagesEditor';
import { IconBack, IconCheck, IconChevron, IconChevronDown, IconCross, IconFolder, IconPlus, IconShield } from './icons';
import { Loading } from './Loading';
import { ProjectMcpServers } from './McpServers';
import { ProjectAgents, ProjectSkills } from './Skills';
import { UNPUBLISH_PROJECT, homePath } from './labels';
import { processBusyAfterTurn } from './sessions';

/** How often the list is read again while a clone runs (T45). */
const CLONE_POLL_MS = 1000;

/** The workspace's label or its folder's name. */
export function workspaceName(w: Workspace): string {
  return w.label || w.path.split('/').filter(Boolean).pop() || w.path;
}

/** Why a workspace could not be added, as the user reads it. */
function addError(e: unknown, app: AppState): { text: string; link?: { href: string; label: string } } {
  if (e instanceof ApiError) {
    const c = parseWorkspaceConflict(e.body);
    if (c) {
      const p = app.project(c.existing_project_id);
      const where = p ? `project “${projectName(p)}”` : 'another project';
      return {
        text: `This folder is already in ${where}: ${c.existing_path}. A folder belongs to one project, and so do its subfolders.`,
        link: { href: `#/p/${c.existing_project_id}/settings`, label: 'Open the project' },
      };
    }
    if (e.code === 'worker_offline') {
      return { text: 'Worker offline: the worker checks the path itself, so the folder can be added once it is connected.' };
    }
  }
  return { text: (e as Error).message };
}

/** The folder name a clone of `url` gets by default, as `git clone` names it. */
export function cloneName(url: string): string {
  const last = url.trim().replace(/\/+$/, '').split(/[/:]/).pop() ?? '';
  return last.replace(/\.git$/, '');
}

/** Where the hub puts a worktree without a path (T46): next to its origin,
 *  `<origin-name>-<branch>` with the branch's slashes as `-`. */
export function worktreePath(origin: string, branch: string): string {
  return branch ? `${origin.replace(/\/+$/, '')}-${branch.replace(/\//g, '-')}` : '';
}

/** The list with each worktree right under its origin (T46), in the hub's order otherwise. */
export function underOrigins(list: Workspace[]): Workspace[] {
  const ids = new Set(list.map((w) => w.id));
  const originOf = (w: Workspace) => (w.kind === 'worktree' && w.origin_workspace_id && ids.has(w.origin_workspace_id) ? w.origin_workspace_id : null);
  return list.filter((w) => !originOf(w)).flatMap((w) => [w, ...list.filter((x) => originOf(x) === w.id)]);
}

/** What the row says while the worker makes the folder, and when it could not (T45, T46). */
function making(w: Workspace): { tag: string; failed: string; note: string } {
  return w.kind === 'worktree'
    ? {
        tag: 'Adding worktree…',
        failed: 'Worktree failed',
        note: 'The worker is adding the worktree; sessions can start once it is done.',
      }
    : {
        tag: 'Cloning…',
        failed: 'Clone failed',
        note: 'The worker is cloning the repository; sessions can start once it is done.',
      };
}

/** "Delete project": asks once, then deletes the project with its sessions and goes home; a
 *  refusal of the hub rejects. From the project settings and the session column's "⋯". */
export async function confirmDeleteProject(app: AppState, project: Project): Promise<void> {
  const n = [...app.sessions.values()].filter((s) => s.project_id === project.id).length;
  const what = `Delete project “${project.name}” and its sessions (${n})? The folders on the workers stay.`;
  if (!confirm(`${what} ${UNPUBLISH_PROJECT}`)) return;
  await app.deleteProject(project.id);
  goUp('#/');
}

/** The "Quick messages" section of project settings: the texts the chat's button beside the
 *  message field sends in this project, after the user's own. */
function QuickMessages({ app, project }: { app: AppState; project: Project }) {
  return (
    <section class="ps-section quick-messages" aria-labelledby="ps-quick">
      <h2 id="ps-quick">Quick messages</h2>
      <p class="ps-text">Texts sent to the agent with one press from the button beside the message field.</p>
      <QuickMessagesEditor
        id={project.id}
        // A list kept by an older build has no `quick_messages`.
        list={project.quick_messages ?? []}
        read={async () => {
          await app.refreshProject(project.id);
          return app.project(project.id)?.quick_messages ?? [];
        }}
        store={(list) => app.setQuickMessages(project.id, list)}
        notice={(text) => app.setListNotice(text)}
      />
    </section>
  );
}

/** Project settings (T49, `ProjectSettings.dc.html`, `MSettings2.dc.html`), opened from the
 *  session column's "⋯" ("Project settings…"): Appearance (the dialog for name, icon and color, and deleting
 *  the project; no rename or delete for the personal project, SPEC §3), Quick messages (the
 *  texts the chat's button beside the message field sends) and
 *  Workspaces (SPEC §3, §13: list, add, import, make default, "VS Code sessions", remove the
 *  record). */
export function ProjectSettings({ app, projectId, phone }: { app: AppState; projectId: string; phone?: boolean }) {
  useSubscription((fn) => app.onChange(fn), [app]);
  const [workers, setWorkers] = useState<WorkerInfo[] | null>(null);
  const [adding, setAdding] = useState(false);
  const [cloning, setCloning] = useState(false);
  const [importing, setImporting] = useState(false);
  const [deleting, setDeleting] = useState<Workspace | null>(null);
  // The workspace whose "New worktree" form is open (T46).
  const [branching, setBranching] = useState<string | null>(null);
  const [appearance, setAppearance] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const project = app.project(projectId);
  const list = app.workspaces.get(projectId);

  useEffect(() => {
    app.loadWorkspaces(projectId).catch((e: Error) => setError(e.message));
    app.api.workers().then(setWorkers, () => setWorkers([]));
  }, [app, projectId]);

  // A clone or a worktree is made on the worker (T45, T46): its row follows until it is ready
  // or failed.
  const creating = !!list?.some((w) => w.state === 'creating');
  useEffect(() => {
    if (!creating) return;
    const t = setInterval(() => app.loadWorkspaces(projectId).catch(() => {}), CLONE_POLL_MS);
    return () => clearInterval(t);
  }, [app, projectId, creating]);

  const remove = async (w: Workspace) => {
    // A folder hqc made: the dialog says what deleting it would lose (T45); one with sessions
    // or worktrees: what goes with it, or what goes first.
    if ((w.created_by_hqc && w.state === 'ready' && !w.missing) || liveSessions(app, w.id).length || list?.some((x) => x.origin_workspace_id === w.id)) {
      setDeleting(w);
      return;
    }
    const what =
      w.state === 'failed'
        ? `Remove the failed ${w.kind === 'worktree' ? 'worktree' : 'clone'} ${w.path} from the project?`
        : w.missing
          ? `Remove workspace ${w.path} from the project? Its folder is already gone from the worker.`
          : `Remove workspace ${w.path} from the project? The folder on the worker stays.`;
    if (!confirm(what)) return;
    setError(null);
    try {
      await app.api.deleteWorkspace(w.id);
      await app.workspacesChanged(projectId);
    } catch (e) {
      // `workspace_in_use` says what holds it: sessions to archive or worktrees to delete.
      setError((e as Error).message);
    }
  };

  // "VS Code sessions" (T21, SPEC §9.2): the worker mirrors the folder's Claude Code sessions.
  const toggleMirror = async (w: Workspace, on: boolean) => {
    setError(null);
    try {
      await app.api.patchWorkspace(w.id, { mirror_enabled: on });
      await app.workspacesChanged(projectId);
    } catch (e) {
      setError((e as Error).message);
    }
  };

  const makeDefault = (w: Workspace) =>
    app.setDefaultWorkspace(projectId, w.id).catch((e: Error) => setError(e.message));

  const deleteProject = async () => {
    if (!project) return;
    try {
      await confirmDeleteProject(app, project);
    } catch (e) {
      setError((e as Error).message);
    }
  };

  const name = project ? projectName(project) : '';
  // The personal project keeps its name and is not deleted (SPEC §3 Project).
  const own = project && !project.is_personal;
  const del = own && (
    <button type="button" class="btn btn-delete-project" onClick={deleteProject}>
      Delete project
    </button>
  );
  const look = project && (
    <>
      <span class="ps-tile">
        <ProjectGlyph p={project} />
      </span>
      <span class="ps-look-text">
        <span class="ps-name">{name}</span>
        <span class="ps-color">
          <span class="ps-dot" />
          {colorLabel(project.color)}
        </span>
      </span>
    </>
  );
  return (
    <section class={`page project-settings ${phone ? 'is-phone' : ''}`}>
      <header class="bar">
        <a class="back icon-btn" href={`#/p/${projectId}`} aria-label="Back to sessions" title="Back" onClick={(e) => onBack(e, `#/p/${projectId}`)}>
          <IconBack />
        </a>
        <div class="bar-title">
          <h1 class="title">Project settings</h1>
          <div class="state">{name}</div>
        </div>
      </header>
      <div class="page-scroll">
        <div class="page-body">
          <section class="ps-section" aria-labelledby="ps-look">
            <h2 id="ps-look">Appearance</h2>
            {project &&
              (phone ? (
                <>
                  <button type="button" class="ps-look ps-card btn-appearance" onClick={() => setAppearance(true)}>
                    {look}
                    <span class="ps-change">Change</span>
                  </button>
                  {del && <div class="row ps-buttons">{del}</div>}
                </>
              ) : (
                <div class="ps-look ps-card">
                  {look}
                  <div class="row ps-buttons">
                    <button type="button" class="btn btn-appearance" onClick={() => setAppearance(true)}>
                      {own ? 'Change name, icon and color' : 'Change icon and color'}
                    </button>
                    {del}
                  </div>
                </div>
              ))}
          </section>

          {project && <QuickMessages app={app} project={project} />}

          <section class="ps-section workspaces" aria-labelledby="ps-ws">
            <h2 id="ps-ws">Workspaces</h2>
            <p class="ps-text">
              Folders on workers that this project’s sessions work in. A folder belongs to one project. Removing one
              deletes only the record: the folder on disk stays, unless hqc made it (a clone or a worktree) and you delete
              it too.
            </p>
            {list && list.length === 0 && <p class="empty-inline">No workspaces yet.</p>}
            {list &&
              underOrigins(list).map((w) => {
              const isDefault = w.id === project?.default_workspace_id;
              const worker = workers?.find((x) => x.id === w.worker_id)?.name;
              // A folder gone from the worker (SPEC 0.282) offers nothing but Remove.
              const ready = w.state === 'ready' && !w.missing;
              const worktree = w.kind === 'worktree';
              const origin = worktree ? list.find((x) => x.id === w.origin_workspace_id) : undefined;
              const text = making(w);
              return (
                <div
                  key={w.id}
                  class={`workspace-row ps-card ${ready ? '' : w.missing ? 'is-missing' : `is-${w.state}`} ${worktree ? 'is-worktree' : ''}`}
                >
                  <div class="workspace-main">
                    <span class="workspace-name">{workspaceName(w)}</span>
                    <span class="workspace-path mono">
                      {worker ? `${worker}:` : ''}
                      {homePath(w.path)}
                    </span>
                    {worktree && w.branch && (
                      <span class="tag workspace-branch mono" title={origin ? `Worktree of ${workspaceName(origin)}` : 'Worktree'}>
                        {w.branch}
                      </span>
                    )}
                    {w.ephemeral && (
                      <span
                        class="tag workspace-ephemeral"
                        title="hqc made this worktree for the session it started there: an agent's hqc_spawn, or New worktree… of a new session"
                      >
                        for a session
                      </span>
                    )}
                    {w.marked_for_deletion && <span class="tag tag-failed workspace-marked">for deletion</span>}
                    {isDefault && <span class="tag">default</span>}
                    {w.environment !== 'default' && (
                      <span class="tag workspace-env" title="Environment from the worker’s worker.toml">
                        env {w.environment}
                      </span>
                    )}
                    {w.state === 'creating' && <span class="tag tag-progress workspace-progress">{text.tag}</span>}
                    {w.state === 'failed' && <span class="tag tag-failed">{text.failed}</span>}
                    {w.missing && (
                      <span
                        class="tag tag-failed workspace-missing"
                        title="The folder was deleted outside hqc. Removing the workspace deletes only its record."
                      >
                        Folder missing on {worker ?? 'its worker'}
                      </span>
                    )}
                  </div>
                  {w.state === 'failed' && <div class="error-text workspace-error">{w.error ?? 'The worker could not make it.'}</div>}
                  {w.marked_for_deletion && (
                    <div class="muted small workspace-note">
                      Its sessions are archived. hqc keeps the worktree and its branch until you delete it.
                    </div>
                  )}
                  {w.state === 'creating' ? (
                    <div class="muted small workspace-note">{text.note}</div>
                  ) : (
                    <div class="workspace-actions">
                      {ready && (
                        <>
                          <label
                            class="mirror-toggle"
                            title="Show this folder's Claude Code sessions (VS Code, terminal) in the project and take them over"
                          >
                            <input
                              type="checkbox"
                              name="mirror"
                              checked={w.mirror_enabled}
                              onChange={(e) => toggleMirror(w, (e.currentTarget as HTMLInputElement).checked)}
                            />
                            <span>VS Code sessions</span>
                          </label>
                          <a class="btn btn-small btn-rules" href={`#/p/${projectId}/rules/${w.id}`} title="The folder's permission rules">
                            <IconShield />
                            Rules · {w.hqc_rules} HQC
                          </a>
                          {!isDefault && (
                            <button type="button" class="btn btn-small btn-make-default" onClick={() => makeDefault(w)}>
                              Make default
                            </button>
                          )}
                          {!worktree && (
                            <button
                              type="button"
                              class="btn btn-small btn-new-worktree"
                              title="A git worktree of this folder on another branch, as a workspace of its own"
                              onClick={() => setBranching(branching === w.id ? null : w.id)}
                            >
                              <IconPlus size={13} />
                              New worktree
                            </button>
                          )}
                        </>
                      )}
                      <span class="spacer" />
                      <button
                        type="button"
                        class={`btn btn-small btn-remove-workspace ${w.marked_for_deletion ? 'btn-danger-fill' : 'btn-ghost'}`}
                        onClick={() => remove(w)}
                      >
                        {w.marked_for_deletion ? 'Delete' : 'Remove'}
                      </button>
                    </div>
                  )}
                  {branching === w.id && ready && (
                    <NewWorktree app={app} projectId={projectId} origin={w} onDone={() => setBranching(null)} />
                  )}
                </div>
              );
            })}
            {error && <div class="error-text">{error}</div>}
            {adding ? (
              <AddWorkspace app={app} projectId={projectId} workers={workers ?? []} onDone={() => setAdding(false)} />
            ) : cloning ? (
              <CloneRepository app={app} projectId={projectId} workers={workers ?? []} onDone={() => setCloning(false)} />
            ) : importing ? (
              <ImportFromClaude app={app} projectId={projectId} workers={workers ?? []} onDone={() => setImporting(false)} />
            ) : (
              <div class="row ps-buttons">
                <button type="button" class="btn btn-primary btn-add-workspace" onClick={() => setAdding(true)}>
                  <IconPlus size={15} />
                  Add a workspace
                </button>
                <button type="button" class="btn btn-clone" onClick={() => setCloning(true)}>
                  Clone a repository
                </button>
                <button type="button" class="btn btn-import-claude" onClick={() => setImporting(true)}>
                  Import from Claude Code
                </button>
              </div>
            )}
          </section>

          <ProjectMcpServers app={app} projectId={projectId} />
          <ProjectSkills app={app} projectId={projectId} />
          <ProjectAgents app={app} projectId={projectId} />
        </div>
      </div>
      {appearance && project && (
        <AppearanceDialog app={app} project={project} phone={phone} onClose={() => setAppearance(false)} />
      )}
      {deleting && (
        <DeleteFolderDialog
          key={deleting.id}
          app={app}
          workspace={deleting}
          origin={list?.find((x) => x.id === deleting.origin_workspace_id)}
          worktrees={list?.filter((x) => x.origin_workspace_id === deleting.id) ?? []}
          worker={workers?.find((x) => x.id === deleting.worker_id)?.name}
          phone={phone}
          onClose={() => setDeleting(null)}
          onDone={() => {
            setDeleting(null);
            app.workspacesChanged(projectId).catch((e: Error) => setError(e.message));
          }}
        />
      )}
    </section>
  );
}

/** The import from Claude Code (SPEC §9.1): folders the worker found Claude Code sessions
 *  in (by the `cwd` of their transcripts); each picked one becomes a workspace of this
 *  project with the mirror on, and its sessions with their history show up in the project. */
function ImportFromClaude({
  app,
  projectId,
  workers,
  onDone,
}: {
  app: AppState;
  projectId: string;
  workers: WorkerInfo[];
  onDone: () => void;
}) {
  const online = workers.filter((w) => w.status === 'online');
  const [worker, setWorker] = useState(online[0]?.id ?? workers[0]?.id ?? '');
  const [list, setList] = useState<Candidate[] | null>(null);
  const [picked, setPicked] = useState<Set<string>>(new Set());
  const [loadError, setLoadError] = useState<string | null>(null);
  const [errors, setErrors] = useState<{ path: string; error: ReturnType<typeof addError> }[]>([]);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    if (!worker && workers[0]) setWorker(online[0]?.id ?? workers[0].id);
  }, [workers]);

  useEffect(() => {
    if (!worker) return;
    setList(null);
    setLoadError(null);
    setPicked(new Set());
    app.api.candidates(worker).then(setList, (e) => {
      setList([]);
      setLoadError(addError(e, app).text);
    });
  }, [app, worker]);

  const toggle = (path: string) => {
    const next = new Set(picked);
    if (next.has(path)) next.delete(path);
    else next.add(path);
    setPicked(next);
  };

  const run = async () => {
    setBusy(true);
    setErrors([]);
    const failed: typeof errors = [];
    for (const path of picked) {
      try {
        await app.api.createWorkspace({ project_id: projectId, worker_id: worker, path, mirror_enabled: true });
      } catch (e) {
        failed.push({ path, error: addError(e, app) });
      }
    }
    await app.workspacesChanged(projectId).catch(() => {});
    // The worker sends the history in the background; sessions appear as it arrives.
    await app.reloadSessions().catch(() => {});
    setBusy(false);
    if (failed.length) setErrors(failed);
    else onDone();
  };

  if (workers.length === 0) {
    return (
      <div class="import-claude">
        <p class="muted">
          No workers yet. <a href="#/settings/workers">Enroll a machine</a>.
        </p>
        <button type="button" class="btn btn-small" onClick={onDone}>
          Cancel
        </button>
      </div>
    );
  }
  return (
    <div class="import-claude">
      <p class="muted small">
        Folders on the worker that have Claude Code sessions (VS Code or terminal). The picked ones become workspaces of
        this project: their sessions show up here with their history, and new records keep coming in.
      </p>
      <label class="field">
        <span class="muted small">Worker</span>
        <select class="input" name="worker" value={worker} onChange={(e) => setWorker((e.target as HTMLSelectElement).value)}>
          {workers.map((w) => (
            <option key={w.id} value={w.id}>
              {w.name}
              {w.status === 'online' ? '' : ' (offline)'}
            </option>
          ))}
        </select>
      </label>
      {loadError && <div class="error-text">{loadError}</div>}
      {list === null && !loadError && (
        <div class="muted small">
          <Loading />
        </div>
      )}
      {list && list.length === 0 && !loadError && <div class="muted small">No Claude Code sessions found</div>}
      {list && list.length > 0 && (
        <ul class="candidate-list">
          {list.map((c) => (
            <li key={c.path}>
              <label class="candidate">
                <input type="checkbox" checked={picked.has(c.path)} onChange={() => toggle(c.path)} />
                <span class="candidate-path">{c.path}</span>
                <span class="muted small">
                  {' '}
                  · sessions: {c.sessions_count} · {new Date(c.last_active).toLocaleString('en-US', { hourCycle: 'h23' })}
                </span>
              </label>
            </li>
          ))}
        </ul>
      )}
      {errors.map((e) => (
        <div key={e.path} class="error-text">
          {e.path}: {e.error.text} {e.error.link && <a href={e.error.link.href}>{e.error.link.label}</a>}
        </div>
      ))}
      <div class="row">
        <button type="button" class="btn btn-small btn-primary btn-run-import" disabled={busy || picked.size === 0} onClick={run}>
          Import
        </button>
        <button type="button" class="btn btn-small" onClick={onDone}>
          Cancel
        </button>
      </div>
    </div>
  );
}

/** The worker select of the add and clone forms. */
function WorkerSelect({ workers, value, onChange }: { workers: WorkerInfo[]; value: string; onChange: (id: string) => void }) {
  return (
    <label class="field">
      <span class="muted small">Worker</span>
      <select class="input" name="worker" value={value} onChange={(e) => onChange((e.target as HTMLSelectElement).value)}>
        {workers.map((w) => (
          <option key={w.id} value={w.id}>
            {w.name}
            {w.status === 'online' ? '' : ' (offline)'}
          </option>
        ))}
      </select>
    </label>
  );
}

/** No workers to pick a folder on: a link to enroll one. */
function NoWorkers({ cls, onDone }: { cls: string; onDone: () => void }) {
  return (
    <div class={cls}>
      <p class="muted">
        No workers yet. <a href="#/settings/workers">Enroll a machine</a> to pick a folder on it.
      </p>
      <button type="button" class="btn btn-small" onClick={onDone}>
        Cancel
      </button>
    </div>
  );
}

/** Pick a worker, then a folder: with the picker over the folders the worker lists
 *  (`fs.list_dirs`), or typed by hand. The worker checks it again when it is added (`fs.stat`). */
function AddWorkspace({
  app,
  projectId,
  workers,
  onDone,
}: {
  app: AppState;
  projectId: string;
  workers: WorkerInfo[];
  onDone: () => void;
}) {
  const online = workers.filter((w) => w.status === 'online');
  const [worker, setWorker] = useState(online[0]?.id ?? workers[0]?.id ?? '');
  const [path, setPath] = useState('');
  // The picker's field, and the value the picker opened itself (the worker's only root): that
  // one is no choice of the user's, so it does not become the path.
  const [typed, setTyped] = useState('');
  const auto = useRef<string | null>(null);
  const form = useRef<HTMLFormElement>(null);
  const [label, setLabel] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<ReturnType<typeof addError> | null>(null);
  // The worker said the folder is missing: it can make it (SPEC 0.64).
  const [missing, setMissing] = useState(false);

  useEffect(() => {
    if (!worker && workers[0]) setWorker(online[0]?.id ?? workers[0].id);
  }, [workers]);

  const add = async (e: Event, create = false) => {
    e.preventDefault();
    setBusy(true);
    setError(null);
    setMissing(false);
    try {
      await app.api.createWorkspace({
        project_id: projectId,
        worker_id: worker,
        path: path.trim(),
        label: label.trim() || undefined,
        create: create || undefined,
      });
      await app.workspacesChanged(projectId);
      onDone();
    } catch (err) {
      setError(addError(err, app));
      setMissing(err instanceof ApiError && err.code === 'path_not_found');
    } finally {
      setBusy(false);
    }
  };

  if (workers.length === 0) return <NoWorkers cls="add-workspace" onDone={onDone} />;
  return (
    <form ref={form} class="add-workspace" onSubmit={add}>
      <WorkerSelect
        workers={workers}
        value={worker}
        onChange={(id) => {
          // A path is the old worker's: the picker starts over at the new worker's root.
          setWorker(id);
          setTyped('');
          setPath('');
          auto.current = null;
          setMissing(false);
          setError(null);
        }}
      />
      <FolderPicker
        key={worker}
        app={app}
        worker={worker}
        workerName={workers.find((w) => w.id === worker)?.name ?? worker}
        value={typed}
        onChange={(v, opened) => {
          auto.current = opened ? v : null;
          setTyped(v);
        }}
        rootIsFolder
        onPick={(f) => {
          // The field's folder is the path. A path the picker does not read (not absolute), an
          // opening of the root and the path already there change nothing; a path typed below
          // keeps its own trailing slash.
          if (f.path === null || typed === auto.current || f.path === path.trim().replace(/\/+$/, '')) return;
          setPath(f.path);
          setMissing(false);
        }}
        onSubmit={() => {
          if (busy || !worker || !path.trim()) return;
          if (missing) void add(new Event('submit'), true);
          else form.current?.requestSubmit();
        }}
      />
      <label class="field">
        <span class="muted small">Path on the worker</span>
        <input
          class="input"
          name="path"
          placeholder="/Users/me/work/project"
          value={path}
          onInput={(e) => {
            setPath((e.target as HTMLInputElement).value);
            setTyped((e.target as HTMLInputElement).value);
            setMissing(false);
          }}
        />
      </label>
      <label class="field">
        <span class="muted small">Label (optional)</span>
        <input class="input" name="label" value={label} onInput={(e) => setLabel((e.target as HTMLInputElement).value)} />
      </label>
      {error && (
        <div class="error-text">
          {error.text} {error.link && <a href={error.link.href}>{error.link.label}</a>}
        </div>
      )}
      <div class="row">
        {missing ? (
          <button type="button" class="btn btn-small btn-primary btn-create-folder" disabled={busy} onClick={(e) => add(e, true)}>
            Create the folder and add
          </button>
        ) : (
          <button type="submit" class="btn btn-small btn-primary" disabled={busy || !worker || !path.trim()}>
            Add
          </button>
        )}
        <button type="button" class="btn btn-small" onClick={onDone}>
          Cancel
        </button>
      </div>
    </form>
  );
}

/** The `project` value of a new project (a project id is a UUID). */
const NEW_PROJECT = '@new';

/** A machine of the window's menu: the hub's worker, and why it cannot be chosen when it cannot
 *  (a machine other than the session's must be online and carry out a move, which only a
 *  worker that says `claude_code.transfers` does). */
type MoveMachine = Pick<WorkerInfo, 'id' | 'name' | 'status'> & { reason?: string };

/** The last component of a path. */
function lastPart(p: string): string {
  return p.replace(/\/+$/, '').split('/').pop() || p;
}

/** The project, folder and machine a session stands in. */
function whereIs(s: SessionInfo) {
  return { project_id: s.project_id, workspace_id: s.workspace_id, worker_id: s.worker_id ?? '' };
}

/** "Move session" (SPEC §6): one window for the project (one of the user's or a new one
 *  named after the folder), the folder in it and the machine. The head says in full which
 *  session moves from which project, folder and machine to which; the project comes first, then
 *  its folders on the machine as radio rows and a path field over the folders for another one
 *  (`FolderPicker`); a folder another project holds is shown taken, and a folder the machine
 *  lacks is made by the move. The session then continues there, with its next input. A phone
 *  shows two steps: the projects, then the folder. While the request runs the window shows
 *  "Moving…", and a failure in its place with Close and Back.
 *
 *  A move to another machine goes on after the hub took it: the window follows the session's
 *  `move` (so it shows the same in every window and after a reload), ends with "Moved" once the
 *  field is gone and the session is on the new machine, and keeps a failure, with Close and Back,
 *  until Back ends the hub's record of it. The folder must exist there already. */
export function MoveSession({
  app,
  session,
  project: initial,
  onDone,
}: {
  app: AppState;
  session: SessionInfo;
  /** The project chosen when the window opens. */
  project?: string;
  onDone: () => void;
}) {
  const phone = useIsPhone();
  // Where the session is, as far as the window goes by it: the head keeps saying where the
  // session was while it moves and after it, and the machine it stands on is the one a move
  // to another machine is told apart from. Read from the session again once no move is shown.
  const [origin, setOrigin] = useState(() => whereIs(session));
  const own = origin.worker_id;
  // The owner's machines; until they are read (or when they cannot be), only the session's own,
  // online unless its service session says otherwise.
  const [workers, setWorkers] = useState<WorkerInfo[] | null>(null);
  useEffect(() => {
    app.api.workers().then(setWorkers, () => {});
  }, [app]);
  const ownOnline = app.workerSessions().find((x) => x.worker_id === own)?.state !== 'worker_offline';
  const listed = workers ?? [];
  const offered: MoveMachine[] = (listed.some((w) => w.id === own) ? listed : [{ id: own, name: app.workerName(own) ?? own, status: ownOnline ? 'online' : 'offline' }, ...listed]).map(
    (w) => ({
      id: w.id,
      name: w.name,
      status: w.status,
      reason: w.status !== 'online' ? 'offline' : w.id !== own && !w.capabilities?.claude_code?.transfers ? 'update the worker' : undefined,
    }),
  );
  const machineName = (id: string) => offered.find((m) => m.id === id)?.name ?? app.workerName(id) ?? id;

  // `null`: nothing chosen yet; `NEW_PROJECT`: a new project named after the folder.
  const [project, setProject] = useState<string | null>(null);
  const [worker, setWorker] = useState(own);
  // The path field of the picker, and the folder it names (the picker reports it).
  const [typed, setTyped] = useState('');
  const [pick, setPick] = useState<PickedFolder | null>(null);
  const [browse, setBrowse] = useState(false);
  const [step, setStep] = useState<'project' | 'folder'>('project');
  const [menu, setMenu] = useState(false);
  const [q, setQ] = useState('');
  // Every workspace of the user, for the folders of the project and for the taken ones.
  const [all, setAll] = useState<Workspace[] | null>(null);
  // Why the list did not load: the pane says so, with Retry, and Move waits for it.
  const [loadError, setLoadError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  // Why the request failed: the window then shows it, with Close and Back.
  const [failure, setFailure] = useState<ReturnType<typeof addError> | null>(null);
  // The hub said the folder is missing, though the listing had it: the move makes it (inside one
  // machine; on another it must be there already).
  const [missing, setMissing] = useState(false);
  // What a move to another machine carries, for the note of the pane; `null` while the hub counts,
  // `sizeError` when it could not.
  const [size, setSize] = useState<MoveSize | null>(null);
  const [sizeError, setSizeError] = useState<string | null>(null);
  // The move the hub's answer carried, kept until the session object of this window has it too.
  const [answered, setAnswered] = useState<SessionMove | undefined>();
  // The last move this window saw, for the head and the "Moved" step once the session's `move`
  // is gone.
  const lastMove = useRef<SessionMove | undefined>(undefined);
  // Why the hub did not end its record of a failed move.
  const [backError, setBackError] = useState<string | null>(null);
  // The folder named after the project, offered when it has none on the machine: `fresh`
  // when the machine has no such folder yet (the move makes it). `looking`: not known yet.
  const [named, setNamed] = useState<{ path: string; fresh: boolean } | null>(null);
  const [looking, setLooking] = useState(false);
  const lookup = useRef(0);
  const box = useRef<HTMLElement>(null);
  // The latest busy and menu for the key handler, which is set up once.
  const live = useRef({ busy: false, menu: false, onDone });
  live.current = { busy, menu, onDone };
  // A click closes the window only if it also went down on the scrim: a selection of text in
  // the path field that ends past the window is not a click outside it.
  const downOnScrim = useRef(false);
  // Each folder of each machine is read once while the window is open.
  const dirs = useRef<DirCache | undefined>(undefined);
  dirs.current ??= makeDirCache(app);

  const ready = (list: Workspace[], proj: string, w: string) =>
    list.filter((x) => x.project_id === proj && x.worker_id === w && (x.state ?? 'ready') === 'ready');
  /** A folder of the project's rows (or the named one) picked: the field is `<folder>/`. */
  const pickFolder = (p: string, exists: boolean) => {
    setTyped(`${p}/`);
    setPick({ path: p, exists, inside: true, roots: pick?.roots ?? [] });
    setMissing(false);
  };
  /** A project or a machine chosen: the project's one folder there is picked; with no folder
   *  of the project there at all, the one named after it; otherwise the picker opens. */
  const choose = (proj: string, w: string, list: Workspace[]) => {
    const choosable = proj === NEW_PROJECT ? [] : ready(list, proj, w).filter((x) => x.id !== session.workspace_id);
    const lookingUp = proj !== NEW_PROJECT && !list.some((x) => x.project_id === proj && x.worker_id === w);
    setProject(proj);
    setWorker(w);
    setTyped(choosable.length === 1 ? `${choosable[0].path}/` : '');
    setPick(choosable.length === 1 ? { path: choosable[0].path, exists: !choosable[0].missing, inside: true, roots: [] } : null);
    setBrowse(choosable.length === 0 && !lookingUp);
    setMissing(false);
    setFailure(null);
    setMenu(false);
    setStep('folder');
    setNamed(null);
    setLooking(lookingUp);
    const seq = ++lookup.current;
    if (lookingUp) {
      void nameFolder(proj, w, list).then((n) => {
        if (seq !== lookup.current) return;
        setLooking(false);
        setBrowse(!n);
        setNamed(n);
        if (n) pickFolder(n.path, !n.fresh);
      });
    }
  };
  /** `<first allowed root of the machine>/<slug of the project>`, unless a workspace is in its
   *  way; `fresh` when the root's listing lacks it and is not cut at the worker's cap. */
  const nameFolder = async (proj: string, w: string, list: Workspace[]) => {
    const slug = app.project(proj)?.slug;
    try {
      const root = (await dirs.current!.get(w))[0]?.path;
      if (!root || !slug) return null;
      const path = `${root.replace(/\/+$/, '')}/${slug}`;
      if (takenFolder(list, w, proj, path)?.off) return null;
      const listing = await dirs.current!.get(w, root);
      return { path, fresh: listing.length < LISTING_CAP && !listing.some((d) => d.path === path) };
    } catch {
      return null;
    }
  };

  useEffect(() => {
    // A phone's keyboard would come up over the projects.
    if (!phone) box.current?.querySelector<HTMLElement>('input[name=q]')?.focus();
    // On `window` in the capture phase, as the image viewer does, and prevented: the request
    // card of the chat behind (Enter allows, Esc denies on `document`) and the column's Esc
    // stay out of it. The picker's field with a row lit takes its own Esc first.
    const key = (e: KeyboardEvent) => {
      if (e.key !== 'Escape' || e.defaultPrevented) return;
      if ((e.target as Element | null)?.hasAttribute?.('aria-activedescendant')) return;
      e.preventDefault();
      const { busy: sending, menu: open, onDone: done } = live.current;
      // While the request runs there is no way out: its error would be lost.
      if (sending) return;
      if (open) setMenu(false);
      else done();
    };
    addEventListener('keydown', key, true);
    return () => removeEventListener('keydown', key, true);
  }, []);
  const load = () => {
    setLoadError(null);
    app.api.workspaces().then(
      (list) => {
        setAll(list);
        if (initial) choose(initial, own, list);
      },
      (e) => setLoadError(addError(e, app).text),
    );
  };
  useEffect(load, [app]);
  // The hub's answer is only for the gap before the session object has the move.
  useEffect(() => {
    if (session.move) setAnswered(undefined);
  }, [session.move]);
  // A move to another machine counts what it carries when it is chosen.
  const across = worker !== own;
  useEffect(() => {
    if (!across) return;
    let current = true;
    setSize(null);
    setSizeError(null);
    app.api.moveSize(session.id).then(
      (v) => current && setSize(v),
      (e) => current && setSizeError((e as Error).message),
    );
    return () => {
      current = false;
    };
  }, [across]);
  // A press outside the machine menu closes it.
  useEffect(() => {
    if (!menu) return;
    const away = (e: Event) => !(e.target as Element).closest('.move-machine, .move-mmenu') && setMenu(false);
    addEventListener('pointerdown', away);
    return () => removeEventListener('pointerdown', away);
  }, [menu]);

  // The move this window shows: the session's own; between the hub's answer and the session
  // object reaching the window, the answer's; once the field is gone and the session is on the
  // machine it moved to, "Moved".
  const following = session.move ?? (answered && session.worker_id !== answered.to_worker_id ? answered : undefined);
  if (following) lastMove.current = following;
  const moved = !following && lastMove.current !== undefined && session.worker_id === lastMove.current.to_worker_id;
  const shown: ShownMove | undefined = following ?? (moved ? { ...lastMove.current!, step: 'moved' } : undefined);
  // A move that failed after its switch (the agent did not start) leaves the session on the new
  // machine: once the failure is dismissed, that is where the session is.
  useEffect(() => {
    if (shown || busy) return;
    const now = whereIs(session);
    setOrigin((o) => (o.project_id === now.project_id && o.workspace_id === now.workspace_id && o.worker_id === now.worker_id ? o : now));
  }, [session.project_id, session.workspace_id, session.worker_id, !!shown, busy]);
  const workspaces = all ?? [];
  const ownWorkspace = workspaces.find((x) => x.id === origin.workspace_id);
  const projectLabel = (id: string) => {
    const p = app.project(id);
    return p ? projectName(p) : 'another project';
  };
  const picked = pick?.path ?? '';
  /** What stands in the way of the folder `p` on the chosen machine, if anything: the
   *  session's own folder, another project's, one that holds or sits inside a project's
   *  folder (the hub's `workspace_conflict`). */
  const takenFolder = (list: Workspace[], w: string, proj: string | null, p: string): TakenFolder | null => {
    const there = list.filter((x) => x.worker_id === w);
    const exact = there.find((x) => x.path === p);
    const name = lastPart(p);
    if (exact) {
      if (exact.id === session.workspace_id) return { tag: 'current', off: true, current: true, note: 'The session is in this folder now' };
      const owner = projectLabel(exact.project_id);
      return { tag: owner, off: proj === NEW_PROJECT || exact.project_id !== proj, note: `${name} is the folder of ${owner}` };
    }
    for (const x of there) {
      const owner = projectLabel(x.project_id);
      if (x.path.startsWith(`${p}/`)) return { tag: `holds ${owner}’s folder`, off: true, note: `${name} holds ${owner}’s folder: pick a folder in it` };
      if (p.startsWith(`${x.path}/`)) return { tag: `inside ${owner}’s folder`, off: true, note: `${name} is inside ${owner}’s folder` };
    }
    return null;
  };
  const taken = (p: string) => takenFolder(workspaces, worker, project, p);

  const blocked = picked ? taken(picked) : null;
  const chosenName = project === NEW_PROJECT ? `new project “${lastPart(picked)}”` : project ? projectLabel(project) : '';
  const state: { ok: boolean; text: string } = all === null
    ? { ok: false, text: loadError ? 'The folders did not load' : 'Loading the folders…' }
    : !project
    ? { ok: false, text: 'Pick a project' }
    : !picked
      ? { ok: false, text: 'Pick a folder' }
      : pick && !pick.inside
        ? { ok: false, text: `Pick a folder inside ${pick.roots.map(homePath).join(', ')}` }
        : blocked?.off
          ? { ok: false, text: 'Pick another folder' }
          : across && (missing || pick?.exists === false)
            ? // A move to another machine makes no folder there.
              { ok: false, text: `The folder is not on ${machineName(worker)}: pick one that is` }
            : { ok: true, text: '' };
  // The folder is made by the move when the machine lacks it.
  const createFolder = state.ok && (missing || pick?.exists === false);
  const move = async () => {
    if (!state.ok || busy) return;
    setBusy(true);
    setFailure(null);
    setMissing(false);
    try {
      const moving = await app.moveSession(session.id, {
        path: picked,
        project: project === NEW_PROJECT ? undefined : (project ?? undefined),
        create: createFolder || undefined,
        worker_id: across ? worker : undefined,
      });
      // The move to another machine goes on: the window follows it.
      if (across && moving.move) setAnswered(moving.move);
      else onDone();
    } catch (err) {
      if (err instanceof ApiError && err.code === 'path_not_found') setMissing(true);
      else setFailure(addError(err, app));
    } finally {
      setBusy(false);
    }
  };

  const projectRows = () => {
    const needle = q.trim().toLowerCase();
    const rows = app.sortedProjects().filter((p) => !needle || projectName(p).toLowerCase().includes(needle));
    const chev = phone ? <IconChevron size={14} /> : null;
    return (
      <>
        {phone && all === null && loadError !== null && loadFailed()}
        <input
          class="input"
          name="q"
          placeholder="Find a project"
          aria-label="Find a project"
          autocomplete="off"
          value={q}
          onInput={(e) => setQ((e.target as HTMLInputElement).value)}
        />
        <div class="move-projects">
          {rows.map((p) => (
            <button
              key={p.id}
              type="button"
              class={`move-prow ${project === p.id ? 'is-on' : ''}`}
              aria-pressed={project === p.id}
              disabled={all === null}
              onClick={() => choose(p.id, worker, workspaces)}
            >
              <span class="move-dot" style={{ background: colorHex(p.color) }} />
              <span class="move-name">{projectName(p)}</span>
              {p.id === session.project_id && <span class="move-tag is-current">current</span>}
              {chev}
            </button>
          ))}
          <button
            type="button"
            class={`move-prow is-new ${project === NEW_PROJECT ? 'is-on' : ''}`}
            aria-pressed={project === NEW_PROJECT}
            disabled={all === null}
            onClick={() => choose(NEW_PROJECT, worker, workspaces)}
          >
            <span class="move-plus">+</span>
            <span class="move-name">New project</span>
            {chev}
          </button>
        </div>
      </>
    );
  };

  /** The machine of the pane's head: a plain label with one machine, a menu with several. */
  const machinePill = () => {
    const dot = <span class="move-mdot" />;
    if (offered.length < 2) {
      return (
        <span class="move-machine">
          <span class="move-mpill is-plain">
            <span class={`move-mdot ${offered.find((m) => m.id === worker)?.status === 'offline' ? 'is-off' : ''}`} />
            {machineName(worker)}
          </span>
        </span>
      );
    }
    return (
      <span class="move-machine">
        <button type="button" class="move-mpill" aria-haspopup="menu" aria-expanded={menu} onClick={() => setMenu(!menu)}>
          {dot}
          {machineName(worker)}
          <IconChevronDown size={11} />
        </button>
      </span>
    );
  };
  /** The menu spans the pane under its head row, wherever the pill stands. */
  const machineMenu = () => (
    <div class="move-mmenu" role="menu">
      {offered.map((m) => {
        const n = project && project !== NEW_PROJECT ? ready(workspaces, project, m.id).length : null;
        const sub = m.reason ?? (n === null ? '' : n ? `${n} folder${n > 1 ? 's' : ''}` : 'no folder');
        return (
          <button key={m.id} type="button" role="menuitem" class="move-mrow" disabled={!!m.reason} onClick={() => choose(project!, m.id, workspaces)}>
            <span class={`move-mdot ${m.reason ? 'is-off' : ''}`} />
            <span class="move-mtext">
              <span class="move-mname">
                <span>{m.name}</span>
                {m.id === own && <span class="move-tag is-current">now here</span>}
              </span>
              {sub && <span class="move-msub">{sub}</span>}
            </span>
            {m.id === worker && <IconCheck size={14} />}
          </button>
        );
      })}
    </div>
  );

  const picker = () => (
    <FolderPicker
      key={`${project} ${worker}`}
      app={app}
      worker={worker}
      workerName={machineName(worker)}
      value={typed}
      onChange={(v) => {
        setTyped(v);
        setMissing(false);
      }}
      onPick={setPick}
      onSubmit={() => void move()}
      taken={taken}
      dirs={dirs.current}
      focusOnMount={!phone}
    />
  );
  const folderRow = (p: string, name: string, current: boolean, tag?: string, onPress?: () => void) => (
    <button
      key={p}
      type="button"
      role="radio"
      aria-checked={picked === p}
      class={`move-frow ${picked === p ? 'is-on' : ''}`}
      disabled={current}
      onClick={onPress}
    >
      <span class="move-radio" />
      <span class="move-ftext">
        <span class="move-fname">
          {name}
          {tag && <span class="move-tag">{tag}</span>}
        </span>
        <span class="move-fpath">{homePath(p)}</span>
      </span>
      {current && <span class="move-tag is-current">current</span>}
    </button>
  );
  const another = () => {
    setBrowse(true);
    setTyped('');
    setPick(null);
    setMissing(false);
  };

  /** The folders of the user's projects did not come: nothing is known of what is where. */
  const loadFailed = () => (
    <div class="move-note is-error" role="alert">
      Could not load the folders: {loadError}{' '}
      <button type="button" class="btn btn-small btn-retry-folders" onClick={load}>
        Retry
      </button>
    </div>
  );
  const folderPane = () => {
    if (all === null) return loadError !== null ? loadFailed() : <Loading />;
    if (!project) {
      return (
        <div class="move-placeholder">
          <IconFolder size={18} />
          <span>
            Pick a project on the left.
            <br />
            Its folders on {machineName(worker)} show here.
          </span>
        </div>
      );
    }
    const proj = project === NEW_PROJECT ? undefined : app.project(project);
    const listed = project === NEW_PROJECT ? [] : ready(workspaces, project, worker);
    const elsewhere = !across ? null : sizeError ? (
      <div class="move-note is-error" role="alert">
        Could not count what moves: {sizeError}
      </div>
    ) : (
      <MoveSizeNote to={machineName(worker)} from={machineName(own)} sizes={size} />
    );
    const head = (
      <div class="move-pane-headrow">
        <div class="move-pane-head">
          {project === NEW_PROJECT ? 'New project' : proj ? projectName(proj) : projectLabel(project)} on {machinePill()}
        </div>
        {menu && machineMenu()}
      </div>
    );
    let body;
    if (project === NEW_PROJECT) {
      body = (
        <>
          <div class="move-hint">The new project is named after the folder.</div>
          {elsewhere}
          {picker()}
        </>
      );
    } else if (listed.length) {
      body = (
        <>
          {elsewhere}
          <div class="move-flist" role="radiogroup" aria-label="Folder">
            {listed.map((x) => folderRow(x.path, workspaceName(x), x.id === session.workspace_id, undefined, () => pickFolder(x.path, !x.missing)))}
          </div>
          {browse ? (
            <>
              <div class="move-hint">
                Another folder on {machineName(worker)}: it is added to {projectLabel(project)}.
              </div>
              {picker()}
            </>
          ) : (
            <button type="button" class="move-link" onClick={another}>
              Another folder…
            </button>
          )}
        </>
      );
    } else {
      body = (
        <>
          <div class="move-hint">
            {projectLabel(project)} has no folder on {machineName(worker)} yet. The folder you pick is added to it.
          </div>
          {elsewhere}
          {looking && <Loading />}
          {named && (
            <div class="move-flist" role="radiogroup" aria-label="Folder">
              {folderRow(named.path, lastPart(named.path), false, named.fresh ? 'new folder' : undefined, () => pickFolder(named.path, !named.fresh))}
            </div>
          )}
          {!looking &&
            (named && !browse ? (
              <button type="button" class="move-link" onClick={another}>
                Another folder…
              </button>
            ) : (
              picker()
            ))}
        </>
      );
    }
    return (
      <>
        {head}
        {body}
        {blocked?.off && picked && <div class="move-note">{blocked.note}</div>}
        {/* The named folder's own row already says "new folder" while the picker is folded. */}
        {createFolder && state.ok && !(named?.fresh && !browse && picked === named.path) && (
          <div class="move-note is-warn">
            {picked} is not on {machineName(worker)} yet: Move creates it.
          </div>
        )}
      </>
    );
  };

  /** Back from a failure: in the window, the choice again; of a move to another machine, the
   *  hub's record of it ends first. */
  const back = async () => {
    setBackError(null);
    if (!shown) return setFailure(null);
    lastMove.current = undefined;
    try {
      await app.clearMove(session.id);
      setAnswered(undefined);
    } catch (err) {
      setBackError((err as Error).message);
    }
  };

  const onProjectStep = phone && (step === 'project' || !project);
  const p = app.project(origin.project_id);
  const fromFolder = ownWorkspace ? lastPart(ownWorkspace.path) : '';
  return (
    <div
      class={`modal-scrim ${phone ? 'modal-phone' : ''}`}
      onPointerDown={(e) => (downOnScrim.current = e.target === e.currentTarget)}
      onClick={(e) => downOnScrim.current && e.target === e.currentTarget && !busy && onDone()}
    >
      <section
        ref={box}
        class={`move-dialog ${!phone && (busy || failure || shown) ? 'is-moving' : ''}`}
        role="dialog"
        aria-modal="true"
        aria-label="Move session"
        style={p ? themeVars(colorHex(p.color), app.theme()) : undefined}
      >
        <header class="move-head">
          {phone && !onProjectStep && !busy && !failure && !shown && (
            <button type="button" class="icon-btn move-back" aria-label="Back to projects" onClick={() => setStep('project')}>
              <IconBack size={20} />
            </button>
          )}
          <div class="move-title">
            <div class="title">{session.title ? `Move «${session.title}»` : 'Move session'}</div>
            <div class="move-route">
              <span class="move-k">from</span>
              <span class="move-rv">
                <b>{projectLabel(origin.project_id)}</b>
                {fromFolder && ` › ${fromFolder}`} · <b>{machineName(own)}</b>
              </span>
            </div>
            <div class="move-route">
              <span class="move-k">to</span>
              <span class="move-rv">
                {shown ? (
                  <>
                    {lastPart(shown.path)} · <b>{shown.to_worker}</b>
                  </>
                ) : state.ok ? (
                  <>
                    <b>{chosenName}</b> › {lastPart(picked)}
                    {createFolder && (
                      <>
                        {' '}
                        <span class="move-tag">new folder</span>
                      </>
                    )}{' '}
                    · <b>{machineName(worker)}</b>
                  </>
                ) : (
                  <span class="move-missing">{state.text.charAt(0).toLowerCase() + state.text.slice(1)}</span>
                )}
              </span>
            </div>
          </div>
          {/* No way out while the request runs, so the cross is not shown. */}
          {!busy && (
            <button type="button" class="icon-btn" aria-label="Close" onClick={onDone}>
              <IconCross size={13} />
            </button>
          )}
        </header>
        <div class="move-body">
          {busy ? (
            <MovingView />
          ) : shown ? (
            <>
              <MovingView move={shown} />
              {backError && (
                <div class="move-note is-error" role="alert">
                  {backError}
                </div>
              )}
            </>
          ) : failure ? (
            <MovingView
              error={
                <>
                  {failure.text} {failure.link && <a href={failure.link.href}>{failure.link.label}</a>}
                </>
              }
            />
          ) : phone ? (
            onProjectStep ? (
              <div class="move-left">{projectRows()}</div>
            ) : (
              <div class="move-right">{folderPane()}</div>
            )
          ) : (
            <>
              <div class="move-left">{projectRows()}</div>
              <div class="move-right">{folderPane()}</div>
            </>
          )}
        </div>
        {!busy && (
          <footer class="move-foot">
            {shown && shown.step !== 'failed' ? (
              // The move goes on whether the window stays or not.
              <button type="button" class={`btn ${moved ? 'btn-primary' : 'btn-ghost'} btn-cancel-move`} onClick={onDone}>
                Close
              </button>
            ) : shown || failure ? (
              <>
                <button type="button" class="btn btn-ghost btn-cancel-move" onClick={onDone}>
                  Close
                </button>
                <button type="button" class="btn btn-primary btn-move-back" onClick={() => void back()}>
                  Back
                </button>
              </>
            ) : (
              <>
                {!state.ok && <span class="move-summary">{state.text}</span>}
                <button type="button" class="btn btn-ghost btn-cancel-move" onClick={onDone}>
                  Cancel
                </button>
                {!onProjectStep && (
                  <button
                    type="button"
                    class={`btn btn-primary ${createFolder ? 'btn-create-folder' : 'btn-move'}`}
                    disabled={!state.ok}
                    title={state.ok ? undefined : state.text}
                    onClick={() => void move()}
                  >
                    {createFolder ? 'Create folder and move' : 'Move'}
                  </button>
                )}
              </>
            )}
          </footer>
        )}
      </section>
    </div>
  );
}

/** "Clone a repository" (T45, SPEC §13.1): the URL, the parent folder from the picker (or
 *  typed) and the new folder's name, by default the repository's. The worker clones into
 *  the new folder in the environment of its path; the row shows the clone until it is
 *  ready or failed. */
function CloneRepository({
  app,
  projectId,
  workers,
  onDone,
}: {
  app: AppState;
  projectId: string;
  workers: WorkerInfo[];
  onDone: () => void;
}) {
  const online = workers.filter((w) => w.status === 'online');
  const [worker, setWorker] = useState(online[0]?.id ?? workers[0]?.id ?? '');
  const [url, setUrl] = useState('');
  const [parent, setParent] = useState('');
  // The picker's field.
  const [typed, setTyped] = useState('');
  const form = useRef<HTMLFormElement>(null);
  // `null`: the repository's name, following the URL.
  const [name, setName] = useState<string | null>(null);
  const [branch, setBranch] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<ReturnType<typeof addError> | null>(null);

  useEffect(() => {
    if (!worker && workers[0]) setWorker(online[0]?.id ?? workers[0].id);
  }, [workers]);

  const folder = (name ?? cloneName(url)).trim();
  const path = parent.trim() && folder ? `${parent.trim().replace(/\/+$/, '')}/${folder}` : '';
  const clone = async (e: Event) => {
    e.preventDefault();
    setBusy(true);
    setError(null);
    try {
      await app.api.createWorkspace({
        kind: 'clone',
        project_id: projectId,
        worker_id: worker,
        path,
        url: url.trim(),
        branch: branch.trim() || undefined,
      });
      await app.workspacesChanged(projectId);
      onDone();
    } catch (err) {
      setError(addError(err, app));
    } finally {
      setBusy(false);
    }
  };

  if (workers.length === 0) return <NoWorkers cls="add-workspace clone-repository" onDone={onDone} />;
  return (
    <form ref={form} class="add-workspace clone-repository" onSubmit={clone}>
      <WorkerSelect
        workers={workers}
        value={worker}
        onChange={(id) => {
          // A parent folder is the old worker's: the picker starts over at the new worker's root.
          setWorker(id);
          setTyped('');
          setParent('');
          setError(null);
        }}
      />
      <label class="field">
        <span class="muted small">Repository URL</span>
        <input
          class="input mono"
          name="url"
          placeholder="git@github.com:me/project.git"
          autocomplete="off"
          value={url}
          onInput={(e) => setUrl((e.target as HTMLInputElement).value)}
        />
      </label>
      <FolderPicker
        key={worker}
        app={app}
        worker={worker}
        workerName={workers.find((w) => w.id === worker)?.name ?? worker}
        value={typed}
        onChange={setTyped}
        rootIsFolder
        // The worker's root is the default parent. A path the picker does not read (not
        // absolute) changes nothing.
        onPick={(f) => f.path !== null && f.path !== parent.trim().replace(/\/+$/, '') && setParent(f.path)}
        onSubmit={() => !busy && worker && url.trim() && path && form.current?.requestSubmit()}
      />
      <label class="field">
        <span class="muted small">Parent folder on the worker</span>
        <input
          class="input"
          name="parent"
          placeholder="/Users/me/work"
          value={parent}
          onInput={(e) => {
            setParent((e.target as HTMLInputElement).value);
            setTyped((e.target as HTMLInputElement).value);
          }}
        />
      </label>
      <div class="row clone-fields">
        <label class="field">
          <span class="muted small">Folder name</span>
          <input class="input" name="name" value={folder} onInput={(e) => setName((e.target as HTMLInputElement).value)} />
        </label>
        <label class="field">
          <span class="muted small">Branch (optional)</span>
          <input
            class="input"
            name="branch"
            placeholder="the default branch"
            value={branch}
            onInput={(e) => setBranch((e.target as HTMLInputElement).value)}
          />
        </label>
      </div>
      {path && <div class="muted small mono clone-target">Clones into {path}</div>}
      {error && (
        <div class="error-text">
          {error.text} {error.link && <a href={error.link.href}>{error.link.label}</a>}
        </div>
      )}
      <div class="row">
        <button type="submit" class="btn btn-small btn-primary" disabled={busy || !worker || !url.trim() || !path}>
          Clone
        </button>
        <button type="button" class="btn btn-small" onClick={onDone}>
          Cancel
        </button>
      </div>
    </form>
  );
}

/** "New worktree" of a workspace (T46, SPEC §13.1), under its row: a branch, new (made from
 *  the origin's current commit, or from a branch, tag or commit typed, SPEC 0.265) or existing,
 *  and the folder, by default next to the origin
 *  (`<origin-name>-<branch>`, following the branch until it is edited), with the folder picker
 *  over the origin's worker above the typed field: its list shows the folders next to the new
 *  one, and the form says whether the folder is there already (a worktree needs a new one) or
 *  the worktree makes it. The worker checks the origin is a git repository and the branch is
 *  not checked out elsewhere; the new row shows the worktree until it is added, or why it was
 *  not. */
function NewWorktree({
  app,
  projectId,
  origin,
  onDone,
}: {
  app: AppState;
  projectId: string;
  origin: Workspace;
  onDone: () => void;
}) {
  const [branch, setBranch] = useState('');
  const [isNew, setIsNew] = useState(true);
  const [base, setBase] = useState('');
  // `null`: the hub's default, shown as it will be.
  const [path, setPath] = useState<string | null>(null);
  // The picker's field: `null` follows the folder shown (or, before a branch is typed, the
  // origin's parent folder, so the list shows the folders next to it).
  const [typed, setTyped] = useState<string | null>(null);
  // What the picker read of the field's folder.
  const [picked, setPicked] = useState<PickedFolder | null>(null);
  const form = useRef<HTMLFormElement>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<ReturnType<typeof addError> | null>(null);

  const shown = path ?? worktreePath(origin.path, branch.trim());
  const workerName = app.workerName(origin.worker_id) ?? origin.worker_id;
  const originParent = origin.path.replace(/\/+$/, '').replace(/\/[^/]*$/, '') || '/';
  const pickerValue = typed ?? (shown || (originParent === '/' ? '/' : `${originParent}/`));
  // The picker's answer is about the folder the form would send.
  const target = shown.trim().replace(/\/+$/, '');
  const known = picked && picked.path === target ? picked : null;
  const taken = known?.exists === true;
  const outside = known !== null && !known.inside;
  const create = async (e: Event) => {
    e.preventDefault();
    setBusy(true);
    setError(null);
    try {
      await app.api.createWorkspace({
        kind: 'worktree',
        project_id: projectId,
        worker_id: origin.worker_id,
        origin_workspace_id: origin.id,
        branch: branch.trim(),
        new_branch: isNew,
        base: (isNew && base.trim()) || undefined,
        path: path?.trim() || undefined,
      });
      await app.workspacesChanged(projectId);
      onDone();
    } catch (err) {
      setError(addError(err, app));
    } finally {
      setBusy(false);
    }
  };

  return (
    <form ref={form} class="new-worktree" onSubmit={create}>
      <div class="row clone-fields">
        <label class="field">
          <span class="muted small">Branch</span>
          <input
            class="input mono"
            name="branch"
            placeholder="hqc/fix"
            autocomplete="off"
            value={branch}
            onInput={(e) => setBranch((e.target as HTMLInputElement).value)}
          />
        </label>
        <div class="field worktree-branch-kind" role="radiogroup" aria-label="New or existing branch">
          <label>
            <input type="radio" name="branch-kind" value="new" checked={isNew} onChange={() => setIsNew(true)} />
            New, from the current commit
          </label>
          <label>
            <input type="radio" name="branch-kind" value="existing" checked={!isNew} onChange={() => setIsNew(false)} />
            Existing branch
          </label>
        </div>
      </div>
      {isNew && (
        <label class="field">
          <span class="muted small">New from</span>
          <input
            class="input mono"
            name="base"
            placeholder={`HEAD of ${workspaceName(origin)}: or a branch, origin/main, a tag, a commit`}
            autocomplete="off"
            value={base}
            onInput={(e) => setBase((e.target as HTMLInputElement).value)}
          />
        </label>
      )}
      <FolderPicker
        key={origin.worker_id}
        app={app}
        worker={origin.worker_id}
        workerName={workerName}
        value={pickerValue}
        // The field is never empty, so the picker opens no root of its own.
        onChange={(v, auto) => !auto && setTyped(v)}
        rootIsFolder
        onPick={(f) => {
          setPicked(f);
          // Until the field is touched the folder follows the branch; a path the picker does not
          // read (not absolute) changes nothing.
          if (typed === null || f.path === null || f.path === target) return;
          setPath(f.path);
        }}
        onSubmit={() => !busy && branch.trim() && shown.trim() && !taken && !outside && form.current?.requestSubmit()}
      />
      <label class="field">
        <span class="muted small">Folder on the worker</span>
        <input
          class="input mono"
          name="path"
          placeholder={worktreePath(origin.path, 'branch')}
          value={shown}
          onInput={(e) => {
            const v = (e.target as HTMLInputElement).value;
            setPath(v);
            setTyped(v);
          }}
        />
      </label>
      {taken ? (
        <div class="error-text worktree-folder-note">
          {homePath(target)} is on {workerName} already: a worktree needs a new folder. Type its name after the “/”.
        </div>
      ) : known?.exists === false && known.inside ? (
        <div class="muted small worktree-folder-note">The worktree makes {homePath(target)} on {workerName}.</div>
      ) : null}
      {error && (
        <div class="error-text">
          {error.text} {error.link && <a href={error.link.href}>{error.link.label}</a>}
        </div>
      )}
      <div class="row">
        <button type="submit" class="btn btn-small btn-primary" disabled={busy || !branch.trim() || !shown.trim() || taken || outside}>
          Create worktree
        </button>
        <button type="button" class="btn btn-small" onClick={onDone}>
          Cancel
        </button>
      </div>
    </form>
  );
}

/** The sessions that work in the workspace: not archived, not a worker's service session. */
function liveSessions(app: AppState, workspaceId: string) {
  return [...app.sessions.values()].filter((s) => s.workspace_id === workspaceId && !s.archived && !s.system);
}

/** Removing a workspace with sessions, worktrees, or a folder hqc made (T45, T46, SPEC §13.2).
 *  Its sessions are archived with it (since 0.64); its worktrees are deleted first. For a
 *  folder hqc made the worker says first what the folder would lose — uncommitted changes and
 *  commits that are on no remote branch — then the folder can be deleted with the record, or
 *  only the record removed. A worktree goes with `git worktree remove` and keeps its branch;
 *  uncommitted files the dialog showed are removed with it (`force`). */
function DeleteFolderDialog({
  app,
  workspace: w,
  origin,
  worktrees,
  worker,
  phone,
  onClose,
  onDone,
}: {
  app: AppState;
  workspace: Workspace;
  /** A worktree's origin. */
  origin?: Workspace;
  /** Worktrees of this workspace, which go first. */
  worktrees: Workspace[];
  worker?: string;
  phone?: boolean;
  onClose: () => void;
  onDone: () => void;
}) {
  const [info, setInfo] = useState<WorkspaceInspection | null>(null);
  const [checkError, setCheckError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  // Only a folder hqc made can be deleted; any other loses only its record, as one already
  // gone from the worker (SPEC 0.282).
  const folder = w.created_by_hqc && w.state === 'ready' && !w.missing;
  const sessions = liveSessions(app, w.id);
  const blocked = worktrees.length > 0;

  useEffect(() => {
    if (!folder || blocked) return;
    app.api.inspectWorkspace(w.id).then(setInfo, (e) =>
      setCheckError(
        e instanceof ApiError && e.code === 'worker_offline'
          ? 'Worker offline: the folder can be checked and deleted once it is connected.'
          : `The worker could not check the folder: ${(e as Error).message}`,
      ),
    );
  }, [app, w.id]);

  const run = async (removeFolder: boolean) => {
    setBusy(true);
    setError(null);
    try {
      // The uncommitted files are listed above the button: deleting is confirming them.
      await app.api.deleteWorkspace(w.id, removeFolder, removeFolder && !!info && info.dirty_count > 0, sessions.length > 0);
      onDone();
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setBusy(false);
    }
  };

  const worktree = w.kind === 'worktree';
  const repo = origin ? workspaceName(origin) : 'the repository';
  const commits = (n: number) => `${n} ${n === 1 ? 'commit' : 'commits'}`;
  const more = info ? info.dirty_count - info.dirty.length : 0;
  const clean = info && info.git && info.dirty_count === 0 && info.unpushed.length === 0;
  return (
    <div class={`modal-scrim ${phone ? 'modal-phone' : ''}`} onClick={(e) => e.target === e.currentTarget && onClose()}>
      <section class="confirm-dialog delete-folder" role="dialog" aria-modal="true" aria-label="Delete workspace">
        <header class="confirm-head">
          <div class="confirm-title">
            <div class="title">
              {folder ? 'Delete' : 'Remove'} {workspaceName(w)}?
            </div>
            <div class="sub mono">
              {worker ? `${worker}:` : ''}
              {homePath(w.path)}
            </div>
          </div>
          <button type="button" class="icon-btn" aria-label="Close" onClick={onClose}>
            <IconCross size={13} />
          </button>
        </header>
        <div class="confirm-body">
          <p class="delete-what">
            {w.missing
              ? 'Its folder is already gone from the worker: removing it deletes only the record.'
              : !folder
              ? 'Removing it deletes only the record: the folder on the worker stays.'
              : worktree
                ? `A worktree of ${repo} that hqc made${w.ephemeral ? ' for the session started in it' : ''}.`
                : 'A clone that hqc made.'}
          </p>
          {blocked && (
            <div class="delete-warn delete-worktrees">
              <b>
                {worktrees.length} {worktrees.length === 1 ? 'worktree' : 'worktrees'} of this folder
              </b>
              , delete {worktrees.length === 1 ? 'it' : 'them'} first:
              <ul class="mono">
                {worktrees.map((x) => (
                  <li key={x.id}>{workspaceName(x)}</li>
                ))}
              </ul>
            </div>
          )}
          {!blocked && sessions.length > 0 && (
            <div class="delete-warn delete-sessions">
              <b>
                {sessions.length} {sessions.length === 1 ? 'session works' : 'sessions work'} in this folder
              </b>
              , removing it archives {sessions.length === 1 ? 'it' : 'them'}: the history stays in Archive, but{' '}
              {sessions.length === 1 ? 'it' : 'they'} can’t be reopened without the folder.
              <ul>
                {sessions.map((s) => (
                  <li key={s.id}>
                    {s.title || s.slug}
                    {(s.state === 'running' || s.state === 'waiting' || s.state === 'queued' || processBusyAfterTurn(s)) && (
                      <span class="muted"> — running, will be stopped</span>
                    )}
                  </li>
                ))}
              </ul>
            </div>
          )}
          {folder && !blocked && !info && !checkError && <p class="muted">Checking the folder on the worker…</p>}
          {checkError && <p class="error-text">{checkError}</p>}
          {info && !info.git && <p class="delete-warn">Not a git repository: Delete folder deletes everything in it.</p>}
          {clean && <p class="delete-clean">Nothing is lost: no uncommitted changes, and every commit is pushed.</p>}
          {info && info.unpushed.length > 0 && (
            <div class="delete-warn delete-unpushed">
              {info.unpushed.length === 1 ? (
                <>
                  <b>{commits(info.unpushed[0].commits)} not pushed</b> on{' '}
                  <span class="mono">{info.unpushed[0].branch}</span>.{' '}
                </>
              ) : (
                <b>Commits not pushed. </b>
              )}
              {worktree
                ? `Delete folder keeps ${info.unpushed.length === 1 && info.unpushed[0].commits === 1 ? 'it' : 'them'}: the branch stays in ${repo}, only the folder is removed.`
                : `Delete folder deletes ${info.unpushed.length === 1 && info.unpushed[0].commits === 1 ? 'it' : 'them'} with the folder.`}
              {info.unpushed.length > 1 && (
                <ul>
                  {info.unpushed.map((u) => (
                    <li key={u.branch}>
                      <span class="mono">{u.branch}</span> — {commits(u.commits)}
                    </li>
                  ))}
                </ul>
              )}
            </div>
          )}
          {info && info.dirty_count > 0 && (
            <div class="delete-warn delete-dirty">
              <b>Uncommitted changes ({info.dirty_count})</b>, Delete folder discards them:
              <ul class="mono">
                {info.dirty.map((f) => (
                  <li key={f}>{f}</li>
                ))}
              </ul>
              {more > 0 && <div class="muted small">and {more} more</div>}
            </div>
          )}
          {error && <div class="error-text">{error}</div>}
        </div>
        <footer class="confirm-foot">
          <button type="button" class="btn" onClick={onClose}>
            Cancel
          </button>
          {folder ? (
            <>
              <button type="button" class="btn btn-remove-record" disabled={busy || blocked} onClick={() => run(false)}>
                Remove from project only
              </button>
              <button type="button" class="btn btn-danger-fill btn-delete-folder" disabled={busy || blocked || !info} onClick={() => run(true)}>
                Delete folder
              </button>
            </>
          ) : (
            <button type="button" class="btn btn-danger-fill btn-remove-record" disabled={busy || blocked} onClick={() => run(false)}>
              Remove from project
            </button>
          )}
        </footer>
      </section>
    </div>
  );
}
