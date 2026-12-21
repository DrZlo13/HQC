// The session list of a project (T26, T50): three orders — by state ("Needs you",
// "Running", then the idle ones by recency), by recency ("Today", "Yesterday", "Last 7 days",
// "This month", "Earlier") and the user's own ("Custom"), the choice and the custom order kept
// on the hub per user and project — a search over title and path, the session a project
// reopens. No DOM.

import type { AppState } from '../app';
import { MAX_SECTION_NAME, type ListMode, type SessionInfo, type SessionSection } from '../proto';
import { daysAgo, formatDay } from './labels';

export const LIST_MODES: { id: ListMode; label: string }[] = [
  { id: 'state', label: 'State' },
  { id: 'recent', label: 'Recent' },
  { id: 'custom', label: 'Custom' },
];

/** `list` (last written to first, as `byInput`) in the order of `placed`, as the hub orders it: ids not in
 *  `list` dropped, sessions missing from `placed` (one created since) first. */
export function arrange(list: SessionInfo[], placed: string[]): SessionInfo[] {
  const at = new Map(placed.map((id, i) => [id, i]));
  const missing = list.filter((s) => !at.has(s.id));
  const kept = list.filter((s) => at.has(s.id)).sort((a, b) => at.get(a.id)! - at.get(b.id)!);
  return [...missing, ...kept];
}

/** `order` with `id` moved to position `to` (clamped); the same array when nothing moves. */
export function moveTo(order: string[], id: string, to: number): string[] {
  const from = order.indexOf(id);
  const j = Math.max(0, Math.min(order.length - 1, to));
  if (from < 0 || from === j) return order;
  const out = order.filter((x) => x !== id);
  out.splice(j, 0, id);
  return out;
}

/** Renames a session by a prompt, from the list's menu (the chat renames its title in place). A
 *  refusal goes to `notice`, the list's. */
export function renameByPrompt(app: AppState, s: SessionInfo, notice: (message: string) => void): void {
  const title = prompt(s.room_mode ? 'Rename the room' : 'Rename the session', s.title)?.trim();
  if (!title || title === s.title) return;
  app.renameSession(s.id, title).catch((e: Error) => notice(`Not renamed: ${e.message}`));
}

/** The session last open in each project, on this device: a convenience, so storage that
 *  fails or is empty only means the project opens without one. */
const LAST_KEY = 'hqc.lastSession';
function lastSessions(): Record<string, string> {
  try {
    return JSON.parse(localStorage.getItem(LAST_KEY) ?? '{}') ?? {};
  } catch {
    return {};
  }
}
export function rememberSession(projectId: string, sessionId: string) {
  try {
    localStorage.setItem(LAST_KEY, JSON.stringify({ ...lastSessions(), [projectId]: sessionId }));
  } catch {
    // Not kept: the project opens without it.
  }
}

/** The project opens with no session on a desktop until another one is open in it. */
export function forgetSession(projectId: string) {
  const last = lastSessions();
  delete last[projectId];
  try {
    localStorage.setItem(LAST_KEY, JSON.stringify(last));
  } catch {
    // Not kept: the project may open the session again.
  }
}

/** The session a project opens on a desktop: the one last open in it, while it is still in
 *  the project and not archived. */
export function reopenedSession(app: AppState, projectId: string): string | undefined {
  const last = app.sessions.get(lastSessions()[projectId] ?? '');
  return last && last.project_id === projectId && !last.archived ? last.id : undefined;
}

/** Which group of "State" a session is in: it waits for the user (a request or an
 *  error to retry), works (a turn, queued input, a subagent or a background task still at
 *  work after the turn ended unless all of it has its long-run notes off, VS Code busy with it)
 *  or is free. */
export type Bucket = 'wait' | 'run' | 'idle';

/** The turn ended and the agent's process still runs a background subagent or task, also one
 *  whose long-run notes the owner turned off: pausing or removing the session stops that work. */
export function processBusyAfterTurn(s: Pick<SessionInfo, 'state' | 'subagents' | 'background_tasks'>): boolean {
  return s.state === 'idle' && ((s.subagents ?? 0) > 0 || (s.background_tasks ?? 0) > 0);
}

/** The session is shown working after its turn ([`processBusyAfterTurn`]) unless all of that
 *  work has its long-run notes off (`background_quiet`): the owner muted it, so it need not be
 *  watched and the session is shown Idle. Work without such notes (a Monitor) keeps it working. */
export function atWorkAfterTurn(
  s: Pick<SessionInfo, 'state' | 'subagents' | 'background_tasks' | 'background_quiet'>,
): boolean {
  return processBusyAfterTurn(s) && !s.background_quiet;
}

/** The subagent count a session's row and its chat header show: none while the session is shown
 *  Idle with all its background work muted ([`atWorkAfterTurn`]). */
