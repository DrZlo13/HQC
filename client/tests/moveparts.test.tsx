// @vitest-environment happy-dom
// The pieces of the Move session window that the neighbour's move of a session to another
// machine drives: the steps of the move under way, and the note on the size of what moves.

import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { render } from 'preact';
import { act } from 'preact/test-utils';
import { MoveSizeNote, MovingView, formatBytes, type SessionMove } from '../src/ui/MoveParts';

let root: HTMLElement;
beforeEach(() => {
  root = document.createElement('div');
  document.body.appendChild(root);
});
afterEach(() => {
  render(null, root);
  root.remove();
  vi.restoreAllMocks();
});

const $ = (sel: string) => root.querySelector<HTMLElement>(sel);
const $$ = (sel: string) => [...root.querySelectorAll<HTMLElement>(sel)];
const show = (el: preact.VNode) => act(() => render(el, root));
const steps = () => $$('.move-step').map((s) => [s.className.replace('move-step is-', ''), s.querySelector('.move-sbody > span')?.textContent]);

const move = (patch: Partial<SessionMove>): SessionMove => ({
  to_worker_id: 'wk2',
  to_worker: 'Beta',
  path: '/w/kiln-b',
  step: 'copying',
  bytes_done: 690e6,
  bytes_total: 1380e6,
  ...patch,
});

describe('sizes', () => {
  it('are told in kB, MB and GB', () => {
    expect([formatBytes(900), formatBytes(512_000), formatBytes(690e6), formatBytes(67e6), formatBytes(2.34e9)]).toEqual(['1 kB', '512 kB', '690 MB', '67 MB', '2.3 GB']);
  });
});

describe('the size note', () => {
  it('says what moves and what is deleted on the old machine, and that the files stay', async () => {
    await show(<MoveSizeNote to="Beta" from="Alpha" sizes={{ transcript_bytes: 690e6, folder_bytes: 67e6 }} />);
    const lines = $$('.move-size > div').map((d) => d.textContent);
    expect(lines).toEqual([
      'Moves to Beta: the conversation, 690 MB.',
      'Not moved, deleted on Alpha: subagent histories and saved outputs, 67 MB.',
      'Files of the folder on Alpha are not copied. The agent is told it was moved.',
    ]);
    expect($$('.move-size b').map((b) => b.textContent)).toEqual(['Beta', 'Alpha']);
  });

  it('reads "counting…" for both sizes until they are known', async () => {
    await show(<MoveSizeNote to="Beta" from="Alpha" sizes={null} />);
    expect($$('.move-size > div').slice(0, 2).map((d) => d.textContent)).toEqual([
      'Moves to Beta: the conversation, counting….',
      'Not moved, deleted on Alpha: subagent histories and saved outputs, counting….',
    ]);
  });
});

