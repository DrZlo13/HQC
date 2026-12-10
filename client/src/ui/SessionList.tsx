import { useEffect, useLayoutEffect, useRef, useState } from 'preact/hooks';
import { ApiError } from '../api';
import type { AppState } from '../app';
import { keyMatches } from '../keys';
import { goUp, onBack } from '../nav';
import { MAX_SECTIONS, type ListMode, type Project, type SessionInfo } from '../proto';
import { colorHex } from '../theme';
import { useSubscription } from './hooks';
import { HomeCards } from './LiveCard';
import { PhoneTile, projectName } from './Appearance';
import { ArchiveList } from './Archive';
import { ContextMenu, type MenuEntry } from './ContextMenu';
import {
  IconArchive,
  IconBack,
  IconCheck,
  IconChevronDown,
  IconChevronUp,
  IconFolder,
  IconCode,
  IconGrip,
  IconMore,
  IconMove,
  IconOpenNew,
  IconPause,
  IconPlay,
  IconPlus,
  IconRename,
  IconReorder,
  IconRestart,
  IconRestore,
  IconRoom,
  IconSearch,
  IconSettings,
  IconStar,
  IconStarOff,
  IconGlobe,
  IconTrash,
  IconBell,
  IconBellOff,
  IconUnread,
} from './icons';
import { ROOM_MODE_LABELS, UNPUBLISH_SESSION, agentsLabel, formatWhen, homePath } from './labels';
import { newSessionWhere } from './NewSession';
import { MoveSession, confirmDeleteProject } from './ProjectSettings';
import { RequestsLink } from './requests';
import {
  LIST_MODES,
  SECTION_TOKEN,
  bucketOf,
  canPause,
  collapsedSections,
  countsUnread,
  groupSessions,
  isSectionToken,
  keepCollapsed,
  moveSectionBy,
  moveTo,
  orderInSection,
  renameByPrompt,
  reorderTokens,
  restartableSession,
  runningLabel,
  sectionMark,
  sectionOf,
  seenAt,
  stepOrder,
  splitSections,
  subLabel,
  titleOf,
  tokensToOrder,
  type SectionBlock,
  type SessionGroup,
} from './sessions';

/** "+ project": asks for the name, then opens the new project's settings — a new project
 *  has no workspaces yet, and that is the first thing to add. */
export async function newProject(app: AppState, onError: (m: string) => void): Promise<void> {
  const name = prompt('Project name', '');
  if (!name?.trim()) return;
  try {
    const p = await app.createProject(name.trim());
    location.hash = `#/p/${p.id}/settings`;
  } catch (e) {
    onError((e as Error).message);
  }
}

/** A press this long on a phone row opens its menu (MList2). */
const LONG_PRESS_MS = 450;

/** A desktop row's buttons, archive then favorites: how far past the column's right edge they
 *  stand (past the width grip, which reaches 9 px over the edge) and a button's size, px. */
const ROW_BUTTON_SIZE = 30;
const ROW_BUTTONS_GAP = 12;
/** The buttons stay this long after the mouse leaves the row or them: the way from the row to
 *  them crosses the column's edge. */
const ROW_BUTTONS_LEAVE_MS = 300;

/** The session column's width when dragged by its right edge, px; ←/→ on the edge step it. */
export const LIST_WIDTH_MIN = 240;
export const LIST_WIDTH_MAX = 560;
export const LIST_WIDTH_STEP = 16;

export function clampListWidth(w: number): number {
  return Math.round(Math.min(LIST_WIDTH_MAX, Math.max(LIST_WIDTH_MIN, w)));
}

/** The pointer resting this long on a link starts loading what it opens (SPEC §6). */
const PREFETCH_MS = 60;
let prefetchTimer: ReturnType<typeof setTimeout> | undefined;

/** Handlers for a link to a chat: `load` runs once the mouse has rested on it for
 *  `PREFETCH_MS`, or at once on a press. One mouse rests on one link: one timer. A touch
 *  loads nothing: on a phone it may start a scroll. */
export function prefetchOn(load: () => void) {
  return {
    onPointerEnter: (e: PointerEvent) => {
      if (e.pointerType !== 'mouse') return;
      clearTimeout(prefetchTimer);
      prefetchTimer = setTimeout(load, PREFETCH_MS);
    },
    onPointerLeave: (e: PointerEvent) => {
      if (e.pointerType === 'mouse') clearTimeout(prefetchTimer);
    },
    onPointerDown: (e: PointerEvent) => {
      if (e.pointerType !== 'mouse') return;
      clearTimeout(prefetchTimer);
      load();
    },
  };
}

/** Adds the session to the user's favorites or takes it out; a refusal goes to the list's
 *  notice. */
function toggleFavorite(app: AppState, s: SessionInfo): void {
  app.setSessionFavorite(s.id, !s.favorite_at).catch((e: Error) => app.setListNotice(`Favorites not saved: ${e.message}`));
}

/** Mutes the session or not; a refusal goes to the list's notice. */
function toggleMute(app: AppState, s: SessionInfo): void {
  app.setSessionMute(s.id, !s.muted_at).catch((e: Error) => app.setListNotice(`Mute not saved: ${e.message}`));
}

/** Reads the session's events without opening it; a refusal goes to the list's notice. */
function markRead(app: AppState, s: SessionInfo): void {
  app.api
    .readCursor(s.id, s.last_seq)
    .then(() => app.markRead(s.id, s.last_seq))
    .catch((e: Error) => app.setListNotice(`Not marked as read: ${e.message}`));
}

/** Makes the session's last unread event unread again; a refusal goes to the list's notice. */
function markUnread(app: AppState, s: SessionInfo): void {
  app.markSessionUnread(s.id).catch((e: Error) =>
    app.setListNotice(e instanceof ApiError && e.code === 'nothing_unread' ? `Nothing to mark unread: ${e.message}` : `Not marked unread: ${e.message}`),
  );
}

/** Restarts the session's agent process; a refusal goes to the list's notice. */
function restart(app: AppState, s: SessionInfo): void {
  app.api.restartSession(s.id).catch((e: Error) => app.setListNotice(`Not restarted: ${e.message}`));
}

/** Pauses the session; a refusal goes to the list's notice. */
function pause(app: AppState, s: SessionInfo): void {
  app.api.pauseSession(s.id).catch((e: Error) => app.setListNotice(`Not paused: ${e.message}`));
}

/** Resumes a paused session; a refusal goes to the list's notice. */
function resume(app: AppState, s: SessionInfo): void {
  app.api.resumeSession(s.id).catch((e: Error) => app.setListNotice(`Not resumed: ${e.message}`));
}

/** The `dataTransfer` type of a desktop row dragged onto a project of the bar; its data is the
 *  session's id. */
export const SESSION_DRAG = 'application/x-hqc-session';

/** The row being dragged, until its drag ends: a tile under it reads its project, as the data
 *  is not readable before the drop. */
let dragged: { id: string; project_id: string } | null = null;
export function draggedSession(): { id: string; project_id: string } | null {
  return dragged;
}

/** A session dropped on a project of the bar moves there: into that project's one ready folder
 *  on the session's worker, or, with none or several, by "Move to project…" over the list with
 *  that project chosen. Dropped on its own project, nothing; a refusal goes to the list's
 *  notice. */
export async function dropSession(app: AppState, id: string, projectId: string): Promise<void> {
  const s = app.sessions.get(id);
  if (!s || s.project_id === projectId) return;
  try {
    const folders = await app.loadWorkspaces(projectId);
    const here = folders.filter((w) => w.worker_id === s.worker_id && (w.state ?? 'ready') === 'ready');
    if (here.length === 1) await app.moveSession(id, { path: here[0].path, project: projectId });
    else app.setMoving({ session: id, project: projectId });
  } catch (e) {
    app.setListNotice(`Not moved «${titleOf(s)}»: ${(e as Error).message}`);
  }
}

