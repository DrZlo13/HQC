// The goal, the agent's task list, the subagents, the background commands and the timers of the
// session (`system goal`, `tasks`, `subagents.live` and `schedules.live`, SPEC §6), pinned above
// the input while the feed scrolls: one line each, led by "Subagent:", "Command:" (when the worker
// says which), "Monitor:", "Wakeup:", "Cron:" or "Scheduled:". A subagent has its task and what it
// does now (that it retries a request to the model API, while it does, or that it waits for
// permission), then its tokens, tool calls and run time, which ticks here between the lists the
// hub sends (a phone leaves out the word "tokens" and the tool calls); a command or a watcher has
// only its description and run time. A timer, a wakeup or a cron job of the agent and a message
// scheduled by the hub, has "in 12m 34s" instead, counting down to "due"; the line of a scheduled
// message opens the list of the session's schedules (`schedulesList`) under the last of them.
// A session armed with a trigger (SPEC §16) has the line "Armed: webhook", its cron and the next
// time of it, whose dot pulses while a run is under way; its two buttons give the trigger a new
// URL (shown under the line, with Copy) and disarm it.
// The session's live cards (SPEC 0.313, `cards`) stand first, above the rows. The session's goal
// (`/goal`, SPEC 0.218) is the first row: the condition, the checks so far, and what it expands
// to. The task list is the next row, "Tasks", a bar of a piece for each task and "3/7" with what
// the agent does on its task in progress (its accessible name "Tasks: 3 of 7 completed"), while a
// task is not done; it opens the list with a mark for each task. The main agent's row ("Main
// agent:", `lead`) stands after them, while a turn is on or input waits. A `stoppable` line ends
// with a stop button. A subagent's line opens what it has done under it, drawn as the feed draws
// the agent's own steps.

import type { ComponentChildren } from 'preact';
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'preact/hooks';
import type { AgentTask, LiveKind, LiveSchedule, LiveSubagent, SessionTrigger, SubagentHistory, TriggerUrl } from '../proto';
import { Timeline, type Item } from '../timeline';
import { FeedBlocks, SubagentPrompt, type ChatActions } from './cards';
import { buildFeed, taskMark, taskStatusWord } from './feed';
import { useNow } from './hooks';
import { IconBell, IconBellOff, IconChevronDown, IconChevronUp, IconRestart, IconStop, IconTarget, IconTrash } from './icons';
import { count, formatDay, retryLabel } from './labels';
import { Loading } from './Loading';
import { CopyButton } from './Markdown';
import { toEnd } from './scrollend';

/** How often an open history is fetched again. */
const REFRESH_MS = 2000;

/** Most events an open history keeps, as many as the worker sends in one page (SPEC §5.3). */
const MAX_SUBAGENT_HISTORY = 200;

/** What a subagent's line needs to open its history (since 0.181): `load` fetches the history,
 *  only what came after event `after` when it is given; `actions` draw it as the feed does. A
 *  command's line (`kind: command`), a Monitor's, a wakeup's and a cron job's open none. */
export interface SubagentHistoryOpener {
  load(taskId: string, after?: string): Promise<SubagentHistory>;
  actions: ChatActions;
}

const PREFIX: Record<LiveKind, string> = {
  agent: 'Subagent: ',
  command: 'Command: ',
  monitor: 'Monitor: ',
  wakeup: 'Wakeup: ',
  cron: 'Cron: ',
};

/** What the line says: the word before, the task, what follows it (the task's activity, or a
 *  cron job's schedule), what stands on the right (its `.live-agents-stats` span), and whether
 *  the dot stays still (a timer waits, it does not run). */
