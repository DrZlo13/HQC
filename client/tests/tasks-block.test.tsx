// @vitest-environment happy-dom
// The agent's task list calls as a block of the feed (SPEC §6, since 0.329): the calls of
// TodoWrite, TaskCreate, TaskUpdate, TaskList and TaskGet leave the runs of tool calls, the list
// around each call comes from the `tasks` events the timeline keeps by `seq`, and the block's
// head and rows say what the calls changed.

import { afterEach, describe, expect, it, vi } from 'vitest';
import { render } from 'preact';
import { act } from 'preact/test-utils';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { parseEvent, type AgentTask, type HqcEvent, type ToolResult } from '../src/proto';
import { Timeline } from '../src/timeline';
import { ChatItems, type ChatActions } from '../src/ui/cards';
import {
  buildFeed,
  diffTasks,
  mergeTaskEffects,
  taskEffect,
  taskListAfter,
  taskParts,
  taskRowParts,
  taskTool,
  type Block,
} from '../src/ui/feed';

const WIRE = join(import.meta.dirname, '../../crates/hqc-proto/examples/wire');
const CSS = readFileSync(join(import.meta.dirname, '../src/styles.css'), 'utf8');
const ev = (name: string, patch: (e: any) => void): HqcEvent => {
  const e = JSON.parse(readFileSync(join(WIRE, `${name}.json`), 'utf8'));
  patch(e);
  return parseEvent(e);
};
const id = (seq: number) => `0199f3a2-7c10-7000-8000-${String(seq).padStart(12, '0')}`;
const at = (seq: number) => new Date(Date.parse('2026-10-22T10:00:00Z') + seq * 1000).toISOString();
const base = (seq: number) => (e: any) => {
  e.seq = seq;
  e.event_id = id(seq);
  e.ts = at(seq);
};
const call = (seq: number, tool: string, args: object | string) =>
  ev('event.tool.call', (e) => {
    base(seq)(e);
    e.payload = { call_id: `c${seq}`, tool, args_preview: typeof args === 'string' ? args : JSON.stringify(args) };
  });
const result = (seq: number, forSeq: number, text: string, error = false) =>
  ev('event.tool.result', (e) => {
    base(seq)(e);
    e.payload = { call_id: `c${forSeq}`, result_preview: text, error, ...(error ? { error_text: text } : {}) };
  });
const tasks = (seq: number, items: AgentTask[]) =>
  ev('event.tool.call', (e) => {
    base(seq)(e);
    e.type = 'tasks';
    e.payload = { items };
  });
const t = (subject: string, status: AgentTask['status'], active_form?: string): AgentTask => ({ subject, status, active_form });
const agentText = (seq: number, text: string) =>
  ev('event.agent.message', (e) => {
    base(seq)(e);
    e.payload = { text, final: false };
  });

const timelineOf = (events: HqcEvent[]) => {
  const timeline = new Timeline();
  for (const e of events) timeline.apply(e);
  return timeline;
};
const kinds = (blocks: Block[]) => blocks.map((b) => b.kind);

describe('Timeline.tasksAround', () => {
  it('is the call\'s own `tasks` event: the last one below the result with no result between, and the one before it', () => {
    const tl = timelineOf([tasks(1, [t('A', 'pending')]), tasks(5, [t('A', 'completed')]), tasks(9, [t('Nine', 'pending')])]);
    const around = tl.tasksAround(6);
    expect(around.own).toBe(true);
    expect(around.before?.[0].status).toBe('pending');
    expect(around.after?.[0].status).toBe('completed');
    // `tasks` still means the newest.
    expect(tl.tasks[0].subject).toBe('Nine');
  });

  it('is the last event for both lists when a result lies between it and this one: the call changed nothing', () => {
    const tl = timelineOf([tasks(1, [t('A', 'pending')]), call(2, 'TaskList', {}), result(3, 2, ''), call(4, 'TaskGet', {}), result(5, 4, '')]);
    expect(tl.tasksAround(5)).toEqual({ own: false, before: [t('A', 'pending')], after: [t('A', 'pending')] });
    // No event below: no list at all.
    expect(timelineOf([tasks(9, [t('A', 'pending')])]).tasksAround(5)).toEqual({ own: false });
  });

  it('says the list before is empty when the history is loaded from its start, else unknown', () => {
    const tl = timelineOf([tasks(3, [t('A', 'pending')])]);
    expect(tl.olderFrom).toBe(0);
    expect(tl.tasksAround(4)).toEqual({ own: true, before: [], after: [t('A', 'pending')] });
    tl.olderFrom = 1;
    expect(tl.tasksAround(4).before).toBeUndefined();
  });

  it('counts an event it already has once, redraws the feed for a new one, and forgets on clear', () => {
    const tl = timelineOf([tasks(3, [t('Three', 'pending')])]);
    const rev = tl.revision;
    tl.apply(tasks(3, [t('Three', 'pending')]));
    expect(tl.revision).toBe(rev);
    tl.apply(tasks(5, [t('Five', 'pending')]));
    expect(tl.revision).toBeGreaterThan(rev);
    tl.clear();
    expect(tl.tasksAround(100)).toEqual({ own: false });
  });
});