export function shownSubagents(s: Pick<SessionInfo, 'state' | 'subagents' | 'background_quiet'>): number | undefined {
  return s.state === 'idle' && s.background_quiet ? undefined : s.subagents;
}

/** Whether the session's unread events count in the shared marks (the project bar's dot, the
 *  phone's project counts, the tab's icon): a muted session's do not. Its own row still shows
 *  them. */
export function countsUnread(s: SessionInfo): boolean {
  return s.unread > 0 && !s.muted_at;
}

export function bucketOf(s: SessionInfo): Bucket {
  if (s.state === 'waiting' || s.state === 'error') return 'wait';
  if (s.state === 'running' || s.state === 'queued') return 'run';
  if (atWorkAfterTurn(s)) return 'run';
  if (s.state === 'locked_vscode' && s.held_by?.status === 'busy') return 'run';
  return 'idle';
}

/** "Archived today at 23:45"; only "Archived" for a session archived before the hub kept
 *  the time (T50). */
export function archivedLabel(s: SessionInfo, now: number): string {
  return s.archived_at ? `Archived ${formatDay(s.archived_at, now)}` : 'Archived';
}

/** Paused while its turn still runs: the pause has stopped the turn, and the agent stops when it
 *  ends (SPEC §17.3). */
export function pausingAfterTurn(s: Pick<SessionInfo, 'state' | 'paused_at'>): boolean {
  return !!s.paused_at && (s.state === 'running' || s.state === 'waiting');
}

/** "Pause" (SPEC §17.3), in the chat header and in the list's menu: offered while the agent
 *  works — a turn runs, input is queued, it waits on a request, or its turn has ended while a
 *  background subagent or task still runs ([`processBusyAfterTurn`], also when all of it is
 *  muted and the session is shown Idle) — not for one with nothing running, whose agent is
 *  already free to unload; not for one paused already, an archived or a service session, nor a
 *  room, which has no pause of its own. */
export function canPause(s: SessionInfo): boolean {
  return (
    !s.archived &&
    !s.system &&
    !s.room_mode &&
    !s.paused_at &&
    (s.state === 'running' || s.state === 'waiting' || s.state === 'queued' || processBusyAfterTurn(s))
  );
}

/** "Restart session" (SPEC 0.130), in the chat's "More" and the list's menu: not for an archived
 *  or a service session, a room, one VS Code holds, one whose worker is offline, nor a paused one
 *  (its process stays down until Resume). */
export function restartableSession(s: SessionInfo): boolean {
  return (
    !s.archived &&
    !s.system &&
    !s.room_mode &&
    !s.paused_at &&
    s.state !== 'locked_vscode' &&
    s.state !== 'worker_offline'
  );
}

/** The line under the title. */
export function subLabel(s: SessionInfo): string {
  let t: string;
  switch (s.state) {
    case 'waiting':
      t = pausingAfterTurn(s) ? 'Pausing' : 'Waiting for reply';
      break;
    case 'error':
      t = 'Error';
      break;
    case 'running':
      t = pausingAfterTurn(s) ? 'Pausing' : 'Running';
      break;
    case 'paused':
      t = 'Paused';
      break;
    case 'queued':
      t = 'Queued';
      break;
    case 'locked_vscode':
      t = s.held_by ? (s.held_by.status === 'busy' ? 'Running in VS Code' : 'Open in VS Code') : 'In VS Code';
      break;
    case 'worker_offline':
      t = 'Worker offline';
      break;
    case 'archived':
      t = 'Archived';
      break;
    case 'idle':
      // Running, as its group, while a background subagent or task works, unless all of it has
      // its long-run notes off.
      t = atWorkAfterTurn(s) ? 'Running' : 'Idle';
      break;
    default:
      t = 'Unknown';
  }
  return s.queue_len > 0 && s.state !== 'queued' ? `${t} · ${s.queue_len} queued` : t;
}

export interface SessionGroup {
  id: string;
  label: string;
  /** "Needs you" is drawn in amber. */
  wait?: boolean;
  /** One list in the user's order: no count. */
  plain?: boolean;
  items: SessionInfo[];
}

/** `input_at` (the user's last message, else the session's making, by the user or an agent),
 *  else `created_at`: the time the list orders by. Opening its chat and an agent's events do not
 *  move it. */
export function inputAt(s: Pick<SessionInfo, 'input_at' | 'created_at'>): string {
  return s.input_at ?? s.created_at;
}

/** Newest `inputAt` first, the later `last_seq` first among equal times. Times are compared as
 *  dates: the hub writes a varying number of fraction digits. */
export function byInput(a: SessionInfo, b: SessionInfo): number {
  return Date.parse(inputAt(b)) - Date.parse(inputAt(a)) || b.last_seq - a.last_seq;
}