interface Row {
  key: string;
  prefix: string;
  task: string;
  after: string;
  right: ComponentChildren;
  timer: boolean;
  /** A scheduled message's line: it opens and closes the list of the schedules. */
  schedule?: boolean;
  /** The line opens what its subagent has done under it (since 0.181). */
  history?: boolean;
  /** The trigger's line: it has the buttons of [`TriggerActions`] when the block is given them. */
  trigger?: boolean;
  /** The `task_id` its stop button stops: a `stoppable` row's. */
  stop?: string;
  /** The long-run notes about the row's task are on (`true`) or off (`false`): only a row that
   *  carries `long_run_notes`, which gets the button of [`LiveSubagents`]'s `onLongRunNotes`. */
  notes?: boolean;
}

/** What the owner does to the session's trigger from its "Armed:" row: `newUrl` asks the hub for
 *  a new URL, which replaces the old one, `disarm` removes the trigger. */
export interface TriggerActions {
  newUrl: () => Promise<TriggerUrl>;
  disarm: () => Promise<void>;
}

/** The session's goal as its banner row shows it (SPEC 0.218): `checks` and `reason` of the
 *  last "not met" as the timeline folds them; `onClear` (only where the chat takes input) clears
 *  it, `running` says the turn is stopped first. */
export interface GoalBanner {
  condition: string;
  checks: number;
  reason?: string;
  running: boolean;
  onClear?: () => Promise<void>;
}

/** A task the agent has not finished: the task list shows a row only while there is one. */
export function hasOpenTasks(tasks: readonly AgentTask[]): boolean {
  return tasks.some((t) => t.status !== 'completed');
}

/** Whether the task list was left open on this device, in whichever session. */
const TASKS_OPEN_KEY = 'hqc.tasksOpen';
function tasksLeftOpen(): boolean {
  try {
    return localStorage.getItem(TASKS_OPEN_KEY) === 'true';
  } catch {
    return false;
  }
}
function keepTasksOpen(open: boolean): void {
  try {
    localStorage.setItem(TASKS_OPEN_KEY, String(open));
  } catch {
    // Not kept: the next chat opened shows the list closed.
  }
}

/** The row of the task list, `Tasks`, a bar of a piece for each task (done ones filled, the one
 *  in progress pulsing), `3/7 · Fixing the parser`, and the list it opens: a mark and the words of
 *  each task, the active form for the one in progress; the mark says its status on hover. `open`
 *  is kept by the block, which then does not cut the list. */
function TasksRow({ tasks, open, onToggle }: { tasks: readonly AgentTask[]; open: boolean; onToggle: () => void }) {
  const doing = tasks.find((t) => t.status === 'in_progress');
  const done = tasks.filter((t) => t.status === 'completed').length;
  return (
    <li>
      <div class="live-agents-row">
        <button
          type="button"
          class="live-agents-opens"
          aria-expanded={open}
          aria-label={`Tasks: ${done} of ${tasks.length} completed${doing ? ` · ${doing.active_form ?? doing.subject}` : ''}`}
          onClick={onToggle}
        >
          <span class="pulse-dot live-agents-dot live-agents-dot-still" aria-hidden="true" />
          <span class="live-agents-kind">Tasks</span>
          <span class="live-agents-bar" aria-hidden="true">
            {tasks.map((t, i) => (
              <i key={i} class={t.status === 'completed' ? 'done' : t.status === 'in_progress' ? 'pulse doing' : ''} />
            ))}
          </span>
          <span class="live-agents-what">
            <span class="live-agents-task">{`${done}/${tasks.length}`}</span>
            {doing && ` · ${doing.active_form ?? doing.subject}`}
          </span>
          <span class="live-agents-stats" aria-hidden="true">
            {open ? '▾' : '▸'}
          </span>
        </button>
      </div>
      {open && (
        <ul class="live-agents-tasks" aria-label="The agent's tasks">
          {tasks.map((t, i) => (
            <li key={i} class={`live-agents-task-${t.status}`}>
              <span class="live-agents-mark" role="img" aria-label={taskStatusWord(t.status)} title={taskStatusWord(t.status)}>
                {taskMark(t.status)}
              </span>
              <span>{t.status === 'in_progress' ? (t.active_form ?? t.subject) : t.subject}</span>
            </li>
          ))}
        </ul>
      )}
    </li>
  );
}