describe('the feed of task calls', () => {
  it('takes the calls of the task tools out of the runs and makes one block of those that follow each other', () => {
    const tl = timelineOf([
      call(1, 'Bash', { command: 'ls' }),
      result(2, 1, 'a'),
      call(3, 'TaskCreate', { subject: 'One' }),
      tasks(4, [t('One', 'pending')]),
      result(5, 3, 'Task #1 created successfully: One'),
      call(6, 'TaskCreate', { subject: 'Two' }),
      result(7, 6, 'Task #2 created successfully: Two'),
      call(8, 'TaskList', {}),
      result(9, 8, ''),
      call(10, 'Read', { file_path: '/a' }),
      result(11, 10, 'x'),
      call(12, 'TodoWrite', { todos: [] }),
      result(13, 12, 'ok'),
    ]);
    const blocks = buildFeed(tl.items(), tl, 'separate');
    expect(kinds(blocks)).toEqual(['tools', 'tasks', 'tools', 'tasks']);
    expect((blocks[1] as Extract<Block, { kind: 'tasks' }>).rows.map((r) => r.call.payload.tool)).toEqual(['TaskCreate', 'TaskCreate', 'TaskList']);
    expect(taskTool('TaskGet')).toBe(true);
    expect(taskTool('Bash')).toBe(false);
  });

  it('is broken by anything the feed draws between the calls, a message for one', () => {
    const tl = timelineOf([call(1, 'TaskList', {}), agentText(2, 'Hmm'), call(3, 'TaskList', {})]);
    expect(kinds(buildFeed(tl.items(), tl, 'separate'))).toEqual(['tasks', 'agent', 'tasks']);
  });

  it('lets the request card of a task call take the call out of the block, as it does of a run', () => {
    const tl = timelineOf([
      call(1, 'TaskUpdate', { taskId: '1', status: 'completed' }),
      ev('event.approval.request', (e) => {
        base(2)(e);
        e.payload.tool = 'TaskUpdate';
        e.payload.request_id = 'r1';
      }),
    ]);
    const blocks = buildFeed(tl.items(), tl, 'separate');
    expect(kinds(blocks)).toEqual(['approval']);
    expect((blocks[0] as Extract<Block, { kind: 'approval' }>).call?.payload.tool).toBe('TaskUpdate');
  });
});

