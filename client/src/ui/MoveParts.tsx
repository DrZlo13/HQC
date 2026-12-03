import type { ComponentChildren } from 'preact';
import { useRef } from 'preact/hooks';
import { IconCheck, IconCross } from './icons';

/** A size in the units a person reads: MB, or GB from a billion bytes. */
export function formatBytes(b: number): string {
  if (b >= 1e9) return `${(b / 1e9).toFixed(1)} GB`;
  if (b >= 1e6) return `${Math.round(b / 1e6)} MB`;
  return `${Math.max(1, Math.round(b / 1e3))} kB`;
}

/** What goes to another machine and what does not: the conversation moves, the histories of
 *  the subagents and the saved outputs are deleted on the old machine, the files of the folder
 *  stay. `sizes` is `null` while the hub still counts them. */
export function MoveSizeNote({
  to,
  from,
  sizes,
}: {
  /** The machine the session moves to. */
  to: string;
  /** The machine it is on now. */
  from: string;
  sizes: { transcript_bytes: number; folder_bytes: number } | null;
}) {
  const n = (b: number | undefined) => (sizes ? formatBytes(b ?? 0) : 'counting…');
  return (
    <div class="move-note move-size">
      <div>
        Moves to <b>{to}</b>: the conversation, {n(sizes?.transcript_bytes)}.
      </div>
      <div>
        Not moved, deleted on <b>{from}</b>: subagent histories and saved outputs, {n(sizes?.folder_bytes)}.
      </div>
      <div>
        Files of the folder on {from} are not copied. The agent is told it was moved.
      </div>
    </div>
  );
}

/** The steps of a move to another machine, in the order they happen. The hub never sends `moved`:
 *  after a move the session has no `move` field, and the window sets `moved` itself when the field
 *  is gone and the session's `worker_id` is the move's `to_worker_id`. */
export type MoveStep = 'waiting' | 'copying' | 'starting' | 'moved' | 'failed';

/** A move of the session to another machine, as the session object says it (`move`). */
export interface SessionMove {
  to_worker_id: string;
  /** The machine's name. */
  to_worker: string;
  path: string;
  step: MoveStep;
  bytes_done?: number;
  /** Twice the size of the conversation: it is read once to copy and once to check. */
  bytes_total?: number;
  /** Why it failed (`step: 'failed'`). */
  error?: string;
  /** The step that failed, set by the hub with `step: 'failed'`. A failure at `starting` leaves
   *  the session on the new machine, with its agent not started. */
  failed_at?: 'waiting' | 'copying' | 'starting';
}

const ORDER: Exclude<MoveStep, 'failed'>[] = ['waiting', 'copying', 'starting', 'moved'];

function lasts(s: number): string {
  return s < 60 ? `${Math.max(1, Math.round(s))} s` : `${Math.round(s / 60)} min`;
}

const Spin = () => <span class="move-spin" />;

/** The move under way, as a list of steps: done ones with a check, the current one with a
 *  spinner, the rest an empty circle; a failed one in the danger colour with the reason. A move
 *  inside one machine has a single step, "Moving…" (no `move`): it ends with `error` when the
 *  request failed. */
export function MovingView({ move, error }: { move?: SessionMove; error?: ComponentChildren }) {
  // The copy's pace is read off the readings the component has seen: the first one and the clock.
  const first = useRef<{ at: number; done: number } | undefined>(undefined);
  if (!move) {
    return (
      <div class="move-moving">
        <ol class="move-steps" aria-live="polite">
          {error ? (
            <li class="move-step is-fail">
              <span class="move-sicon">
                <IconCross size={13} />
              </span>
              <div class="move-sbody">
                <span>The session was not moved</span>
                <div class="move-note is-error" role="alert">
                  {error}
                </div>
              </div>
            </li>
          ) : (
            <li class="move-step is-now">
              <span class="move-sicon">
                <Spin />
              </span>
              <div class="move-sbody">Moving…</div>
            </li>
          )}
        </ol>
      </div>
    );
  }
  const failed = move.step === 'failed';
  // A failure without its step marks no step: the error stands under the list.
  const at = failed ? (move.failed_at ? ORDER.indexOf(move.failed_at) : -1) : ORDER.indexOf(move.step as Exclude<MoveStep, 'failed'>);
  const size = move.bytes_total ? formatBytes(move.bytes_total / 2) : '';
  const label: Record<(typeof ORDER)[number], string> = {
    waiting: 'Waiting for the agent’s turn to end',
    copying: `Copying the conversation${size ? `, ${size}` : ''}`,
    starting: `Starting the agent on ${move.to_worker}`,
    moved: `Moved: the chat opens on ${move.to_worker}`,
  };
  const total = move.bytes_total ?? 0;
  const done = move.bytes_done ?? 0;
  const pct = total ? Math.min(100, Math.floor((done / total) * 100)) : 0;
  let left = '';
  if (move.step === 'copying' && total) {
    const now = Date.now();
    first.current ??= { at: now, done };
    const dt = (now - first.current.at) / 1000;
    const dd = done - first.current.done;
    if (dt >= 2 && dd > 0 && done < total) left = ` · about ${lasts(((total - done) / dd) * dt)} left`;
  }
  return (
    <div class="move-moving">
      <ol class="move-steps" aria-live="polite">
        {ORDER.map((k, i) => {
          const st = failed && at < 0 ? 'todo' : i < at ? 'done' : i > at ? 'todo' : failed ? 'fail' : k === 'moved' ? 'done' : 'now';
          return (
            <li key={k} class={`move-step is-${st}`}>
              <span class="move-sicon">{st === 'done' ? <IconCheck size={14} /> : st === 'fail' ? <IconCross size={13} /> : st === 'now' ? <Spin /> : null}</span>
              <div class="move-sbody">
                <span>{label[k]}</span>
                {k === 'waiting' && st === 'now' && <div class="move-sub">The turn runs to its end, then the agent stops.</div>}
                {k === 'copying' && (st === 'now' || st === 'fail') && total > 0 && (
                  <>
                    <div class="move-bar" role="progressbar" aria-label="Copying the conversation" aria-valuemin={0} aria-valuemax={100} aria-valuenow={pct}>
                      <i style={{ width: `${pct}%` }} />
                    </div>
                    <div class="move-sub">{st === 'fail' ? `stopped at ${pct}%` : `${pct}%${left}`}</div>
                  </>
                )}
                {st === 'fail' && move.error && (
                  <div class="move-note is-error" role="alert">
                    {move.error}
                  </div>
                )}
              </div>
            </li>
          );
        })}
      </ol>
      {failed && at < 0 && move.error && (
        <div class="move-note is-error" role="alert">
          {move.error}
        </div>
      )}
    </div>
  );
}