/** `goal`: the row that stands before all the others and alone makes the block show.
 *  `agents`: the latest list, which came at `receivedAt` (`Date.now()`); `schedules`: the
 *  latest `schedules.live`, which came at `schedulesAt`; `onSchedules` opens and closes the
 *  schedules' list, `schedulesList` is that list while it is open (it holds the block, and shows
 *  "Scheduled: none waiting" while no message is scheduled);
 *  `asking`: the `task_id`s an open permission request names (since 0.181) with what each
 *  waits for ("waiting for permission", or "waiting for <approver>", SPEC 0.300), which its row
 *  says instead of what it does; `history`: the lines that open what their subagent has
 *  done (one at a time; it goes with its line); `now`: the clock (tests). Nothing when both
 *  lists are empty, `lead` has no row and the schedules' list is not open. A row that carries
 *  `long_run_notes` gets a bell before its stop button: it calls `onLongRunNotes` with its
 *  `task_id` and the opposite of the row's state (the notes of the worker that tell the agent
 *  the task runs long), and stays disabled until that settles; the row shows the answer with
 *  the next list. A `stoppable` row
 *  (a subagent's, a command's or a Monitor's) gets a stop button, which calls `onStop` with its
 *  `task_id` and stays disabled until that settles; the row goes when the task ends. `lead`: the
 *  rows that stand before them (the main agent's, cards.tsx `ActivityLine`), each one drawn; the
 *  block shows with only those. `tasks`: the agent's task list (`Timeline.tasks`), a row after
 *  the goal's while a task is not done. `trigger`: the session's trigger, a row before the
 *  schedules' (so that their list stays under the last of those); `triggerActions` give that row
 *  its buttons. */