describe('the move under way', () => {
  it('inside one machine is a single step, "Moving…"', async () => {
    await show(<MovingView />);
    expect(steps()).toEqual([['now', undefined]]);
    expect($('.move-step')!.textContent).toBe('Moving…');
    expect($('.move-spin')).not.toBeNull();
  });

  it('inside one machine, a failure is shown with its reason', async () => {
    await show(<MovingView error="the session is driven from VS Code" />);
    expect($('.move-step.is-fail')!.textContent).toContain('the session is driven from VS Code');
    expect($('.move-spin')).toBeNull();
  });

  it('waits for the turn: done steps, the current one with a spinner, the rest empty', async () => {
    await show(<MovingView move={move({ step: 'waiting', bytes_done: undefined, bytes_total: undefined })} />);
    expect(steps()).toEqual([
      ['now', 'Waiting for the agent’s turn to end'],
      ['todo', 'Copying the conversation'],
      ['todo', 'Starting the agent on Beta'],
      ['todo', 'Moved: the chat opens on Beta'],
    ]);
    expect($('.move-sub')!.textContent).toBe('The turn runs to its end, then the agent stops.');
    expect($$('.move-spin')).toHaveLength(1);
    expect($('.move-steps')!.getAttribute('aria-live')).toBe('polite');
  });

  it('copies with a progress bar: the size of the conversation, the share done', async () => {
    await show(<MovingView move={move({})} />);
    expect(steps().map((s) => s[0])).toEqual(['done', 'now', 'todo', 'todo']);
    expect(steps()[1][1]).toBe('Copying the conversation, 690 MB');
    const bar = $('[role=progressbar]')!;
    expect([bar.getAttribute('aria-valuenow'), bar.getAttribute('aria-valuemin'), bar.getAttribute('aria-valuemax')]).toEqual(['50', '0', '100']);
    expect(bar.querySelector('i')!.style.width).toBe('50%');
    expect($$('.move-sub').map((s) => s.textContent)).toEqual(['50%']);
    expect($('.move-step.is-done .icon')).not.toBeNull();
  });

  it('tells how long the copy has left once it has a pace', async () => {
    let now = 1_000_000;
    vi.spyOn(Date, 'now').mockImplementation(() => now);
    await show(<MovingView move={move({ bytes_done: 100e6 })} />);
    expect($$('.move-sub').map((s) => s.textContent)).toEqual(['7%']);
    now += 4000;
    await show(<MovingView move={move({ bytes_done: 300e6 })} />);
    // 200 MB in 4 s: the 1080 MB left take 21.6 s.
    expect($$('.move-sub').map((s) => s.textContent)).toEqual(['21% · about 22 s left']);
    now += 60_000;
    await show(<MovingView move={move({ bytes_done: 600e6 })} />);
    expect($$('.move-sub').map((s) => s.textContent)[0]).toMatch(/^43% · about \d+ min left$/);
  });

  it('starts the agent, then ends with the chat opening', async () => {
    await show(<MovingView move={move({ step: 'starting', bytes_done: 1380e6 })} />);
    expect(steps().map((s) => s[0])).toEqual(['done', 'done', 'now', 'todo']);
    expect(steps()[2][1]).toBe('Starting the agent on Beta');
    expect($('[role=progressbar]')).toBeNull();
    await show(<MovingView move={move({ step: 'moved', bytes_done: 1380e6 })} />);
    expect(steps().map((s) => s[0])).toEqual(['done', 'done', 'done', 'done']);
    expect(steps()[3][1]).toBe('Moved: the chat opens on Beta');
    expect($('.move-spin')).toBeNull();
  });

  it('a failure stops the bar where the copy was, marks the step and gives the reason', async () => {
    await show(<MovingView move={move({ step: 'failed', failed_at: 'copying', bytes_done: 300e6, error: 'Beta went offline while the conversation was copied. The session stays on Alpha.' })} />);
    expect(steps().map((s) => s[0])).toEqual(['done', 'fail', 'todo', 'todo']);
    expect($('.move-step.is-fail .move-sub')!.textContent).toBe('stopped at 21%');
    expect($('.move-step.is-fail .move-note.is-error')!.textContent).toBe('Beta went offline while the conversation was copied. The session stays on Alpha.');
    expect($('.move-spin')).toBeNull();
    expect($('.move-step.is-fail .icon')).not.toBeNull();
  });

  it('a failure marks the step the hub names: the wait, the copy, the start', async () => {
    const at = (failed_at: SessionMove['failed_at'], extra: Partial<SessionMove> = {}) =>
      show(<MovingView move={move({ step: 'failed', failed_at, error: 'the hub says no', ...extra })} />);
    await at('waiting', { bytes_done: undefined, bytes_total: undefined });
    expect(steps().map((s) => s[0])).toEqual(['fail', 'todo', 'todo', 'todo']);
    expect($('.move-step.is-fail .move-note')!.textContent).toBe('the hub says no');
    await at('copying');
    expect(steps().map((s) => s[0])).toEqual(['done', 'fail', 'todo', 'todo']);
    // The session is already on the new machine, its agent not started: the hub's text stands.
    await at('starting', { bytes_done: 1380e6 });
    expect(steps().map((s) => s[0])).toEqual(['done', 'done', 'fail', 'todo']);
    expect($('.move-step.is-fail .move-note')!.textContent).toBe('the hub says no');
    expect($('.move-spin')).toBeNull();
  });

  it('a failure without its step marks none and shows the error under the list', async () => {
    await show(<MovingView move={move({ step: 'failed', error: 'the hub says no' })} />);
    expect(steps().map((s) => s[0])).toEqual(['todo', 'todo', 'todo', 'todo']);
    expect($('.move-step .move-note')).toBeNull();
    expect($('.move-moving > .move-note.is-error')!.textContent).toBe('the hub says no');
    expect($('[role=progressbar]')).toBeNull();
  });
});

describe('the styles of the window', () => {
  it('cut no text anywhere: no ellipsis and no nowrap on a rule of the Move session window', async () => {
    const { readFileSync } = await import('node:fs');
    const { join } = await import('node:path');
    const css = readFileSync(join(import.meta.dirname, '../src/styles.css'), 'utf8').replace(/\/\*[\s\S]*?\*\//g, '');
    const cut: string[] = [];
    for (const m of css.matchAll(/([^{}]+)\{([^{}]*)\}/g)) {
      if (!/\.(move|folder-picker)-/.test(m[1])) continue;
      if (/text-overflow:\s*ellipsis|white-space:\s*nowrap/.test(m[2])) cut.push(m[1].trim());
    }
    expect(cut).toEqual([]);
  });
});