/** How long ago the user last wrote to a session or it was made (`inputAt`), as the list's groups
 *  say it (a row has no time): today, yesterday, the five days before them, earlier in this
 *  month, before it. */
export type Recency = 'today' | 'yesterday' | 'week' | 'month' | 'earlier';

export const RECENCY: { id: Recency; label: string }[] = [
  { id: 'today', label: 'Today' },
  { id: 'yesterday', label: 'Yesterday' },
  { id: 'week', label: 'Last 7 days' },
  { id: 'month', label: 'This month' },
  { id: 'earlier', label: 'Earlier' },
];

export function recencyOf(ts: string, now: number): Recency {
  const days = daysAgo(ts, now);
  if (days <= 0) return 'today';
  if (days === 1) return 'yesterday';
  if (days < 7) return 'week';
  const d = new Date(ts);
  const n = new Date(now);
  return d.getFullYear() === n.getFullYear() && d.getMonth() === n.getMonth() ? 'month' : 'earlier';
}

/** Groups of the list in `mode`, empty ones left out; inside a group the newest first, in
 *  Custom the order of `placed`. In State the idle sessions go by recency ("Idle · Today"…);
 *  no group is ever collapsed. */
export function groupSessions(list: SessionInfo[], mode: ListMode, now: number, placed: string[] = []): SessionGroup[] {
  const sorted = [...list].sort(byInput);
  if (mode === 'custom') {
    return sorted.length ? [{ id: 'custom', label: 'Custom order', plain: true, items: arrange(sorted, placed) }] : [];
  }
  const byRecency = (items: SessionInfo[], id: string, label: string): SessionGroup[] =>
    RECENCY.map((r) => ({
      id: `${id}${r.id}`,
      label: `${label}${r.label}`,
      items: items.filter((s) => recencyOf(inputAt(s), now) === r.id),
    }));
  const groups: SessionGroup[] =
    mode === 'state'
      ? [
          { id: 'wait', label: 'Needs you', wait: true, items: sorted.filter((s) => bucketOf(s) === 'wait') },
          { id: 'run', label: 'Running', items: sorted.filter((s) => bucketOf(s) === 'run') },
          ...byRecency(
            sorted.filter((s) => bucketOf(s) === 'idle'),
            'idle-',
            'Idle · ',
          ),
        ]
      : byRecency(sorted, '', '');
  return groups.filter((g) => g.items.length > 0);
}

/** The search: every word of `query` is in the title or the path, case aside. */
export function matchesQuery(s: SessionInfo, path: string, query: string): boolean {
  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  if (!words.length) return true;
  const hay = `${s.title} ${s.slug} ${path}`.toLowerCase();
  return words.every((w) => hay.includes(w));
}

/** "1 running", "5 running", "none running": a worker's sessions in the list's Running
 *  group ([`bucketOf`] "run"). */
export function runningLabel(n: number): string {
  return n ? `${n} running` : 'none running';
}

/** Initials for the project rail: "physics-mp" → "PM", "HQC" → "HQ", "Personal" → "P"; any script works,
 *  a project named in Russian gets Cyrillic initials. */
export function projectInitials(name: string, personal = false): string {
  if (personal) return name.slice(0, 1).toUpperCase();
  const words = name.split(/[\s\-_./]+/).filter(Boolean);
  if (words.length >= 2) return (words[0][0] + words[1][0]).toUpperCase();
  return (words[0] ?? name).slice(0, 2).toUpperCase();
}

// Sections (SPEC §6, since 0.280): one level of named folders of the list, per user and project
// on the hub; sessions in none come first, the list's mode orders the sessions inside each.

/** Why a section's name is refused (as the hub checks it: trimmed, 1–64 characters, no control
 *  character), or null for a good one. */
export function sectionNameError(name: string): string | null {
  const t = name.trim();
  if (!t) return 'A section needs a name';
  if ([...t].length > MAX_SECTION_NAME) return `A section's name is at most ${MAX_SECTION_NAME} characters`;
  if (/[\u0000-\u001f\u007f-\u009f]/.test(t)) return "A section's name cannot have control characters";
  return null;
}

/** The section `sessionId` is in, if any. */
export function sectionOf(sections: SessionSection[], sessionId: string): SessionSection | undefined {
  return sections.find((s) => s.session_ids.includes(sessionId));
}

/** `sections` with `sessionId` moved into `sectionId` (on its top), or into none with null. */
export function moveIntoSection(sections: SessionSection[], sessionId: string, sectionId: string | null): SessionSection[] {
  return sections.map((s) => {
    const rest = s.session_ids.filter((id) => id !== sessionId);
    return { ...s, session_ids: s.id === sectionId ? [sessionId, ...rest] : rest };
  });
}