export function LiveSubagents({
  goal,
  tasks = [],
  lead,
  agents,
  receivedAt,
  schedules,
  schedulesAt,
  trigger,
  triggerActions,
  onSchedules,
  schedulesList,
  asking,
  history,
  now,
  onStop,
  onLongRunNotes,
  cards,
}: {
  goal?: GoalBanner;
  tasks?: AgentTask[];
  lead?: ComponentChildren[];
  agents: LiveSubagent[];
  receivedAt: number;
  schedules: LiveSchedule[];
  schedulesAt: number;
  trigger?: SessionTrigger;
  triggerActions?: TriggerActions;
  onSchedules: () => void;
  schedulesList?: ComponentChildren;
  asking?: ReadonlyMap<string, string>;
  history?: SubagentHistoryOpener;
  now?: () => number;
  onStop?: (taskId: string) => Promise<void>;
  onLongRunNotes?: (taskId: string, on: boolean) => Promise<void>;
  /** The session's live cards, drawn before the rows. */
  cards?: ComponentChildren;
}) {
  const t = useNow(1000, agents.length + schedules.length > 0, now);
  const rows: Row[] = [
    // A subagent's line: `kind` `agent`, or none (an older worker, a value this client does not
    // know); a command's, a Monitor's, a wakeup's and a cron job's are not.
    ...agents.map((a) => ({
      ...agentRow(a, t - receivedAt, asking),
      history: !!history && (a.kind === undefined || a.kind === 'agent'),
    })),
    ...(trigger ? [triggerRow(trigger, t)] : []),
    ...schedules.map((s) => scheduleRow(s, t - schedulesAt)),
  ];
  const schedulesOpen = schedulesList !== undefined;
  // Its list is open with nothing scheduled any more: a line of its own holds it, to close it by.
  if (schedulesOpen && !schedules.length) {
    rows.push({
      key: 'schedules-none',
      prefix: 'Scheduled: ',
      task: 'none waiting',
      after: '',
      right: null,
      timer: true,
      schedule: true,
    });
  }
  const [stopping, setStopping] = useState<ReadonlySet<string>>(new Set());
  const [togglingNotes, setTogglingNotes] = useState<ReadonlySet<string>>(new Set());
  const [open, setOpen] = useState<string | null>(null);
  const [tasksOpen, setTasksOpen] = useState(tasksLeftOpen);
  const shown = open !== null && history && rows.some((r) => r.key === open && r.history) ? open : null;
  // The subagent ended: its history goes with its line, and does not open again by itself.
  useEffect(() => {
    if (open !== null && shown === null) setOpen(null);
  }, [open, shown]);
  const tasksShown = hasOpenTasks(tasks);
  const toggleTasks = () => {
    keepTasksOpen(!tasksOpen);
    setTasksOpen(!tasksOpen);
  };
  const listOpen = shown !== null || (tasksShown && tasksOpen) || schedulesOpen;
  const hasRows = rows.length > 0 || !!lead?.length || !!goal || tasksShown;
  if (!hasRows && !cards) return null;
  const stop = (id: string) => {
    setStopping((s) => new Set(s).add(id));
    void onStop!(id).finally(() =>
      setStopping((s) => {
        const left = new Set(s);
        left.delete(id);
        return left;
      }),
    );
  };
  const toggleNotes = (id: string, on: boolean) => {
    setTogglingNotes((s) => new Set(s).add(id));
    void onLongRunNotes!(id, on).finally(() =>
      setTogglingNotes((s) => {
        const left = new Set(s);
        left.delete(id);
        return left;
      }),
    );
  };
  return (
    <section class="live-agents" aria-label="What the agent, its subagents and commands do now, and timers">
      {cards}
      {hasRows && (
        <ul class={listOpen ? 'live-agents-list live-agents-list-open' : 'live-agents-list'}>
          {goal && <GoalRow goal={goal} />}
          {tasksShown && <TasksRow tasks={tasks} open={tasksOpen} onToggle={toggleTasks} />}
          {lead}
          {rows.map((r) => {
            const line = (
              <>
                <span class={`pulse-dot live-agents-dot ${r.timer ? 'live-agents-dot-still' : ''}`} aria-hidden="true" />
                <span class="live-agents-what">
                  <RowText row={r} />
                </span>
                {r.right}
              </>
            );
            // Beside the line that opens the history, not in it: a button holds no other.
            const stopButton = r.stop && onStop && (
              <button
                type="button"
                class="icon-btn live-agents-stop"
                aria-label="Stop this task"
                aria-describedby={`live-task-${r.key}`}
                title="Stop this task"
                disabled={stopping.has(r.stop)}
                onClick={() => stop(r.stop!)}
              >
                <IconStop size={10} />
              </button>
            );
            // The label stays; `aria-pressed` says the notes are off.
            const notesButton = r.notes !== undefined && onLongRunNotes && (
              <button
                type="button"
                class="icon-btn live-agents-stop"
                aria-label="Don't remind the agent that this task runs long"
                aria-describedby={`live-task-${r.key}`}
                aria-pressed={!r.notes}
                title={r.notes ? "Don't remind the agent that this task runs long" : 'Remind the agent that this task runs long'}
                disabled={togglingNotes.has(r.key)}
                onClick={() => toggleNotes(r.key, !r.notes)}
              >
                {r.notes ? <IconBell size={12} /> : <IconBellOff size={12} />}
              </button>
            );
            if (r.trigger && triggerActions) return <TriggerItem key={r.key} line={line} actions={triggerActions} />;
            return (
              <li key={r.key}>
                <div class="live-agents-row">
                  {r.history ? (
                    <button
                      type="button"
                      class="live-agents-opens"
                      aria-expanded={shown === r.key}
                      onClick={() => setOpen((o) => (o === r.key ? null : r.key))}
                    >
                      {line}
                    </button>
                  ) : r.schedule ? (
                    <button
                      type="button"
                      class="live-agents-opens"
                      aria-expanded={schedulesOpen}
                      title={schedulesOpen ? 'Hide the scheduled messages' : 'Show the scheduled messages'}
                      onClick={onSchedules}
                    >
                      {line}
                    </button>
                  ) : (
                    line
                  )}
                  {notesButton}
                  {stopButton}
                </div>
                {shown === r.key && history && <HistoryPanel taskId={r.key} history={history} />}
              </li>
            );
          })}
          {/* After the rows, so under the last "Scheduled:" line, as those come last; an item of its
              own, so that the list, its scroll and its focus stay while those lines come and go. */}
          {schedulesOpen && <li key="schedules-list">{schedulesList}</li>}
        </ul>
      )}
    </section>
  );
}