/** Deletes a session; the one open goes back to its project. */
function remove(app: AppState, s: SessionInfo, current?: string): void {
  app.deleteSession(s.id).then(
    () => {
      if (s.id === current) goUp(`#/p/${s.project_id}`);
    },
    (e: Error) => app.setListNotice(`Not deleted: ${e.message}`),
  );
}

/** The sessions of the current project (SPEC §1: projects, in projects sessions), T26: a
 *  column next to the project rail on a desktop, a phone's project screen (`#/p/<id>`; its
 *  first screen is `PhoneHome`). T50: the delayed archive with Undo, State / Recent / Custom
 *  and Reorder, archive mode. A row's actions are its menu (a right click; a long press on a
 *  phone); the header is one row (on a phone after "‹" back to the projects) and the favorites
 *  are a group of the list, scrolling with it; on a desktop the row under the mouse has round
 *  archive and favorites buttons past the column's edge, the workers are one line at the bottom
 *  and the column's right edge sets its width. */
export function SessionList({
  app,
  current,
  phone,
  requests,
}: {
  app: AppState;
  current?: string;
  phone?: boolean;
  /** The "Requests" screen is open (T37). */
  requests?: boolean;
}) {
  useSubscription((fn) => app.onChange(fn), [app]);
  const project = app.currentProject();
  useEffect(() => {
    if (project && !app.workspaces.has(project.id)) app.loadWorkspaces(project.id).catch(() => {});
    if (project && !app.orderLoaded(project.id)) void app.loadOrder(project.id);
  }, [app, project?.id]);
  if (project && app.archiveMode) return <ArchiveList app={app} project={project} current={current} phone={phone} />;
  return <LiveList app={app} current={current} phone={phone} requests={requests} />;
}