export interface SectionBlock {
  section: SessionSection;
  items: SessionInfo[];
}

/** `list` split into the sessions in no section and each section's, every part in the order of
 *  `list`; a session in two sections is in the first. */
export function splitSections(list: SessionInfo[], sections: SessionSection[]): { loose: SessionInfo[]; blocks: SectionBlock[] } {
  const where = new Map<string, number>();
  sections.forEach((sec, i) => sec.session_ids.forEach((id) => where.has(id) || where.set(id, i)));
  const blocks = sections.map((section) => ({ section, items: [] as SessionInfo[] }));
  const loose: SessionInfo[] = [];
  for (const s of list) {
    const i = where.get(s.id);
    if (i === undefined) loose.push(s);
    else blocks[i].items.push(s);
  }
  return { loose, blocks };
}

/** A section's sessions in the list's mode, without its group heads: State's and Recent's
 *  groups one after another, Custom the order of `placed`. */
export function orderInSection(items: SessionInfo[], mode: ListMode, now: number, placed: string[]): SessionInfo[] {
  return groupSessions(items, mode, now, placed).flatMap((g) => g.items);
}

/** The mark of a collapsed section: one of its sessions waits for the user, else one works
 *  (`bucketOf`, the rows' rule); none when all are idle. */
export function sectionMark(items: SessionInfo[]): 'wait' | 'run' | undefined {
  const buckets = items.map(bucketOf);
  return buckets.includes('wait') ? 'wait' : buckets.includes('run') ? 'run' : undefined;
}

/** Reorder's rows as tokens: a session by its id, a section's head by `SECTION_TOKEN` and its
 *  id; the sessions in no section first, then each head followed by its sessions. */
export const SECTION_TOKEN = 'section:';

export function isSectionToken(t: string): boolean {
  return t.startsWith(SECTION_TOKEN);
}

export function reorderTokens(ordered: SessionInfo[], sections: SessionSection[]): string[] {
  const { loose, blocks } = splitSections(ordered, sections);
  return [...loose.map((s) => s.id), ...blocks.flatMap((b) => [SECTION_TOKEN + b.section.id, ...b.items.map((s) => s.id)])];
}

/** The order and the sections Reorder's tokens stand for: a session is in the section whose
 *  head is above it, in none above the first head. Names come from `sections`. */
export function tokensToOrder(tokens: string[], sections: SessionSection[]): { session_ids: string[]; sections: SessionSection[] } {
  const named = new Map(sections.map((s) => [s.id, s.name]));
  const out: SessionSection[] = [];
  const session_ids: string[] = [];
  for (const t of tokens) {
    if (isSectionToken(t)) {
      const id = t.slice(SECTION_TOKEN.length);
      out.push({ id, name: named.get(id) ?? '', session_ids: [] });
    } else {
      session_ids.push(t);
      out.at(-1)?.session_ids.push(t);
    }
  }
  return { session_ids, sections: out };
}

/** Reorder's `tokens` with the section of head `token` moved `steps` sections down (up when
 *  negative), its sessions with it; the sessions in no section stay first. The same array when
 *  nothing moves. */
export function moveSectionBy(tokens: string[], token: string, steps: number): string[] {
  const first = tokens.findIndex(isSectionToken);
  if (first < 0) return tokens;
  const blocks: string[][] = [];
  for (const t of tokens.slice(first)) {
    if (isSectionToken(t)) blocks.push([t]);
    else blocks[blocks.length - 1].push(t);
  }
  const from = blocks.findIndex((b) => b[0] === token);
  const to = Math.max(0, Math.min(blocks.length - 1, from + steps));
  if (from < 0 || from === to) return tokens;
  const [moved] = blocks.splice(from, 1);
  blocks.splice(to, 0, moved);
  return [...tokens.slice(0, first), ...blocks.flat()];
}

/** The sections collapsed on this device (SPEC §6: per device, as the list's other look). */
const COLLAPSED_KEY = 'hqc.collapsedSections';
export function collapsedSections(): Set<string> {
  try {
    const v = JSON.parse(localStorage.getItem(COLLAPSED_KEY) ?? '[]');
    return new Set(Array.isArray(v) ? v.filter((x): x is string => typeof x === 'string') : []);
  } catch {
    return new Set();
  }
}
export function keepCollapsed(ids: Set<string>): void {
  try {
    localStorage.setItem(COLLAPSED_KEY, JSON.stringify([...ids]));
  } catch {
    // Not kept: the sections open on the next load.
  }
}

/** What a session is called: its title, else its slug, else the end of its id. */
export function titleOf(s: SessionInfo): string {
  return s.title || s.slug || s.id.slice(-8);
}