/** The goal's row: a target, "Goal:" and the condition on one line, the checks so far, a
 *  chevron that opens the whole condition and the reason of the last "not met", and Clear. */
function GoalRow({ goal }: { goal: GoalBanner }) {
  const [open, setOpen] = useState(false);
  const [clearing, setClearing] = useState(false);
  const clear = () => {
    setClearing(true);
    void goal.onClear!().finally(() => setClearing(false));
  };
  return (
    <li class="live-goal">
      <div class="live-agents-row live-goal-row">
        <span class="live-goal-icon" aria-hidden="true">
          <IconTarget size={13} />
        </span>
        <span class="live-agents-what">
          <span class="live-agents-kind">Goal: </span>
          <span class="live-agents-task">{goal.condition}</span>
        </span>
        {goal.checks > 0 && <span class="live-agents-stats">{count(goal.checks, 'check')}</span>}
        <button
          type="button"
          class="icon-btn live-agents-stop"
          aria-label="Show the whole goal"
          aria-expanded={open}
          title={open ? 'Hide the whole goal' : 'Show the whole goal'}
          onClick={() => setOpen(!open)}
        >
          {open ? <IconChevronUp size={12} /> : <IconChevronDown size={12} />}
        </button>
        {goal.onClear && (
          <button
            type="button"
            class="icon-btn live-agents-stop"
            aria-label="Clear goal"
            title={goal.running ? 'Stop the turn and clear the goal' : 'Clear the goal'}
            disabled={clearing}
            onClick={clear}
          >
            <IconTrash size={12} />
          </button>
        )}
      </div>
      {open && (
        <div class="live-goal-detail">
          <p>{goal.condition}</p>
          {goal.reason && <p class="live-goal-reason">Last check: {goal.reason}</p>}
        </div>
      )}
    </li>
  );
}

/** The "Armed:" row with its buttons: "New URL" shows the URL the hub made under the line, with
 *  Copy (the old one no longer works); "Disarm" asks first. The row goes with the session's
 *  next update. A URL that is a path is the hub's address before it. */
function TriggerItem({ line, actions }: { line: ComponentChildren; actions: TriggerActions }) {
  const [busy, setBusy] = useState(false);
  const [url, setUrl] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const run = async (fn: () => Promise<void>) => {
    setBusy(true);
    setError(null);
    try {
      await fn();
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setBusy(false);
    }
  };
  const newUrl = () =>
    run(async () => {
      const made = await actions.newUrl();
      setUrl(made.hook_url.startsWith('/') ? `${location.origin}${made.hook_url}` : made.hook_url);
    });
  const disarm = () => {
    if (!confirm('Disarm this session? Its URL stops working and the memory of its runs is deleted.')) return;
    void run(actions.disarm);
  };
  return (
    <li class="live-trigger">
      <div class="live-agents-row">
        {line}
        <button
          type="button"
          class="icon-btn live-agents-stop"
          aria-label="New URL"
          title="Make a new URL: the old one stops working"
          disabled={busy}
          onClick={() => void newUrl()}
        >
          <IconRestart size={12} />
        </button>
        <button
          type="button"
          class="icon-btn live-agents-stop"
          aria-label="Disarm"
          title="Disarm: the URL stops working"
          disabled={busy}
          onClick={disarm}
        >
          <IconTrash size={12} />
        </button>
      </div>
      {url && (
        <div class="live-trigger-url">
          <code>{url}</code>
          <CopyButton text={url} withText />
        </div>
      )}
      {error && <div class="live-agents-note live-schedules-note">{error}</div>}
    </li>
  );
}