function LiveList({ app, current, phone, requests }: { app: AppState; current?: string; phone?: boolean; requests?: boolean }) {
  // Reorder mode: the order being arranged, the sections' heads among the sessions
  // (`reorderTokens`); Done stores it, Cancel drops it.
  const [reorder, setReorder] = useState<string[] | null>(null);
  // A row's menu (a right click; a long press on a phone): the session, where it was opened,
  // which step it shows (the delete confirmation, the sections to move to), and for a long press
  // the node its finger is still down on.
  const [menu, setMenu] = useState<{ id: string; x: number; y: number; step?: 'delete' | 'section'; held?: Element } | null>(null);
  // A section head's menu: the section and where it was opened.
  const [sectionMenu, setSectionMenu] = useState<{ id: string; x: number; y: number } | null>(null);
  // The sections collapsed on this device.
  const [collapsed, setCollapsed] = useState(collapsedSections);
  const toggleSection = (id: string) => {
    const next = new Set(collapsed);
    if (!next.delete(id)) next.add(id);
    keepCollapsed(next);
    setCollapsed(next);
  };
  // The archive and favorites buttons of the row the mouse is on (desktop), past the column's
  // edge: the row's session and element.
  const [rowHover, setRowHover] = useState<{ id: string; row: HTMLElement } | null>(null);
  const leaveTimer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  const rowButtons = useRef<HTMLDivElement>(null);
  const project = app.currentProject();
  const pid = project?.id;
  const archivedCount = app.archivedSessions().length;
  const mode = app.listMode();
  // The project's new session open in the main column: on top of the list, in place of the
  // session its first message created until that session's chat replaces it.
  const draft = app.newSession?.projectId === pid ? app.newSession : null;
  const newSession = () => {
    if (pid) location.hash = `#/p/${pid}/new`;
  };
  const newRoom = () => {
    if (pid) location.hash = `#/p/${pid}/new-room`;
  };

  useEffect(() => setReorder(null), [pid]);
  useEffect(() => () => clearTimeout(leaveTimer.current), []);
  // "Move to project…" is open over this list only: left (the archive, a phone's projects, the
  // search page), it does not come back with the list. Nothing shows it meanwhile, so no change
  // is announced.
  useEffect(
    () => () => {
      app.moving = null;
    },
    [app],
  );
  const now = Date.now();
  // The project's favorites above its groups.
  const favorites = reorder ? [] : app.favoriteSessions(pid);
  const sections = app.sections(pid);
  let groups: SessionGroup[] = [];
  let blocks: SectionBlock[] = [];
  // Reorder's rows: a session, or a section's head by its token.
  const reorderRows = (reorder ?? []).filter((t) => (isSectionToken(t) ? true : !!app.sessions.get(t) && !app.sessions.get(t)!.archived));
  if (!reorder) {
    // A favorite is listed once, in the Favorites group; Reorder still holds every session.
    const list = app.sortedSessions().filter((s) => !s.favorite_at && s.id !== draft?.started);
    const placed = (pid && app.orders.get(pid)?.session_ids) || [];
    // The sessions in no section first, as the mode groups them; then each section, the mode
    // ordering its sessions without its group heads.
    const split = splitSections(list, sections);
    groups = groupSessions(split.loose, mode, now, placed);
    blocks = split.blocks.map((b) => ({ section: b.section, items: orderInSection(b.items, mode, now, placed) }));
  }
  // The keys of the previous and the next session open the row above or below the current one, in
  // the order the list shows them: the draft, the favorites, the groups. With no current row, the
  // last or the first; past either end, and in Reorder, nothing. The key of Archive session
  // archives the open session when it has a row here, as the row's menu does, with the Undo of
  // this list; where the list is not shown it does nothing. The press reads the rows of the
  // latest render; a key a field or a menu has taken is theirs.
  const stepRows = useRef<{ links: string[]; at: number }>({ links: [], at: -1 });
  // What the last step stepped through and opened: opening a session moves its row, so the next
  // press steps on through the same order (`stepOrder`).
  const stepped = useRef<{ links: string[]; to: string } | null>(null);
  {
    const links = reorder
      ? []
      : [
          ...(draft ? [`#/p/${draft.projectId}/new`] : []),
          ...favorites.map((s) => `#/s/${s.id}`),
          ...groups.flatMap((g) => g.items.map((s) => `#/s/${s.id}`)),
          ...blocks.flatMap((b) => (collapsed.has(b.section.id) ? [] : b.items.map((s) => `#/s/${s.id}`))),
        ];
    // The draft row is the current one while the open session is not in the rows.
    let at = current ? links.indexOf(`#/s/${current}`) : -1;
    if (at < 0 && draft) at = 0;
    stepRows.current = { links, at: at < 0 ? -1 : at };
  }
  useEffect(() => {
    const key = (e: KeyboardEvent) => {
      if (e.isComposing || e.defaultPrevented) return;
      const { links, at } = stepRows.current;
      if (keyMatches(app.keyFor('archiveSession'), e)) {
        e.preventDefault();
        const s = at >= 0 && links[at].startsWith('#/s/') ? app.sessions.get(links[at].slice('#/s/'.length)) : undefined;
        if (s) app.archiveLater(s);
        return;
      }
      const step = keyMatches(app.keyFor('previousSession'), e) ? -1 : keyMatches(app.keyFor('nextSession'), e) ? 1 : 0;
      if (!step) return;
      e.preventDefault();
      const here = at >= 0 ? links[at] : undefined;
      const order = stepOrder(stepped.current, links, here);
      const i = here === undefined ? -1 : order.indexOf(here);
      const to = order[i < 0 ? (step < 0 ? order.length - 1 : 0) : i + step];
      stepped.current = to ? { links: order, to } : null;
      if (to) location.hash = to;
    };
    addEventListener('keydown', key);
    return () => removeEventListener('keydown', key);
  }, [app]);
  // The phone's head says "offline" (a desktop's workers line does); not before the first list
  // and the socket's first connect.
  const conn = app.offline ? 'offline' : '';

  const startReorder = () => {
    // The order sent must hold every live session: the waiting archive goes first.
    app.commitArchive();
    setRowHover(null);
    setReorder(reorderTokens(app.orderedSessions(), app.sections(pid)));
  };
  // The archive should list the session archived a moment ago: it goes to the hub now.
  const openArchive = () => {
    app.commitArchive();
    app.setArchiveMode(true);
  };
  const doneReorder = () => {
    if (pid && reorder) {
      const o = tokensToOrder(reorder, app.sections(pid));
      void app.saveOrder(pid, o.session_ids, app.sections(pid).length ? o.sections : undefined);
    }
    setReorder(null);
  };
  // The row's buttons go a moment after the mouse leaves the row or them, unless it comes onto
  // the other meanwhile.
  const keepRowButtons = () => clearTimeout(leaveTimer.current);
  const leaveRowButtons = () => {
    clearTimeout(leaveTimer.current);
    leaveTimer.current = setTimeout(() => setRowHover(null), ROW_BUTTONS_LEAVE_MS);
  };
  const hideRowButtons = () => {
    clearTimeout(leaveTimer.current);
    setRowHover(null);
  };
  // Where a desktop row's buttons go: right of the column.
  const colRight = (row: HTMLElement) => (row.closest('.sessions') ?? row).getBoundingClientRect().right;
  // A desktop row under the mouse shows its buttons.
  const hoverOn = (id: string) => ({
    onPointerEnter: (e: PointerEvent) => {
      if (e.pointerType !== 'mouse') return;
      clearTimeout(leaveTimer.current);
      setRowHover({ id, row: e.currentTarget as HTMLElement });
    },
    onPointerLeave: (e: PointerEvent) => {
      if (e.pointerType === 'mouse') leaveRowButtons();
    },
  });
  // The buttons stand where their row is now: a row that moved under a still mouse
  // (Running → Idle) takes them along, and a row that left the list (another group, archived)
  // takes them away.
  useLayoutEffect(() => {
    const b = rowButtons.current;
    if (!rowHover || !b) return;
    const { row } = rowHover;
    if (!row.isConnected) {
      hideRowButtons();
      return;
    }
    const r = row.getBoundingClientRect();
    b.style.left = `${colRight(row) + ROW_BUTTONS_GAP}px`;
    b.style.top = `${r.top + r.height / 2 - ROW_BUTTON_SIZE / 2}px`;
  });
  const openMenu = (id: string, x: number, y: number, held?: Element) => {
    hideRowButtons();
    setMenu({ id, x, y, held });
  };

  // Dragging by the handle (pointer events: mouse and finger alike), ↑/↓ on a focused one.
  const drag = useRef<{ id: string; y: number; h: number; base: string[] } | null>(null);
  const [dragId, setDragId] = useState<string | null>(null);
  const focusGrip = useRef<string | null>(null);
  const scroll = useRef<HTMLDivElement>(null);
  // Another project's list opens at its top, its favorites first: on a desktop the column is not
  // mounted again, and the scroll the previous project left would hide them.
  useLayoutEffect(() => {
    if (scroll.current) scroll.current.scrollTop = 0;
  }, [pid]);
  useLayoutEffect(() => {
    const id = focusGrip.current;
    if (!id) return;
    focusGrip.current = null;
    const el = scroll.current?.querySelector<HTMLElement>(`[data-grip="${id}"]`);
    if (el && el.ownerDocument.activeElement !== el) el.focus();
  }, [reorder]);
  const endDrag = () => {
    if (!drag.current) return;
    drag.current = null;
    setDragId(null);
  };
  const grip = (id: string) => ({
    onPointerDown: (e: PointerEvent) => {
      if (!reorder) return;
      const el = e.currentTarget as HTMLElement;
      el.setPointerCapture?.(e.pointerId);
      const h = el.closest('li')?.getBoundingClientRect().height || 0;
      drag.current = { id, y: e.clientY, h: h ? h + 2 : 64, base: reorder };
      e.preventDefault();
      setDragId(id);
    },
    onPointerMove: (e: PointerEvent) => {
      const d = drag.current;
      if (!d) return;
      e.preventDefault();
      const steps = Math.round((e.clientY - d.y) / d.h);
      setReorder(isSectionToken(d.id) ? moveSectionBy(d.base, d.id, steps) : moveTo(d.base, d.id, d.base.indexOf(d.id) + steps));
    },
    onPointerUp: endDrag,
    onPointerCancel: endDrag,
    onLostPointerCapture: endDrag,
    onKeyDown: (e: KeyboardEvent) => {
      const dir = e.key === 'ArrowUp' ? -1 : e.key === 'ArrowDown' ? 1 : 0;
      if (!dir || !reorder) return;
      e.preventDefault();
      focusGrip.current = id;
      setReorder(isSectionToken(id) ? moveSectionBy(reorder, id, dir) : moveTo(reorder, id, reorder.indexOf(id) + dir));
    },
  });

  const order = reorder && (
    <div class="reorder-bar" role="group" aria-label="Reorder">
      <span class="reorder-icon">
        <IconReorder />
      </span>
      <span class="reorder-title">Reorder</span>
      <button type="button" class="btn btn-small btn-ghost btn-reorder-cancel" onClick={() => setReorder(null)}>
        Cancel
      </button>
      <button type="button" class="btn btn-small btn-primary btn-reorder-done" onClick={doneReorder}>
        Done
      </button>
    </div>
  );
  const pending = app.pendingArchive;
  const toast = pending && (
    <div class="toast toast-archive" role="status">
      <IconArchive />
      <span class="toast-text">Archived «{pending.title}»</span>
      <button type="button" class="btn-link btn-undo" onClick={() => app.undoArchive()}>
        Undo
      </button>
    </div>
  );
  const row = (s: SessionInfo) => (
    <SessionRow
      key={s.id}
      s={s}
      current={s.id === current}
      draft={app.draft(s.id) !== ''}
      phone={phone}
      // A desktop row has no time: its group says how old it is.
      when={phone && mode === 'recent' && !reorder ? formatWhen(seenAt(s), now) : undefined}
      compact={app.lookName() === 'compact'}
      grip={reorder ? grip(s.id) : undefined}
      dragging={dragId === s.id}
      menuOpen={menu?.id === s.id}
      hover={phone || reorder ? undefined : hoverOn(s.id)}
      // A desktop row is dragged onto a project of the bar to move it there; its buttons go.
      // A room has no folder to move; its row stays where it is.
      onDragStart={phone || reorder || s.room_mode ? undefined : hideRowButtons}
      room={roomTip(app, s)}
      onPrefetch={() => app.prefetchChat(s.id)}
      onMenu={(x, y, held) => openMenu(s.id, x, y, held)}
    />
  );
  // A group of the list, the first but for a new session's Draft, scrolling with the others: a
  // block of its own scroll hid the favorites past its fold, a session that needs the user among
  // them.
  const favoriteGroup = favorites.length > 0 && (
    <div class="session-group group-favorites">
      <div class="group-head">
        <span class="group-label">Favorites</span>
        <span class="group-count">{favorites.length}</span>
      </div>
      <ul class="session-list">{favorites.map(row)}</ul>
    </div>
  );
  const menuFor = menu && app.sessions.get(menu.id);
  // Not for a row that went meanwhile (archived here or elsewhere), nor while a menu is open; a
  // menu whose session was deleted elsewhere is not shown and does not keep the buttons away.
  const hovered = rowHover && app.sessions.get(rowHover.id);
  const buttonsFor = hovered && !hovered.archived && hovered.id !== app.pendingArchive?.id && !menuFor && !reorder ? hovered : undefined;
  const moving = app.moving;
  const moveFor = moving && app.sessions.get(moving.session);

  return (
    <section class={`sessions ${phone ? 'sessions-phone' : ''} ${reorder ? 'is-reordering' : ''}`}>
      {/* One row: on a phone "‹" back to the projects, then the project's name, the search (its
          own page), the project's menu (the order and a new room in it) and a new session. */}
      <header class="side-head">
        {phone && (
          <a class="icon-btn btn-back" href="#/" aria-label="Back to projects" onClick={(e) => onBack(e, '#/')}>
            <IconBack size={20} />
          </a>
        )}
        <h2 class="project-title" title={project ? projectName(project) : undefined}>
          {project ? projectName(project) : 'HQC'}
        </h2>
        <a class="icon-btn btn-search" href="#/search" aria-label="Search sessions and messages" title="Search">
          <IconSearch />
        </a>
        {project && (
          <ProjectMenu
            app={app}
            project={project}
            phone={phone}
            mode={mode}
            reordering={!!reorder}
            onReorder={startReorder}
            onNewRoom={newRoom}
          />
        )}
        <button
          type="button"
          class="btn btn-primary btn-new-session"
          aria-label="New session"
          title="New session"
          disabled={!pid || !app.me}
          onClick={newSession}
        >
          <IconPlus size={14} />
        </button>
      </header>
      {phone && (app.error || conn) && <div class="m-head-state">{app.error ? 'Hub unavailable' : 'offline'}</div>}
      {reorder && <div class="side-tools">{order}</div>}
      {app.error && <div class="notice">Hub unavailable: {app.error}</div>}
      {app.listNotice && (
        <div class="notice" role="alert" onClick={() => app.setListNotice(null)}>
          {app.listNotice}
        </div>
      )}
      {moveFor && (
        // A drop on another project opens the window anew with that project.
        <MoveSession
          key={`${moveFor.id} ${moving?.project ?? ''}`}
          app={app}
          session={moveFor}
          project={moving?.project}
          onDone={() => app.setMoving(null)}
        />
      )}
      <div
        class="session-scroll"
        ref={scroll}
        onScroll={rowHover ? hideRowButtons : undefined}
      >
        {/* The new session first, its current row in sight above however many favorites. */}
        {draft && !reorder && <DraftRow app={app} />}
        {/* The user's live cards, whichever project's list this is: on a desktop only. */}
        {!phone && !reorder && <HomeCards app={app} />}
        {favoriteGroup}
        {groups.map((g) => (
          <div key={g.id} class={`session-group group-${g.id}`}>
            <div class="group-head">
              <span class="group-label">{g.label}</span>
              {!g.plain && <span class="group-count">{g.items.length}</span>}
            </div>
            <ul class="session-list">{g.items.map(row)}</ul>
          </div>
        ))}
        {blocks.map((b) => {
          const closed = collapsed.has(b.section.id);
          const mark = closed ? sectionMark(b.items) : undefined;
          return (
            <div key={b.section.id} class={`session-group session-section ${closed ? 'is-collapsed' : ''}`}>
              <SectionHead
                name={b.section.name}
                count={b.items.length}
                closed={closed}
                mark={mark}
                menuOpen={sectionMenu?.id === b.section.id}
                onToggle={() => toggleSection(b.section.id)}
                onMenu={(x, y) => {
                  hideRowButtons();
                  setSectionMenu({ id: b.section.id, x, y });
                }}
              />
              {!closed && (b.items.length ? <ul class="session-list">{b.items.map(row)}</ul> : <p class="section-empty">No sessions</p>)}
            </div>
          );
        })}
        {reorder && reorderRows.length > 0 && (
          <div class="session-group group-reorder">
            <div class="group-head">
              <span class="group-label">Drag to reorder</span>
            </div>
            <ul class="session-list">
              {reorderRows.map((t) => {
                if (!isSectionToken(t)) return row(app.sessions.get(t)!);
                const name = sections.find((x) => SECTION_TOKEN + x.id === t)?.name ?? '';
                return (
                  <li key={t} class={`session-item section-item ${dragId === t ? 'is-dragging' : ''}`}>
                    {!phone && <SectionGrip token={t} name={name} grip={grip(t)} />}
                    <div class="section-row">
                      <IconFolder size={14} />
                      <span class="group-label">{name}</span>
                    </div>
                    {phone && <SectionGrip token={t} name={name} grip={grip(t)} />}
                  </li>
                );
              })}
            </ul>
          </div>
        )}
        {app.me && groups.length === 0 && blocks.length === 0 && reorderRows.length === 0 && !draft && !favorites.some((s) => s.project_id === pid) && (
          <div class="empty">No sessions yet</div>
        )}
        {phone && (groups.length > 0 || blocks.length > 0 || reorderRows.length > 0 || favorites.length > 0) && (
          <p class="list-hint">
            {reorder
              ? 'Drag the handle on the right. Done saves the order and switches to Custom.'
              : 'Press and hold a session to archive, rename or delete it.'}
          </p>
        )}
        {!phone && toast}
        {project && archivedCount > 0 && !reorder && (
          <div class="list-foot">
            <button type="button" class="btn-link btn-archive-open" onClick={openArchive}>
              <IconArchive />
              Archive
              <span class="archive-count">{archivedCount}</span>
            </button>
          </div>
        )}
      </div>
      {!phone && <RequestsLink app={app} current={requests} />}
      {!phone && <WorkersLine app={app} current={current} />}
      {phone && toast}
      {menu && menuFor && (
        <ContextMenu
          x={menu.x}
          y={menu.y}
          label={`Session «${titleOf(menuFor)}»`}
          items={sessionMenu(app, menuFor, menuFor.id === current, {
            onMove: () => app.setMoving({ session: menuFor.id }),
            onAskSection: () => setMenu({ ...menu, step: 'section' }),
            onAskDelete: () => setMenu({ ...menu, step: 'delete' }),
          })}
          backdrop={phone}
          held={menu.held}
          onClose={() => setMenu(null)}
        >
          {/* One child or none: any child is a step in place of the items. */}
          {menu.step === 'section' && pid ? (
            <MoveToSection app={app} projectId={pid} session={menuFor} onDone={() => setMenu(null)} />
          ) : menu.step === 'delete' ? (
            <>
              <p class="menu-note">
                Delete this session forever? Messages and history go too. Files on disk stay. {UNPUBLISH_SESSION}
              </p>
              <button
                type="button"
                role="menuitem"
                class="menu-item menu-danger btn-confirm-delete"
                onClick={() => {
                  setMenu(null);
                  remove(app, menuFor, current);
                }}
              >
                <IconTrash />
                <span class="menu-label">Delete forever</span>
              </button>
              {/* The focus is on Cancel: Enter right after "Delete…" deletes nothing. */}
              <button type="button" role="menuitem" class="menu-item btn-cancel-delete" data-focus onClick={() => setMenu(null)}>
                <span class="menu-label">Cancel</span>
              </button>
            </>
          ) : undefined}
        </ContextMenu>
      )}
      {sectionMenu && pid && sections.some((x) => x.id === sectionMenu.id) && (
        <SectionMenu app={app} projectId={pid} id={sectionMenu.id} at={sectionMenu} phone={phone} onClose={() => setSectionMenu(null)} />
      )}
      {buttonsFor && (
        <div ref={rowButtons} class="row-buttons" onPointerEnter={keepRowButtons} onPointerLeave={leaveRowButtons}>
          <button
            type="button"
            class="row-btn btn-row-archive"
            aria-label={`Archive «${titleOf(buttonsFor)}»`}
            title="Archive"
            onClick={() => {
              hideRowButtons();
              app.archiveLater(buttonsFor);
            }}
          >
            <IconArchive />
          </button>
          <button
            type="button"
            class={`row-btn btn-row-favorite ${buttonsFor.favorite_at ? 'is-on' : ''}`}
            aria-label={`${buttonsFor.favorite_at ? 'Remove from' : 'Add to'} favorites «${titleOf(buttonsFor)}»`}
            title={buttonsFor.favorite_at ? 'Remove from favorites' : 'Add to favorites'}
            onClick={() => {
              // The row moves between the Favorites group and its own group: its buttons go.
              hideRowButtons();
              toggleFavorite(app, buttonsFor);
            }}
          >
            <IconStar />
          </button>
        </div>
      )}
    </section>
  );
}

