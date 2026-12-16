// Settings → Workers: the owner's machines, revoked ones too (T19), each with its Claude Code's
// sign-in (SPEC 0.185), and "Enroll a machine", the page that confirms a new one.

import { useState } from 'preact/hooks';
import { ApiError, type WorkerInfo } from '../api';
import type { AppState } from '../app';
import { ClaudeSignInForm, claudeLine, signsIn, useClaudeSignIn } from './ClaudeSignIn';
import { IconChevron } from './icons';
import { ListHead, ListRow, useOpenRows } from './listrow';

/** The system as people write it; anything else as the worker reports it. */
const OS_LABELS: Record<string, string> = { macos: 'macOS', linux: 'Linux', windows: 'Windows' };

export const onlineCount = (workers: WorkerInfo[]) => workers.filter((w) => w.status === 'online').length;

/** `workers`: the hub's list with the revoked ones (`null` until it comes, or when it did not);
 *  `reload` reads it again after a revoke or a delete. */
export function WorkersSection({
  app,
  workers,
  reload,
  phone,
}: {
  app: AppState;
  workers: WorkerInfo[] | null;
  reload: () => Promise<void>;
  phone?: boolean;
}) {
  const rows = useOpenRows();
  const [error, setError] = useState<string | null>(null);

  const revoke = async (w: WorkerInfo) => {
    if (!confirm(`Revoke the token of worker “${w.name}”? The machine will have to be enrolled again.`)) return;
    setError(null);
    try {
      await app.api.revokeWorker(w.id);
      await reload();
      // Its service session is archived now: the "Workers" list drops it.
      await app.reloadSessions().catch(() => {});
    } catch (e) {
      setError((e as Error).message);
    }
  };

  /** Deletes a revoked worker (SPEC §6); sessions still on it have to be moved or archived. */
  const purge = async (w: WorkerInfo) => {
    if (!confirm(`Delete worker “${w.name}” with its service session and workspaces?`)) return;
    setError(null);
    try {
      await app.api.purgeWorker(w.id);
      await reload();
      await app.reloadSessions().catch(() => {});
    } catch (e) {
      if (e instanceof ApiError && e.code === 'worker_has_sessions') {
        const n = (e.body as { sessions_count?: number } | undefined)?.sessions_count;
        setError(
          `Worker “${w.name}” still has ${n ?? 'some'} unarchived sessions. Move them: run ` +
            `hqc-worker enroll on the machine and, when confirming, choose “The same machine, replace “${w.name}””, ` +
            'or archive them.',
        );
      } else {
        setError((e as Error).message);
      }
    }
  };

  return (
    <>
      <ListHead count={workers ? `${onlineCount(workers)} online` : undefined} />
      <div class="lrows worker-rows">
        {workers?.map((w) => (
          <WorkerRow
            key={w.id}
            app={app}
            worker={w}
            phone={phone}
            open={rows.isOpen(w.id)}
            onToggle={() => rows.toggle(w.id)}
            onOpen={() => rows.set(w.id, true)}
            onRevoke={() => void revoke(w)}
            onPurge={() => void purge(w)}
          />
        ))}
        <a class="lrow-nav btn-enroll" href="#/enroll">
          Enroll a machine
          <IconChevron size={14} />
        </a>
      </div>
      {error && <div class="error-text">{error}</div>}
    </>
  );
}

/** A worker: its dot, name, system and state, the Claude Code it signs in on the machine
 *  ("Claude: signed in", or "not signed in" with Sign in at once); opened, the sign-in in full
 *  with Sign in again, and Revoke, or Delete for a revoked one. */
function WorkerRow({
  app,
  worker: w,
  phone,
  open,
  onToggle,
  onOpen,
  onRevoke,
  onPurge,
}: {
  app: AppState;
  worker: WorkerInfo;
  phone?: boolean;
  open: boolean;
  onToggle: () => void;
  onOpen: () => void;
  onRevoke: () => void;
  onPurge: () => void;
}) {
  const claude = signsIn(w);
  const c = useClaudeSignIn(app, w, claude);
  const signedOut = claude && c.status?.logged_in === false;
  // The opened row says who it is signed in as, the plan and until when, where the hub knows more
  // than the closed row's "signed in", and what went wrong.
  const more = c.status?.logged_in && !!(c.status.email || c.status.subscription_type || c.status.expires_at);
  const state =
    w.status !== 'online'
      ? w.status
      : !claude || c.loadError
        ? 'online'
        : !c.status
          ? 'Claude: …'
          : c.status.logged_in
            ? 'Claude: signed in'
            : 'Claude: not signed in';
  const os = w.os && <span class="worker-os">{OS_LABELS[w.os] ?? w.os}</span>;
  const stateLine = <span class={`worker-state ${signedOut ? 'is-waiting' : ''}`}>{state}</span>;
  return (
    <ListRow
      open={open}
      onToggle={onToggle}
      label={w.name}
      cls={`worker-row-settings ${w.status === 'revoked' ? 'worker-revoked' : ''}`}
      head={
        <>
          <span class={`dot ${w.status === 'online' ? 'dot-online' : 'dot-offline'}`} aria-hidden="true" />
          {phone ? (
            <span class="lrow-text lrow-lines">
              <span class="lrow-line1">
                <span class="worker-name">{w.name}</span>
                {os}
              </span>
              {stateLine}
            </span>
          ) : (
            <span class="lrow-text worker-text">
              <span class="worker-name">{w.name}</span>
              {os}
              {stateLine}
            </span>
          )}
          {signedOut && !c.login && (
            <button
              type="button"
              class="btn btn-small btn-primary btn-claude-sign-in"
              disabled={c.busy}
              onClick={() => {
                onOpen();
                void c.start();
              }}
            >
              Sign in
            </button>
          )}
        </>
      }
    >
      {claude && (more || c.status?.error || c.loadError) && (
        <div class="lrow-line worker-claude">
          <span class="worker-claude-status">{c.status ? claudeLine(c.status) : 'Claude: status not available'}</span>
          {c.status?.error && <span class="muted worker-claude-error">{c.status.error}</span>}
          {c.loadError && <span class="muted worker-claude-error">{c.loadError}</span>}
        </div>
      )}
      <ClaudeSignInForm c={c} />
      <div class="lrow-actions">
        {claude && !c.login && !signedOut && (
          <button type="button" class="btn btn-small btn-ghost btn-claude-sign-in" disabled={c.busy} onClick={() => void c.start()}>
            {c.status?.logged_in ? 'Sign in again' : 'Sign in'}
          </button>
        )}
        {w.status === 'revoked' ? (
          <button type="button" class="btn btn-small btn-ghost lrow-delete btn-purge" onClick={onPurge}>
            Delete
          </button>
        ) : (
          <button type="button" class="btn btn-small btn-ghost lrow-delete btn-revoke" onClick={onRevoke}>
            Revoke
          </button>
        )}
      </div>
    </ListRow>
  );
}