function RowText({ row }: { row: Row }) {
  return (
    <>
      {row.prefix && <span class="live-agents-kind">{row.prefix}</span>}
      <span class="live-agents-task" id={`live-task-${row.key}`}>
        {row.task}
      </span>
      {row.after}
    </>
  );
}

/** `age`: how long the list has been here; `asking`: as for `LiveSubagents`. */
function agentRow(a: LiveSubagent, age: number, asking?: ReadonlyMap<string, string>): Row {
  const waits = a.kind === 'wakeup' || a.kind === 'cron';
  const activity = activityOf(a);
  return {
    key: a.task_id,
    prefix: a.kind ? PREFIX[a.kind] : '',
    task: a.description,
    // A cron job's schedule is a part of what it is, not what it does now.
    after: asking?.has(a.task_id)
      ? `: ${asking.get(a.task_id)}`
      : a.retry
        ? `: ${retryLabel(a.retry)}`
        : activity
          ? `${a.kind === 'cron' ? ' · ' : ': '}${activity}`
          : '',
    right: waits ? (
      <span class="live-agents-stats">{countdown(a.due_in_ms, age)}</span>
    ) : (
      <Stats cls="live-agents-stats" a={a} ms={a.duration_ms + Math.max(0, age)} />
    ),
    timer: waits,
    stop: a.stoppable ? a.task_id : undefined,
    notes: a.long_run_notes,
  };
}

function scheduleRow(s: LiveSchedule, age: number): Row {
  return {
    key: s.schedule_id,
    prefix: 'Scheduled: ',
    task: s.message,
    after: '',
    right: <span class="live-agents-stats">{countdown(s.due_in_ms, age)}</span>,
    timer: true,
    schedule: true,
  };
}

/** "Armed: webhook · cron 0 9 * * 1-5 · next today at 09:00": what wakes the session; the dot
 *  pulses while a run is under way. */
function triggerRow(tr: SessionTrigger, now: number): Row {
  const parts = [tr.cron && `cron ${tr.cron}`, tr.next_run && `next ${formatDay(tr.next_run, now)}`];
  return {
    key: 'trigger',
    trigger: true,
    prefix: 'Armed: ',
    task: 'webhook',
    after: parts.map((p) => (p ? ` · ${p}` : '')).join(''),
    right: null,
    timer: !tr.running,
  };
}

/** `in 12m 34s` until the fire, `due` once it is; nothing when its time is not known. */
function countdown(dueInMs: number | undefined, age: number): string {
  if (dueInMs === undefined) return '';
  const left = dueInMs - Math.max(0, age);
  return left > 0 ? `in ${elapsed(left)}` : 'due';
}

/** What subagent `taskId` has done, newest at the bottom, fetched again `REFRESH_MS` after each
 *  answer while it is open and the page is not hidden, and at once when the page is shown again,
 *  each time only what came after its last event; it stays at the bottom while the user has not
 *  scrolled up. */