/** What a room's row says of it, in the tooltip of its icon: "Room · Conversation · Opus,
 *  Sonnet" (the names of its agents); undefined for a session. */
export function roomTip(app: AppState, s: SessionInfo): string | undefined {
  if (!s.room_mode) return undefined;
  const names = app.roomMembers(s.id).map((m) => m.title || m.slug);
  return ['Room', ROOM_MODE_LABELS[s.room_mode], ...(names.length ? [names.join(', ')] : [])].join(' · ');
}

/** A session's menu, the same on a desktop row and a phone row: Open in new tab, favorites,
 *  Mark as read (with unread events) or Mark as unread (with none, and not for the chat open
 *  now, which is on screen and whose next event would read it again), Mute or Unmute, then Rename, Move to project… (not for a room) and Move to section… (a step of its own), then Restart session (`restartableSession`),
 *  Pause session while the agent works (`canPause`, as in the chat's header) or Resume session for
 *  a paused one, Archive and Delete… (a step of its own). A folder's rules are in the chat's
 *  "More". */
function sessionMenu(
  app: AppState,
  s: SessionInfo,
  open: boolean,
  on: { onMove: () => void; onAskSection: () => void; onAskDelete: () => void },
): MenuEntry[] {
  return [
    { label: 'Open in new tab', icon: <IconOpenNew />, cls: 'btn-open-tab', href: `#/s/${s.id}`, newTab: true },
    {
      label: s.favorite_at ? 'Remove from favorites' : 'Add to favorites',
      icon: s.favorite_at ? <IconStarOff /> : <IconStar />,
      cls: 'btn-favorite',
      onSelect: () => toggleFavorite(app, s),
    },
    ...(s.unread > 0
      ? [{ label: 'Mark as read', icon: <IconCheck />, cls: 'btn-mark-read', onSelect: () => markRead(app, s) }]
      : open
        ? []
        : [{ label: 'Mark as unread', icon: <IconUnread />, cls: 'btn-mark-unread', onSelect: () => markUnread(app, s) }]),
    {
      label: s.muted_at ? 'Unmute' : 'Mute',
      icon: s.muted_at ? <IconBellOff /> : <IconBell />,
      cls: 'btn-mute',
      onSelect: () => toggleMute(app, s),
    },
    'sep',
    { label: 'Rename', icon: <IconRename />, cls: 'btn-rename', onSelect: () => renameByPrompt(app, s, (m) => app.setListNotice(m)) },
    ...(s.room_mode ? [] : [{ label: 'Move to project…', icon: <IconMove />, cls: 'btn-move', onSelect: on.onMove }]),
    {
      label: 'Move to section…',
      icon: <IconFolder />,
      cls: 'btn-move-section',
      detail: sectionOf(app.sections(s.project_id), s.id)?.name,
      keepOpen: true,
      onSelect: on.onAskSection,
    },
    'sep',
    ...(restartableSession(s) ? [{ label: 'Restart session', icon: <IconRestart />, cls: 'btn-restart', onSelect: () => restart(app, s) }] : []),
    ...(canPause(s) ? [{ label: 'Pause session', icon: <IconPause />, cls: 'btn-pause', onSelect: () => pause(app, s) }] : []),
    ...(s.paused_at ? [{ label: 'Resume session', icon: <IconPlay />, cls: 'btn-resume', onSelect: () => resume(app, s) }] : []),
    { label: 'Archive', icon: <IconArchive />, cls: 'btn-archive', onSelect: () => app.archiveLater(s) },
    { label: 'Delete…', icon: <IconTrash />, cls: 'btn-delete', danger: true, keepOpen: true, onSelect: on.onAskDelete },
  ];
}