describe('what a task call did', () => {
  const ok = (text = ''): ToolResult => ({ call_id: 'c', result_preview: text, error: false, artifact_ids: [] });
  const bad = (text: string): ToolResult => ({ call_id: 'c', result_preview: text, error: true, error_text: text, artifact_ids: [] });
  const todo = (...items: [string, string][]) => JSON.stringify({ todos: items.map(([content, status]) => ({ content, status, activeForm: `${content}…` })) });
  const text = (parts: { text: string; status?: string }[] | undefined) => parts?.map((p) => (p.status ? `${p.status}:` : '') + p.text).join(' | ');

  it('names the task a TaskCreate made from its result, else from its arguments', () => {
    expect(text(taskRowParts('TaskCreate', '{"subject":"From args"}', ok('Task #3 created successfully: From result'), undefined, undefined))).toBe('From result');
    expect(text(taskRowParts('TaskCreate', '{"subject":"From args"}', ok('done'), undefined, undefined))).toBe('From args');
    expect(text(taskRowParts('TaskCreate', '{"subject":"From args"}', undefined, undefined, undefined))).toBe('From args');
  });

  it('names the task a TaskUpdate changed from where the lists differ, then from its arguments, then by its id', () => {
    const before = [t('A', 'pending'), t('B', 'in_progress'), t('C', 'pending')];
    const after = [t('A', 'pending'), t('B', 'completed'), t('C', 'pending')];
    const args = '{"taskId":"2","status":"completed","subject":"From args"}';
    expect(text(taskRowParts('TaskUpdate', args, ok(), before, after))).toBe('completed:B');
    expect(text(taskRowParts('TaskUpdate', args, ok(), undefined, after))).toBe('completed:From args');
    expect(text(taskRowParts('TaskUpdate', '{"taskId":"2","status":"in_progress"}', ok(), before, before))).toBe('in_progress:#2');
    // A delete: the task is in the list before only.
    expect(text(taskRowParts('TaskUpdate', '{"taskId":"2","status":"deleted"}', ok(), before, [before[0], before[2]]))).toBe('deleted:B');
    // The last task deleted.
    expect(text(taskRowParts('TaskUpdate', '{"taskId":"3","status":"deleted"}', ok(), before, before.slice(0, 2)))).toBe('deleted:C');
    // No status: the subject alone.
    expect(text(taskRowParts('TaskUpdate', '{"taskId":"2","description":"x"}', ok(), before, [before[0], { ...before[1], subject: 'B2' }, before[2]]))).toBe('B2');
  });

  it('says what a TodoWrite changed: its todos against the list before it, tasks matched by subject', () => {
    const before = [t('A', 'in_progress'), t('B', 'pending')];
    const args = todo(['A', 'completed'], ['B', 'in_progress'], ['C', 'pending'], ['D', 'pending']);
    expect(text(taskRowParts('TodoWrite', args, ok(), before, taskListAfter('TodoWrite', args, false, undefined)))).toBe('2 tasks planned | completed:A | in_progress:B');
    expect(text(taskRowParts('TodoWrite', todo(['A', 'in_progress'], ['B', 'pending'], ['C', 'pending']), ok(), before, undefined))).toBe('');
    expect(taskParts({ planned: 1, moves: [] }, false)[0].text).toBe('1 task planned');
    expect(taskParts({ planned: 5, moves: [] }, true)[0].text).toBe('5 planned');
  });

  it('takes the list a TodoWrite left from its own event, else the snapshot, else its todos', () => {
    const args = todo(['A', 'completed'], ['B', 'pending']);
    const own = [t('Own', 'pending')];
    const snap = [t('Snap', 'pending')];
    expect(taskListAfter('TodoWrite', args, true, own)).toBe(own);
    // Its own event is empty: it completed every todo, and the list it left is its todos.
    expect(taskListAfter('TodoWrite', args, true, [])?.map((x) => x.subject)).toEqual(['A', 'B']);
    // No event of its own: the list before its result.
    expect(taskListAfter('TodoWrite', args, false, snap)).toBe(snap);
    // No list known at all: its todos.
    expect(taskListAfter('TodoWrite', args, false, undefined)?.map((x) => x.status)).toEqual(['completed', 'pending']);
    // Not its todos, and not a TodoWrite: the snapshot.
    expect(taskListAfter('TodoWrite', '{"nothing":1}', true, [])).toEqual([]);
    expect(taskListAfter('TaskUpdate', '{"todos":[]}', true, [])).toEqual([]);
  });

  it('says #id for a TaskGet and nothing for a TaskList', () => {
    expect(text(taskRowParts('TaskGet', '{"taskId":"4"}', ok(), undefined, undefined))).toBe('#4');
    expect(taskRowParts('TaskList', '{}', ok(), undefined, undefined)).toEqual([]);
  });

  it('leaves a failed call to the usual line and the error, and counts it as no change', () => {
    expect(taskRowParts('TaskUpdate', '{"taskId":"9","status":"completed"}', bad('No such task'), undefined, undefined)).toBeUndefined();
    expect(taskEffect('TaskCreate', '{"subject":"A"}', bad('no'), undefined, undefined)).toEqual({ planned: 0, moves: [] });
  });

  it('merges the effects of calls, and diffs by subject in order', () => {
    const a = taskEffect('TaskCreate', '{"subject":"A"}', ok(), undefined, undefined);
    const b = taskEffect('TaskUpdate', '{"taskId":"1","status":"completed","subject":"A"}', ok(), undefined, undefined);
    expect(mergeTaskEffects([a, a, b])).toEqual({ planned: 2, moves: [{ status: 'completed', subject: 'A' }] });
    expect(diffTasks([t('A', 'pending'), t('A', 'pending')], [t('A', 'completed'), t('A', 'pending'), t('A', 'pending')])).toEqual({ added: [2], moved: [0] });
    // The list before not known: nothing can be said of what changed.
    expect(diffTasks(undefined, [t('A', 'pending')])).toEqual({ added: [], moved: [] });
    expect(diffTasks([], [t('A', 'pending')])).toEqual({ added: [0], moved: [] });
  });
});