function HistoryPanel({ taskId, history }: { taskId: string; history: SubagentHistoryOpener }) {
  const [page, setPage] = useState<SubagentHistory | null>(null);
  const [error, setError] = useState<string | null>(null);
  // The page shown, for the fetches: its last event is where the next one goes on from.
  const held = useRef<SubagentHistory | null>(null);
  // The chat makes a new opener on every render: the fetches follow the line, not it.
  const load = useRef(history.load);
  load.current = history.load;
  useEffect(() => {
    let alive = true;
    let busy = false;
    let next: ReturnType<typeof setTimeout> | undefined;
    const get = () => {
      clearTimeout(next);
      busy = true;
      void load
        .current(taskId, held.current?.events.at(-1)?.event_id)
        .then(
          (p) => {
            if (!alive) return;
            held.current = held.current && p.continues ? appended(held.current, p) : p;
            setPage(held.current);
            setError(null);
          },
          (e: Error) => {
            if (alive) setError(e.message);
          },
        )
        .finally(() => {
          busy = false;
          // Not while the page is hidden: shown again, it is fetched at once.
          if (alive) next = setTimeout(() => !document.hidden && get(), REFRESH_MS);
        });
    };
    const shown = () => {
      if (!document.hidden && !busy) get();
    };
    get();
    document.addEventListener('visibilitychange', shown);
    return () => {
      alive = false;
      clearTimeout(next);
      document.removeEventListener('visibilitychange', shown);
    };
  }, [taskId]);
  // Its own timeline: the calls find their results in it. The events come without `seq`; their
  // order is it, and their ids keep the rows in place as the window moves.
  const feed = useMemo(() => {
    const tl = new Timeline();
    const events = (page?.events ?? []).map((e, i) => ({ ...e, seq: i + 1 }));
    tl.applyAll(events);
    const items = events.map((e): Item => ({ kind: 'event', key: e.event_id, event: e }));
    return { timeline: tl, blocks: buildFeed(items, tl, history.actions.thinking) };
  }, [page, history.actions.thinking]);
  const box = useRef<HTMLDivElement>(null);
  // The block at the top of the box that keeps its end at the box's end (`toEnd`).
  const trim = useRef<HTMLDivElement>(null);
  const stick = useRef(true);
  const lastTop = useRef(0);
  useLayoutEffect(() => {
    const el = box.current;
    if (!el || !page) return;
    // With no step yet it shows the prompt from its start, and a prompt taller than the box lets
    // go of the bottom while the box is not at it: the first steps come while it is read. A
    // scroll to the bottom, before them or after, follows them (the margin is `onScroll`'s).
    if (!page.events.length) {
      if (el.scrollHeight - el.scrollTop - el.clientHeight >= 24) stick.current = false;
      return;
    }
    if (stick.current) toEnd(el, trim.current);
  });
  return (
    <div
      class="live-agents-history"
      ref={box}
      role="region"
      aria-label="What the subagent has done"
      onScroll={(e) => {
        // As the feed: only a move up lets go of the bottom.
        const el = e.currentTarget as HTMLDivElement;
        const near = el.scrollHeight - el.scrollTop - el.clientHeight < 24;
        if (near || el.scrollTop < lastTop.current) stick.current = near;
        lastTop.current = el.scrollTop;
      }}
    >
      <div ref={trim} aria-hidden="true" />
      {page && !page.events.length && !page.task && <div class="live-agents-note">Nothing yet.</div>}
      {!page && !error && (
        <div class="live-agents-note">
          <Loading />
        </div>
      )}
      {error && <div class="live-agents-note">{error}</div>}
      <div class="feed live-agents-feed">
        {/* In the feed, as the steps: its text is quoted as theirs is (selection.ts), the notes
            are not. */}
        {page?.task && (
          <div class="live-agents-prompt">
            <div class="live-agents-note">Prompt</div>
            <SubagentPrompt text={page.task} />
          </div>
        )}
        {page?.truncated && <div class="live-agents-note">Earlier steps are not shown.</div>}
        <FeedBlocks blocks={feed.blocks} // Its events are numbered by their place here, not the session's `seq`: no reactions on its text.
        actions={{ ...history.actions, timeline: feed.timeline, react: undefined, reactionJump: undefined }} />
      </div>
    </div>
  );
}