/** Where a header menu opens: under its button. */
function below(el: HTMLElement | null): { x: number; y: number } {
  const r = el?.getBoundingClientRect();
  return { x: r?.left ?? 0, y: (r?.bottom ?? 0) + 4 };
}

/** A project's favorites item, in the bar's right click and in a phone's column header. */
function projectFavorite(app: AppState, project: Project): MenuEntry {
  return {
    label: project.favorite_at ? 'Remove from favorites' : 'Add to favorites',
    icon: project.favorite_at ? <IconStarOff /> : <IconStar />,
    cls: 'btn-favorite',
    onSelect: () =>
      void app.setProjectFavorite(project.id, !project.favorite_at).catch((e: Error) => app.setListNotice(`Favorites not saved: ${e.message}`)),
  };
}

/** The end of both project menus: Project settings…; Archive project (Restore for an archived
 *  one) and Delete project…, neither for the personal project (SPEC §3). Archiving the open
 *  project opens the personal one; on a phone, the projects screen with its Undo. */
function projectTail(app: AppState, project: Project, phone?: boolean): MenuEntry[] {
  const name = projectName(project);
  const items: MenuEntry[] = [
    { label: 'Project settings…', icon: <IconSettings />, cls: 'btn-project-settings', href: `#/p/${project.id}/settings` },
  ];
  if (project.archived_at) {
    items.push('sep', {
      label: 'Restore',
      icon: <IconRestore />,
      cls: 'btn-restore-project',
      onSelect: () => void app.restoreProject(project.id).catch((e: Error) => app.setListNotice(`Not restored «${name}»: ${e.message}`)),
    });
  } else if (!project.is_personal) {
    items.push('sep', {
      label: 'Archive project',
      icon: <IconArchive />,
      cls: 'btn-archive-project',
      onSelect: () => {
        const open = app.currentProjectId === project.id;
        app.archiveProject(project.id);
        if (phone) goUp('#/');
        else if (open && app.me) location.hash = `#/p/${app.me.personal_project_id}`;
      },
    });
  }
  if (!project.is_personal) {
    items.push({
      label: 'Delete project…',
      icon: <IconTrash />,
      cls: 'btn-delete-project',
      danger: true,
      onSelect: () => void confirmDeleteProject(app, project).catch((e: Error) => app.setListNotice(`Not deleted: ${e.message}`)),
    });
  }
  return items;
}

/** A project's right click on the bar: Open in new tab, favorites, then the end it shares with
 *  the column header's "⋯" (`projectTail`). */
export function projectMenu(app: AppState, project: Project, phone?: boolean): MenuEntry[] {
  return [
    { label: 'Open in new tab', icon: <IconOpenNew />, cls: 'btn-open-tab', href: `#/p/${project.id}`, newTab: true },
    projectFavorite(app, project),
    'sep',
    ...projectTail(app, project, phone),
  ];
}

/** "⋯" of the column's header: the list's order — State, Recent, Custom (none while Reorder
 *  runs) — "Reorder…" and "New section…"; "New room…"; then, on a phone, whose project screen has no bar to
 *  right-click, the favorites, and the end of the bar's menu (`projectTail`). On a phone a tap
 *  beside the menu only closes it. */