describe('the block drawn', () => {
  let root: HTMLElement;
  afterEach(() => {
    if (root) render(null, root);
    document.body.innerHTML = '';
    vi.unstubAllGlobals();
  });
  const show = (events: HqcEvent[]) => {
    const timeline = timelineOf(events);
    const actions = { timeline, thinking: 'separate', approve: vi.fn(), answer: vi.fn(), resend: vi.fn(), discard: vi.fn(), openArtifact: vi.fn() } as unknown as ChatActions;
    root = document.createElement('div');
    document.body.appendChild(root);
    const draw = () => act(() => render(<ChatItems items={timeline.items()} actions={actions} />, root));
    draw();
    return { timeline, draw };
  };
  const head = () => root.querySelector('.tasks-block > .tool-group-head') as HTMLElement;
  // The text a sighted reader gets: without what is only for a screen reader.
  const seen = (el: Element) => {
    const copy = el.cloneNode(true) as Element;
    copy.querySelectorAll('.visually-hidden').forEach((x) => x.remove());
    return copy.textContent ?? '';
  };
  const headText = () => [...head().children].map(seen).filter(Boolean).join('|');
  const rowLines = () =>
    [...root.querySelectorAll('.tasks-block .tool-row summary')].map(
      (s) => `${s.querySelector('.tool-name')!.textContent}: ${seen(s.querySelector('.tool-line')!)}`,
    );

  const plan = [
    call(1, 'TodoWrite', { todos: ['A', 'B', 'C'].map((content) => ({ content, status: 'pending', activeForm: content })) }),
    tasks(2, [t('A', 'pending'), t('B', 'pending'), t('C', 'pending')]),
    result(3, 1, 'ok'),
  ];

  it('says "5 planned" and "k of n" in its head, and no run draws the calls', () => {
    show([
      call(1, 'TodoWrite', { todos: ['A', 'B', 'C', 'D', 'E'].map((content) => ({ content, status: 'pending', activeForm: content })) }),
      tasks(2, ['A', 'B', 'C', 'D', 'E'].map((s) => t(s, 'pending'))),
      result(3, 1, 'ok'),
    ]);
    expect(headText()).toBe('Tasks|5 planned|0 of 5');
    expect(root.querySelector('.tool-stats')).toBeNull();
    expect(head().getAttribute('aria-expanded')).toBe('false');
    expect(root.querySelector('.tasks-block .tool-group-body')).toBeNull();
  });

  it('names the tasks whose status calls set, led by their marks, and "k of n" is of the list after the last call', () => {
    show([
      ...plan,
      call(4, 'TaskUpdate', { taskId: '1', status: 'completed' }),
      tasks(5, [t('A', 'completed'), t('B', 'pending'), t('C', 'pending')]),
      result(6, 4, 'Updated task #1 status'),
      call(7, 'TaskUpdate', { taskId: '2', status: 'in_progress' }),
      tasks(8, [t('A', 'completed'), t('B', 'in_progress'), t('C', 'pending')]),
      result(9, 7, 'Updated task #2 status'),
    ]);
    expect(headText()).toBe('Tasks|3 planned · ✓ A · ◐ B|1 of 3');
  });

  it('shows the tools the calls called, and no count, when nothing changed and no list is known', () => {
    show([call(1, 'TaskList', {}), result(2, 1, ''), call(3, 'TaskGet', { taskId: '1' }), result(4, 3, '')]);
    expect(headText()).toBe('Tasks|(TaskList, TaskGet)');
  });

  it('opens to a row per call and a row to the list after it, the task the call changed in bold with its tag', async () => {
    show([
      ...plan,
      call(4, 'TaskUpdate', { taskId: '2', status: 'in_progress' }),
      tasks(5, [t('A', 'pending'), t('B', 'in_progress'), t('C', 'pending')]),
      result(6, 4, 'Updated task #2 status'),
    ]);
    await act(() => head().click());
    expect(head().getAttribute('aria-expanded')).toBe('true');
    expect(rowLines()).toEqual(['TodoWrite: 3 tasks planned', 'TaskUpdate: ◐ B']);
    const rows = [...root.querySelectorAll<HTMLDetailsElement>('.tasks-block .tool-row')];
    await act(() => {
      rows[1].open = true;
    });
    const items = [...rows[1].querySelectorAll('.task-list li')];
    expect(items.map(seen)).toEqual(['○A', '◐Bstarted', '○C']);
    expect(items.map((li) => li.classList.contains('task-changed'))).toEqual([false, true, false]);
    expect(rows[1].textContent).toContain('The list after this call');
    // The plan's row: every task added.
    expect([...rows[0].querySelectorAll('.task-tag')].map((x) => x.textContent)).toEqual(['added', 'added', 'added']);
  });

  it('opens a TaskCreate to its description, and a call with no list known or a failed one to its arguments', async () => {
    show([
      call(1, 'TaskCreate', { subject: 'Fix it', description: 'Make it work' }),
      tasks(2, [t('Fix it', 'pending')]),
      result(3, 1, 'Task #1 created successfully: Fix it'),
      call(4, 'TaskGet', { taskId: '9' }),
      result(5, 4, 'Task #9 not found', true),
    ]);
    await act(() => head().click());
    const rows = [...root.querySelectorAll<HTMLDetailsElement>('.tasks-block .tool-row')];
    expect(rows[0].textContent).toContain('Make it work');
    expect(rows[0].textContent).toContain('The list after this call');
    expect(rows[1].classList.contains('tool-error')).toBe(true);
    expect(rows[1].querySelector('.task-list')).toBeNull();
    expect(rows[1].textContent).toContain('Arguments');
    expect(rows[1].textContent).toContain('Task #9 not found');
    // A failed call's line is the usual one.
    expect(rows[1].querySelector('.tool-line')!.className).toContain('mono');
  });

  it('opens the row of a lone call at once, its line kept (the head has no state or time); a call that joins comes folded', async () => {
    const { timeline, draw } = show(plan);
    await act(() => head().click());
    const lone = root.querySelector<HTMLDetailsElement>('.tasks-block .tool-row')!;
    expect(lone.open).toBe(true);
    expect(lone.classList.contains('tool-row-bare')).toBe(false);
    expect(lone.textContent).toContain('The list after this call');
    expect(rowLines()).toEqual(['TodoWrite: 3 tasks planned']);
    for (const e of [
      call(4, 'TaskUpdate', { taskId: '2', status: 'in_progress' }),
      tasks(5, [t('A', 'pending'), t('B', 'in_progress'), t('C', 'pending')]),
      result(6, 4, 'Updated task #2 status'),
    ])
      timeline.apply(e);
    draw();
    const rows = [...root.querySelectorAll<HTMLDetailsElement>('.tasks-block .tool-row')];
    expect(rows[0]).toBe(lone);
    expect(rows.map((r) => r.open)).toEqual([true, false]);
  });

  it('keeps each call of several in one response to its own task: "Bash, TaskUpdate A, TaskUpdate B" in the worker\'s order', async () => {
    show([
      tasks(1, [t('A', 'pending'), t('B', 'pending')]),
      call(2, 'Bash', { command: 'ls' }),
      call(3, 'TaskUpdate', { taskId: '1', status: 'completed' }),
      call(4, 'TaskUpdate', { taskId: '2', status: 'in_progress' }),
      result(5, 2, 'a'),
      tasks(6, [t('A', 'completed'), t('B', 'pending')]),
      result(7, 3, 'Updated task #1 status'),
      tasks(8, [t('A', 'completed'), t('B', 'in_progress')]),
      result(9, 4, 'Updated task #2 status'),
    ]);
    expect(headText()).toBe('Tasks|✓ A · ◐ B|1 of 2');
    await act(() => head().click());
    expect(rowLines()).toEqual(['TaskUpdate: ✓ A', 'TaskUpdate: ◐ B']);
    const rows = [...root.querySelectorAll<HTMLDetailsElement>('.tasks-block .tool-row')];
    await act(() => {
      rows[1].open = true;
    });
    const items = [...rows[1].querySelectorAll('.task-list li')];
    expect(items.map(seen)).toEqual(['✓A', '◐Bstarted']);
    expect(items.map((li) => li.classList.contains('task-changed'))).toEqual([false, true]);
  });

  it('tags in a row only the task of its own call when two TaskCreate come in one response', async () => {
    show([
      call(1, 'TaskCreate', { subject: 'One' }),
      call(2, 'TaskCreate', { subject: 'Two' }),
      tasks(3, [t('One', 'pending')]),
      result(4, 1, 'Task #1 created successfully: One'),
      tasks(5, [t('One', 'pending'), t('Two', 'pending')]),
      result(6, 2, 'Task #2 created successfully: Two'),
    ]);
    await act(() => head().click());
    const rows = [...root.querySelectorAll<HTMLDetailsElement>('.tasks-block .tool-row')];
    await act(() => {
      rows.forEach((r) => (r.open = true));
    });
    const tagged = (r: Element) => [...r.querySelectorAll('.task-list li')].map((li) => `${li.querySelector('.task-text')?.textContent}:${li.classList.contains('task-changed')}`);
    expect(tagged(rows[0])).toEqual(['One:true']);
    expect(tagged(rows[1])).toEqual(['One:false', 'Two:true']);
  });

  it('takes the list a TodoWrite left from its todos when its own event is empty', () => {
    const done = JSON.stringify({ todos: [{ content: 'A', status: 'completed', activeForm: 'a' }] });
    show([tasks(1, [t('A', 'pending')]), call(2, 'TodoWrite', done), tasks(3, []), result(4, 2, 'ok')]);
    // The call's own event is empty, the list it left is its todos: A was moved to completed.
    expect(headText()).toBe('Tasks|✓ A|1 of 1');
  });

  it('says no "planned" and no tags for a TodoWrite when the list before it is not loaded', async () => {
    const done = JSON.stringify({ todos: [{ content: 'A', status: 'completed', activeForm: 'a' }] });
    const { timeline, draw } = show([call(12, 'TodoWrite', done), tasks(13, [t('A', 'completed')]), result(14, 12, 'ok')]);
    // Loaded from its start, the list before is empty: A is new.
    expect(headText()).toBe('Tasks|1 planned|1 of 1');
    timeline.olderFrom = 5;
    timeline.apply(tasks(15, [t('A', 'completed')]));
    await draw();
    expect(headText()).toBe('Tasks|(TodoWrite)|1 of 1');
    await act(() => head().click());
    const row = root.querySelector<HTMLDetailsElement>('.tasks-block .tool-row')!;
    await act(() => {
      row.open = true;
    });
    expect(row.querySelector('.task-tag')).toBeNull();
    expect(seen(row.querySelector('summary .tool-line')!)).not.toContain('planned');
  });

  it('hides the marks from a screen reader and says the status in words beside them', async () => {
    show([
      tasks(1, [t('A', 'pending'), t('B', 'pending')]),
      call(2, 'TaskUpdate', { taskId: '2', status: 'in_progress' }),
      tasks(3, [t('A', 'pending'), t('B', 'in_progress')]),
      result(4, 2, 'Updated'),
    ]);
    await act(() => head().click());
    const line = root.querySelector('.tasks-block .tool-row summary .tool-line')!;
    expect(line.querySelector('.task-glyph')!.getAttribute('aria-hidden')).toBe('true');
    expect(line.querySelector('.visually-hidden')!.textContent).toBe('in progress: ');
    const row = root.querySelector<HTMLDetailsElement>('.tasks-block .tool-row')!;
    await act(() => {
      row.open = true;
    });
    const li = [...row.querySelectorAll('.task-list li')][1];
    expect(li.querySelector('.task-mark')!.getAttribute('aria-hidden')).toBe('true');
    expect(li.querySelector('.task-mark')!.getAttribute('title')).toBe('in progress');
    expect(li.hasAttribute('title')).toBe(false);
    expect(li.querySelector('.visually-hidden')!.textContent).toBe('in progress: ');
    expect(CSS).toMatch(/\.visually-hidden \{[^}]*clip: rect\(0 0 0 0\)/);
  });

  it('redraws when a `tasks` event arrives after the call, and marks the block with the fold chevron in one column', async () => {
    const { timeline, draw } = show([call(1, 'TaskCreate', { subject: 'A' }), result(3, 1, 'Task #1 created successfully: A')]);
    expect(headText()).toBe('Tasks|1 planned');
    timeline.apply(tasks(2, [t('A', 'pending')]));
    await draw();
    expect(headText()).toBe('Tasks|1 planned|0 of 1');
    expect(CSS).toMatch(/\.tool-group:is\(\.tool-thoughts, \.tasks-block\) > \.tool-group-head > \.chevron/);
  });
});