/** `page` with the events of `more`, a reply with `continues` (it has no task: `page` keeps its
 *  own), after it: an event it already shows is not added again, only the newest
 *  `MAX_SUBAGENT_HISTORY` stay, and it is `truncated` when it dropped any or already was. Nothing
 *  new: `page` itself. */
function appended(page: SubagentHistory, more: SubagentHistory): SubagentHistory {
  const shown = new Set(page.events.map((e) => e.event_id));
  const added = more.events.filter((e) => !shown.has(e.event_id));
  if (!added.length) return page;
  const events = [...page.events, ...added];
  const drop = Math.max(0, events.length - MAX_SUBAGENT_HISTORY);
  return { events: events.slice(drop), truncated: page.truncated || drop > 0, task: page.task };
}

/** What the subagent does now, none when it says nothing past its task: after a call of a tool
 *  that does not describe itself (ToolSearch, an MCP tool), the CLI (2.1.312) sends the task
 *  itself as what it does now. Also the status line of its card in the feed (cards.tsx). */
export function activityOf(a: Pick<LiveSubagent, 'description' | 'activity'>): string | undefined {
  return a.activity && a.activity !== a.description ? a.activity : undefined;
}

/** `155.3k tokens · 188 tools · 4m 13s`; what the subagent has not reported yet is left out,
 *  and the run time without `ms`. Also the status line of its card in the feed, its end card
 *  and the end of a task's line (cards.tsx). */
export function stats(a: Pick<LiveSubagent, 'total_tokens' | 'tool_uses'>, ms?: number): string {
  const parts: string[] = [];
  if (a.total_tokens !== undefined) parts.push(`${tokens(a.total_tokens)} tokens`);
  if (a.tool_uses !== undefined) parts.push(count(a.tool_uses, 'tool'));
  if (ms !== undefined) parts.push(elapsed(ms));
  return parts.join(' · ');
}

/** `stats(a, ms)` in a span of class `cls`, after `lead`: a phone hides the word "tokens"
 *  (`.stats-word`) and the tool calls with their separator (`.stats-tools`, styles.css) for the
 *  room of the task, and keeps `155.3k · 4m 13s`; with only the tool calls, the whole span. */
export function Stats({
  cls,
  a,
  ms,
  lead = '',
}: {
  cls: string;
  a: Pick<LiveSubagent, 'total_tokens' | 'tool_uses'>;
  ms?: number;
  lead?: string;
}) {
  const shown = a.total_tokens !== undefined || ms !== undefined;
  // The separator that goes with the tool calls is hidden with them: before them after the
  // tokens, after them before the run time when they come first.
  const tools =
    a.tool_uses === undefined
      ? null
      : a.total_tokens !== undefined
        ? ` · ${count(a.tool_uses, 'tool')}`
        : `${count(a.tool_uses, 'tool')}${ms !== undefined ? ' · ' : ''}`;
  return (
    <span class={shown ? cls : `${cls} stats-tools`}>
      {lead}
      {a.total_tokens !== undefined && (
        <>
          {tokens(a.total_tokens)}
          <span class="stats-word"> tokens</span>
        </>
      )}
      {tools !== null && <span class="stats-tools">{tools}</span>}
      {ms !== undefined && `${a.total_tokens !== undefined ? ' · ' : ''}${elapsed(ms)}`}
    </span>
  );
}

/** As VS Code shows them: `950`, `155.3k`, `1.2M`. */
function tokens(n: number): string {
  if (n < 1000) return String(n);
  return n < 1_000_000 ? `${(n / 1000).toFixed(1)}k` : `${(n / 1_000_000).toFixed(1)}M`;
}

/** `13s`, `4m 13s`, `1h 4m 13s`. */
export function elapsed(ms: number): string {
  const s = Math.max(0, Math.floor(ms / 1000));
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  if (h) return `${h}h ${m}m ${s % 60}s`;
  return m ? `${m}m ${s % 60}s` : `${s % 60}s`;
}