function ProjectMenu({
  app,
  project,
  phone,
  mode,
  reordering,
  onReorder,
  onNewRoom,
}: {
  app: AppState;
  project: Project;
  phone?: boolean;
  mode: ListMode;
  reordering: boolean;
  onReorder: () => void;
  onNewRoom: () => void;
}) {
  const [at, setAt] = useState<{ x: number; y: number } | null>(null);
  const btn = useRef<HTMLButtonElement>(null);
  const items: MenuEntry[] = [
    ...LIST_MODES.map((m) => ({
      label: m.label,
      cls: `btn-mode-${m.id}`,
      checked: mode === m.id,
      disabled: reordering,
      onSelect: () => {
        if (mode !== m.id) void app.setListMode(project.id, m.id);
      },
    })),
    {
      label: 'Reorder…',
      icon: <IconReorder />,
      cls: 'btn-reorder',
      // Two rows to arrange, a section's head among them.
      disabled: reordering || app.sortedSessions().length + app.sections(project.id).length < 2,
      onSelect: onReorder,
    },
    {
      label: 'New section…',
      icon: <IconFolder />,
      cls: 'btn-new-section',
      disabled: reordering || !app.me,
      onSelect: () => newSectionByPrompt(app, project.id),
    },
    'sep',
    { label: 'New room…', icon: <IconRoom />, cls: 'btn-new-room', disabled: !app.me, onSelect: onNewRoom },
    'sep',
    ...(phone ? [projectFavorite(app, project)] : []),
    ...projectTail(app, project, phone),
  ];
  // Its name says what it holds, as the menu does for this project.
  const holds = [
    'order',
    'new section',
    'new room',
    ...(phone ? ['favorites'] : []),
    'settings',
    ...(project.archived_at ? ['restore'] : project.is_personal ? [] : ['archive']),
    ...(project.is_personal ? [] : ['delete']),
  ];
  return (
    <>
      <button
        ref={btn}
        type="button"
        class="icon-btn btn-project-menu"
        aria-label={`Project: ${holds.join(', ')}`}
        title="Project"
        aria-haspopup="menu"
        aria-expanded={!!at}
        onClick={() => setAt(at ? null : below(btn.current))}
      >
        <IconMore />
      </button>
      {at && (
        <ContextMenu
          x={at.x}
          y={at.y}
          label={`Project «${projectName(project)}»`}
          items={items}
          anchor={btn.current}
          backdrop={phone}
          onClose={() => setAt(null)}
        />
      )}
    </>
  );
}

/** "New section…": asks for the name; with `sessionId`, that session goes into it. */
function newSectionByPrompt(app: AppState, projectId: string, sessionId?: string): void {
  const name = prompt('New section', '');
  if (name === null || !name.trim()) return;
  void app.createSection(projectId, name, sessionId);
}

/** A section's head in the list: a button with the chevron, the name, the count and, collapsed,
 *  the dot of a session in it that waits for the user or works; then "⋯", its menu (a right
 *  click on the head opens it too). */
function SectionHead({
  name,
  count,
  closed,
  mark,
  menuOpen,
  onToggle,
  onMenu,
}: {
  name: string;
  count: number;
  closed: boolean;
  mark?: 'wait' | 'run';
  menuOpen: boolean;
  onToggle: () => void;
  onMenu: (x: number, y: number) => void;
}) {
  const more = useRef<HTMLButtonElement>(null);
  const markLabel = mark === 'wait' ? 'a session needs you' : mark === 'run' ? 'a session is running' : '';
  return (
    <div
      class={`group-head section-head ${menuOpen ? 'is-menu' : ''}`}
      onContextMenu={(e: MouseEvent) => {
        e.preventDefault();
        onMenu(e.clientX, e.clientY);
      }}
    >
      <button
        type="button"
        class="section-toggle"
        aria-expanded={!closed}
        aria-label={`Section «${name}», ${count} ${count === 1 ? 'session' : 'sessions'}${markLabel ? `, ${markLabel}` : ''}`}
        onClick={onToggle}
      >
        <span class="section-chevron" aria-hidden="true">
          <IconChevronDown size={12} />
        </span>
        <span class="group-label section-name">{name}</span>
        <span class="group-count">{count}</span>
        {mark && <span class={`dot dot-${mark} section-mark`} aria-hidden="true" />}
      </button>
      <button
        ref={more}
        type="button"
        class="icon-btn btn-section-menu"
        aria-label={`Section «${name}»: rename, delete`}
        title="Section"
        aria-haspopup="menu"
        onClick={() => {
          const r = more.current?.getBoundingClientRect();
          onMenu(r?.left ?? 0, (r?.bottom ?? 0) + 4);
        }}
      >
        <IconMore />
      </button>
    </div>
  );
}

/** A section head's handle in Reorder: it moves the section with its sessions. */
function SectionGrip({ token, name, grip }: { token: string; name: string; grip: GripHandlers }) {
  return (
    <button type="button" class="grip" data-grip={token} aria-label={`Drag to reorder section «${name}», or use arrow keys`} {...grip}>
      <IconGrip />
    </button>
  );
}

/** A section's menu: Rename… and Delete section… (its sessions go back to no section). */
function SectionMenu({
  app,
  projectId,
  id,
  at,
  phone,
  onClose,
}: {
  app: AppState;
  projectId: string;
  id: string;
  at: { x: number; y: number };
  phone?: boolean;
  onClose: () => void;
}) {
  const section = app.sections(projectId).find((x) => x.id === id);
  if (!section) return null;
  const items: MenuEntry[] = [
    {
      label: 'Rename…',
      icon: <IconRename />,
      cls: 'btn-rename-section',
      onSelect: () => {
        const name = prompt('Rename the section', section.name);
        if (name !== null && name.trim() && name.trim() !== section.name) void app.renameSection(projectId, id, name);
      },
    },
    {
      label: 'Delete section…',
      icon: <IconTrash />,
      cls: 'btn-delete-section',
      danger: true,
      onSelect: () => {
        if (confirm(`Delete the section «${section.name}»? Its sessions stay in the list, in no section.`)) void app.deleteSection(projectId, id);
      },
    },
  ];
  return <ContextMenu x={at.x} y={at.y} label={`Section «${section.name}»`} items={items} backdrop={phone} onClose={onClose} />;
}

/** "Move to section…" of a session's menu, a step in it: No section, each section (a check on
 *  the one it is in) and New section…, which asks for a name and moves the session there. */
function MoveToSection({ app, projectId, session, onDone }: { app: AppState; projectId: string; session: SessionInfo; onDone: () => void }) {
  const sections = app.sections(projectId);
  const here = sectionOf(sections, session.id)?.id ?? null;
  const pick = (id: string | null) => {
    onDone();
    if (id !== here) void app.moveToSection(projectId, session.id, id);
  };
  const choice = (id: string | null, label: string) => (
    <button
      key={id ?? ''}
      type="button"
      role="menuitemradio"
      aria-checked={id === here}
      class="menu-item btn-section-choice"
      data-focus={id === here ? true : undefined}
      onClick={() => pick(id)}
    >
      <span class="menu-check">{id === here && <IconCheck />}</span>
      <span class="menu-label">{label}</span>
    </button>
  );
  return (
    <>
      <p class="menu-note">Move to section</p>
      {choice(null, 'No section')}
      {sections.map((x) => choice(x.id, x.name))}
      <div class="menu-sep" role="separator" />
      <button
        type="button"
        role="menuitem"
        class="menu-item btn-section-new"
        disabled={sections.length >= MAX_SECTIONS}
        onClick={() => {
          onDone();
          newSectionByPrompt(app, projectId, session.id);
        }}
      >
        <IconPlus size={14} />
        <span class="menu-label">New section…</span>
      </button>
    </>
  );
}

type GripHandlers = {
  onPointerDown: (e: PointerEvent) => void;
  onPointerMove: (e: PointerEvent) => void;
  onPointerUp: () => void;
  onPointerCancel: () => void;
  onLostPointerCapture: () => void;
  onKeyDown: (e: KeyboardEvent) => void;
};

type HoverHandlers = {
  onPointerEnter: (e: PointerEvent) => void;
  onPointerLeave: (e: PointerEvent) => void;
};

/** A session's state mark: a dot of its group (amber waits, the accent works, a ring is
 *  idle), `</>` while it is open in VS Code and not working there, the pause sign in the ring's
 *  colour while it is paused (one whose turn the pause is stopping keeps its dot); a
 *  room's is its icon, in the dot's colors, with `room` (`roomTip`) for its tooltip. `color`:
 *  the project's own, for a working dot in a list of several projects, where `--accent` is the
 *  last opened one's. */
function StateMark({ s, color, room }: { s: SessionInfo; color?: string; room?: string }) {
  const bucket = bucketOf(s);
  if (s.room_mode) {
    return (
      <span class={`dot-vs mark-room mark-${bucket} state-${s.state}`} style={bucket === 'run' && color ? { color } : undefined} title={room}>
        <IconRoom size={12} />
      </span>
    );
  }
  if (s.state === 'locked_vscode' && bucket !== 'run') {
    return (
      <span class="dot-vs" aria-hidden="true">
        <IconCode size={12} />
      </span>
    );
  }
  if (s.paused_at && bucket === 'idle') {
    return (
      <span class="dot-vs dot-paused" title="Paused" aria-hidden="true">
        <IconPause size={12} />
      </span>
    );
  }
  const style = bucket === 'run' && color ? { background: color } : undefined;
  return <span class={`dot dot-${bucket} state-${s.state}`} style={style} aria-hidden="true" />;
}

/** A row of the live list, without buttons of its own. Desktop: a right click opens its menu,
 *  the mouse on it the list's archive and favorites buttons past the column; dragged onto a
 *  project of the bar, the session moves there (`dropSession`). Phone: a long
 *  press or a right click opens the same menu. In Reorder: a handle (left on a desktop, right
 *  on a phone), no menu, no link. Without `onMenu` (a phone's "Sessions" view) it has no menu;
 *  with `project` its project's name starts the state line and its tile ends the row. */
export function SessionRow({
  s,
  current,
  draft,
  phone,
  when,
  compact,
  project,
  grip,
  dragging,
  menuOpen,
  hover,
  onDragStart,
  room,
  onPrefetch,
  onMenu,
}: {
  s: SessionInfo;
  current: boolean;
  /** A message is typed into it and not sent (on this device). */
  draft?: boolean;
  phone?: boolean;
  when?: string;
  /** The Compact look: one line, the state in the dot, the subagents after the title. */
  compact?: boolean;
  project?: Project;
  grip?: GripHandlers;
  dragging: boolean;
  /** Its menu is open: the row stays lit under it. */
  menuOpen?: boolean;
  hover?: HoverHandlers;
  /** A desktop row of the live list: it can be dragged onto a project of the bar
   *  (`SESSION_DRAG`), and this runs as the drag starts. */
  onDragStart?: () => void;
  /** A room's row: the tooltip of its mark (`roomTip`). */
  room?: string;
  /** Loads the newest page of the chat before it is opened. */
  onPrefetch: () => void;
  /** Opens the row's menu at (`x`, `y`); after a long press, `held` is the node its finger is
   *  still down on (`ContextMenu`). */
  onMenu?: (x: number, y: number, held?: Element) => void;
}) {
  const press = useRef<{ timer: ReturnType<typeof setTimeout>; x: number; y: number } | null>(null);
  const fired = useRef(false);
  const title = titleOf(s);
  const agents = agentsLabel(s.subagents);
  const handle = grip && (
    <button type="button" class="grip" data-grip={s.id} aria-label={`Drag to reorder «${title}», or use arrow keys`} {...grip}>
      <IconGrip />
    </button>
  );
  const body = (
    <>
      <StateMark s={s} color={project && colorHex(project.color)} room={room} />
      <span class="session-main">
        <span class="session-top">
          <span class="session-title">{title}</span>
          {s.muted_at && (
            <span class="session-muted" title="Muted">
              <IconBellOff size={13} />
            </span>
          )}
          {s.browser && (
            <span class="session-browser" title="The agent has your browser">
              <IconGlobe />
            </span>
          )}
          {draft && !current && <span class="session-draft">Draft</span>}
          {compact && agents && <span class="session-ag">{agents}</span>}
          {when && <span class="session-when">{when}</span>}
          {s.unread > 0 && (
            <span class={`badge ${s.muted_at ? 'badge-muted' : ''}`} aria-label={`unread: ${s.unread}`}>
              {s.unread > 99 ? '99+' : s.unread}
            </span>
          )}
        </span>
        <span class={`session-sub state-${s.state}`}>
          {project && `${projectName(project)} · `}
          {subLabel(s)}
          {agents && <span class="session-agents"> · {agents}</span>}
        </span>
      </span>
      {/* In the Compact look the state line with the project's name is hidden. */}
      {project && <PhoneTile p={project} named />}
    </>
  );
  const cancelPress = () => {
    if (press.current) clearTimeout(press.current.timer);
    press.current = null;
  };
  const handlers = grip || !onMenu
    ? {}
    : phone
      ? {
          onPointerDown: (e: PointerEvent) => {
            fired.current = false;
            cancelPress();
            const x = e.clientX;
            const y = e.clientY;
            // The node the finger is on: the touch's events go there to its end, and the menu
            // follows the finger there.
            const held = e.target instanceof Element ? e.target : undefined;
            press.current = {
              x,
              y,
              timer: setTimeout(() => {
                fired.current = true;
                press.current = null;
                onMenu(x, y, held);
              }, LONG_PRESS_MS),
            };
          },
          // The list stays still under the menu this press opened while its finger slides over
          // the items. iOS lets a touchmove be cancelled only where a listener that may cancel it
          // was there at the touch's start: one added with the menu got moves it could not cancel,
          // and the list or the page moved under the finger. So it is here from the start; in the
          // iOS simulator a drag on the rows started no later with it, also with the page busy.
          onTouchMove: (e: TouchEvent) => {
            if (fired.current) e.preventDefault();
          },
          onPointerMove: (e: PointerEvent) => {
            // A scroll is not a press.
            const p = press.current;
            if (p && Math.hypot(e.clientX - p.x, e.clientY - p.y) > 10) cancelPress();
          },
          onPointerUp: cancelPress,
          onPointerLeave: cancelPress,
          onPointerCancel: cancelPress,
          onContextMenu: (e: MouseEvent) => {
            e.preventDefault();
            cancelPress();
            onMenu(e.clientX, e.clientY);
          },
        }
      : {
          ...hover,
          onContextMenu: (e: MouseEvent) => {
            e.preventDefault();
            // From the keyboard (the menu key) there is no pointer: next to the row.
            const r = (e.currentTarget as HTMLElement).getBoundingClientRect();
            onMenu(e.clientX || r.right, e.clientY || r.top);
          },
        };
  useEffect(() => cancelPress, []);
  // The ghost of the drag is the row, held where the pointer took it.
  const drag = onDragStart && {
    onDragStart: (e: DragEvent) => {
      const dt = e.dataTransfer!;
      const row = e.currentTarget as HTMLElement;
      const r = row.getBoundingClientRect();
      dt.setData(SESSION_DRAG, s.id);
      dt.effectAllowed = 'move';
      dt.setDragImage(row, e.clientX - r.left, e.clientY - r.top);
      dragged = { id: s.id, project_id: s.project_id };
      onDragStart();
    },
    onDragEnd: () => {
      dragged = null;
    },
  };
  const cls = `session-row ${current ? 'is-current' : ''} ${menuOpen ? 'is-menu' : ''} ${countsUnread(s) ? 'has-unread' : ''} ${s.browser ? 'has-browser' : ''}`;
  return (
    <li class={`session-item ${dragging ? 'is-dragging' : ''}`} {...handlers}>
      {!phone && handle}
      {grip ? (
        <div class={cls}>{body}</div>
      ) : (
        <a
          class={cls}
          href={`#/s/${s.id}`}
          aria-current={current ? 'page' : undefined}
          {...prefetchOn(onPrefetch)}
          {...drag}
          onClick={(e) => {
            // The press opened the menu: no navigation on release.
            if (fired.current) {
              e.preventDefault();
              fired.current = false;
            }
          }}
        >
          {body}
        </a>
      )}
      {phone && handle}
    </li>
  );
}

/** The new session open in the main column (`AppState.newSession`), as the group "Draft" on
 *  top of the list: "New session", the current row, and under it "Draft" with where it will
 *  run. No menu or row buttons: it is not on the hub yet. */
function DraftRow({ app }: { app: AppState }) {
  const d = app.newSession!;
  const { worker, path } = newSessionWhere(app, d);
  return (
    <div class="session-group group-draft">
      <div class="group-head">
        <span class="group-label">Draft</span>
      </div>
      <ul class="session-list">
        <li class="session-item">
          <a class="session-row is-current is-draft" href={`#/p/${d.projectId}/new`} aria-current="page">
            <span class="dot dot-idle" aria-hidden="true" />
            <span class="session-main">
              <span class="session-top">
                <span class="session-title">New session</span>
              </span>
              <span class="session-sub">{['Draft', worker, path && homePath(path)].filter(Boolean).join(' · ')}</span>
            </span>
          </a>
        </li>
      </ul>
    </div>
  );
}

/** The bottom line of a desktop column and of a phone's first screen: how many workers are
 *  online and, for the machine of the open session, how many of its sessions run (the list's
 *  Running rule); "offline" while the socket is down. A click opens the workers' list above
 *  it. */
export function WorkersLine({ app, current }: { app: AppState; current?: string }) {
  const [open, setOpen] = useState(false);
  const box = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const el = box.current;
    const doc = el?.ownerDocument;
    if (!open || !el || !doc) return;
    const away = (e: Event) => {
      if (!el.contains(e.target as Node)) setOpen(false);
    };
    const esc = (e: KeyboardEvent) => {
      if (e.key !== 'Escape') return;
      // Marked handled: a permission card in the open chat skips a prevented Esc.
      e.preventDefault();
      setOpen(false);
    };
    doc.addEventListener('pointerdown', away);
    doc.addEventListener('keydown', esc);
    return () => {
      doc.removeEventListener('pointerdown', away);
      doc.removeEventListener('keydown', esc);
    };
  }, [open]);
  const list = app.workerSessions();
  if (list.length === 0 && !app.offline) return null;
  const online = list.filter((s) => s.state !== 'worker_offline').length;
  const worker = app.sessions.get(current ?? '')?.worker_id;
  const here = app.workerName(worker);
  const live = online > 0 && !app.offline;
  return (
    <div
      class="wline-box"
      ref={box}
      onKeyDown={(e) => {
        // Esc on the line or in the list closes the list and only that (a permission card
        // answers Esc on the document).
        if (!open || e.key !== 'Escape') return;
        e.stopPropagation();
        setOpen(false);
      }}
    >
      {open && list.length > 0 && (
        <div class="wline-pop">
          <WorkerList app={app} current={current} onPick={() => setOpen(false)} />
        </div>
      )}
      <button type="button" class={`wline ${open ? 'is-open' : ''}`} aria-expanded={open} onClick={() => setOpen(!open)}>
        <span class={`dot ${live ? 'dot-online' : 'dot-offline'}`} aria-hidden="true" />
        <span class="wline-count">{app.offline ? 'offline' : `${online} ${online === 1 ? 'worker' : 'workers'} online`}</span>
        {here && !app.offline && (
          <span class="wline-here">
            {here} · {runningLabel(app.workerRunning(worker))}
          </span>
        )}
        <IconChevronUp />
      </button>
    </div>
  );
}

/** The session column's right edge (a desktop's layout puts it between the column and the
 *  chat, off the list's scrollbar): dragged (or ←/→ while focused) to make the column wider or
 *  narrower; the width stays on this device with the look (`DeviceLayout.listWidth`). */
export function WidthGrip({ app }: { app: AppState }) {
  const self = useRef<HTMLDivElement>(null);
  const drag = useRef<{ x: number; w: number; to: number; moved: boolean } | null>(null);
  // The column as it stands: its whole box, the border with it, as the layout's track.
  const widthOf = (el: HTMLElement) => el.parentElement?.querySelector('.sidebar')?.getBoundingClientRect().width ?? 0;
  const announce = (el: HTMLElement) => el.setAttribute('aria-valuenow', String(Math.round(widthOf(el))));
  // The width read out is the one on screen: the default, the dragged one, or less in a
  // narrow window. Measured when the look that sets it changes, after the app has put the look
  // on the root (its layout effect runs after this child's), and again when the grip gets the
  // focus (the window may have been resized since).
  useEffect(() => {
    if (self.current) announce(self.current);
  }, [app.device.listWidth, app.lookName()]);
  const end = () => {
    const d = drag.current;
    drag.current = null;
    if (d?.moved) app.setDevice({ listWidth: d.to });
  };
  return (
    <div
      ref={self}
      class="col-grip"
      role="separator"
      aria-orientation="vertical"
      aria-label="Session list width"
      aria-valuemin={LIST_WIDTH_MIN}
      aria-valuemax={LIST_WIDTH_MAX}
      tabIndex={0}
      onFocus={(e) => announce(e.currentTarget as HTMLElement)}
      onPointerDown={(e) => {
        const el = e.currentTarget as HTMLElement;
        el.setPointerCapture?.(e.pointerId);
        const w = widthOf(el);
        drag.current = { x: e.clientX, w, to: clampListWidth(w), moved: false };
        e.preventDefault();
      }}
      onPointerMove={(e) => {
        const d = drag.current;
        if (!d) return;
        d.to = clampListWidth(d.w + e.clientX - d.x);
        d.moved = true;
        // Live while dragging; stored once on release.
        const el = e.currentTarget as HTMLElement;
        el.ownerDocument.documentElement.style.setProperty('--list-w', `${d.to}px`);
        announce(el);
      }}
      onPointerUp={end}
      onPointerCancel={end}
      onLostPointerCapture={end}
      onKeyDown={(e) => {
        const dir = e.key === 'ArrowLeft' ? -1 : e.key === 'ArrowRight' ? 1 : 0;
        if (!dir) return;
        e.preventDefault();
        app.setDevice({ listWidth: clampListWidth(widthOf(e.currentTarget as HTMLElement) + dir * LIST_WIDTH_STEP) });
      }}
    />
  );
}

/** "Workers": each worker with its online dot and how many of its sessions run (the list's
 *  Running rule); a click opens its service session (SPEC §10.2). Listed by their service
 *  sessions: revoking a worker archives it, so revoked workers are not here. It opens from the
 *  workers line; `onPick` closes it there. */
function WorkerList({ app, current, onPick }: { app: AppState; current?: string; onPick?: () => void }) {
  const list = app.workerSessions();
  if (list.length === 0) return null;
  return (
    <nav class="worker-list" aria-label="Workers">
      <div class="group-title">Workers</div>
      {list.map((s) => {
        const offline = s.state === 'worker_offline';
        const asks = s.state === 'waiting';
        return (
          <a
            key={s.id}
            class={`worker-row ${s.id === current ? 'is-current' : ''}`}
            href={`#/s/${s.id}`}
            title="The worker's service session"
            onClick={onPick}
          >
            <span class={`dot ${offline ? 'dot-offline' : 'dot-online'}`} aria-hidden="true" />
            <span class="worker-name">{s.title}</span>
            {asks ? (
              <span class="worker-asks">waiting for reply</span>
            ) : (
              <span class="worker-state">{offline ? 'offline' : runningLabel(app.workerRunning(s.worker_id))}</span>
            )}
            {s.unread > 0 && (
              <span class="badge" aria-label={`unread: ${s.unread}`}>
                {s.unread > 99 ? '99+' : s.unread}
              </span>
            )}
          </a>
        );
      })}
    </nav>
  );
}
