// The sign-in of a worker's own Claude Code from hqc (SPEC 0.185), in its row of Settings →
// Workers: how it is signed in, and the flow that signs it in again. The worker runs `claude auth
// login` itself; the page it gives is opened here and the code that page shows is sent back.
// The code is used once and kept nowhere: not in a draft, not in storage.

import { useEffect, useRef, useState } from 'preact/hooks';
import type { AppState } from '../app';
import type { ClaudeAuthStatus, ClaudeLogin, WorkerInfo } from '../api';
import { holdReload } from '../version';

/** The hosts a sign-in page may be on (and their subdomains). */
const SIGN_IN_HOSTS = ['claude.com', 'claude.ai', 'platform.claude.com'];

/** `url` if it is an https page of Anthropic's sign-in, else `null`. */
export function signInHref(url: string): string | null {
  try {
    const u = new URL(url);
    if (u.protocol !== 'https:') return null;
    const host = u.hostname.toLowerCase();
    return SIGN_IN_HOSTS.some((h) => host === h || host.endsWith(`.${h}`)) ? u.href : null;
  } catch {
    return null;
  }
}

/** Whether the worker's Claude Code can be signed in from hqc. */
export function signsIn(w: WorkerInfo): boolean {
  return w.status === 'online' && w.capabilities?.claude_code?.login === true;
}

const capital = (s: string) => s.charAt(0).toUpperCase() + s.slice(1);

/** "Claude: owner@x · Team · until 12 Dec", or "Claude: not signed in". */
export function claudeLine(s: ClaudeAuthStatus): string {
  if (!s.logged_in) return 'Claude: not signed in';
  const until = s.expires_at && !Number.isNaN(Date.parse(s.expires_at))
    ? `until ${new Date(s.expires_at).toLocaleDateString('en-GB', { day: 'numeric', month: 'short' })}`
    : undefined;
  return ['Claude: ' + (s.email ?? 'signed in'), s.subscription_type && capital(s.subscription_type), until]
    .filter(Boolean)
    .join(' · ');
}

const errorText = (e: unknown) => (e instanceof Error ? e.message : String(e));

/** A worker's Claude sign-in: its status, read once when `on` (the worker can be signed in from
 *  hqc, `signsIn`), and the flow. A started flow holds a reload: the user goes to Anthropic's
 *  page and comes back, and the `login_id` the worker waits on lives in this page only. A flow
 *  under way when its row leaves the page (another section, another screen) is cancelled on the
 *  worker, which refuses another sign-in while one waits (`login_running`). */
export function useClaudeSignIn(app: AppState, worker: WorkerInfo, on: boolean) {
  const [status, setStatus] = useState<ClaudeAuthStatus | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [login, setLogin] = useState<ClaudeLogin | null>(null);
  const [code, setCode] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const signingIn = login !== null;
  useEffect(() => (signingIn ? holdReload() : undefined), [signingIn]);

  // The flow a leaving row cancels (none while its code is being sent: that one may be
  // completing), and whether the row is still on the page.
  const under = useRef<ClaudeLogin | null>(null);
  const here = useRef(true);
  const dropOnWorker = (l: ClaudeLogin) => app.api.claudeLoginCancel(worker.id, l.login_id).catch(() => {});
  // A flow whose code did not go through waits again; its row gone meanwhile, nobody will finish it.
  const keep = (l: ClaudeLogin) => {
    if (here.current) under.current = l;
    else void dropOnWorker(l);
  };
  useEffect(
    () => () => {
      here.current = false;
      if (under.current) void dropOnWorker(under.current);
    },
    [],
  );

  useEffect(() => {
    if (!on) return;
    let live = true;
    app.api.claudeAuth(worker.id).then(
      (s) => live && setStatus(s),
      (e) => live && setLoadError(errorText(e)),
    );
    return () => {
      live = false;
    };
  }, [app, worker.id, on]);

  const start = async () => {
    setError(null);
    setBusy(true);
    try {
      const l = await app.api.claudeLogin(worker.id);
      // The row left the page while the worker started it: nobody is there to finish it.
      if (!here.current) {
        await dropOnWorker(l);
        return;
      }
      if (!signInHref(l.url)) {
        setError('The worker gave a sign-in page that is not Anthropic’s: not opened.');
        await dropOnWorker(l);
        return;
      }
      under.current = l;
      setLogin(l);
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(false);
    }
  };

  const send = async () => {
    if (!login || !code.trim()) return;
    const typed = code.trim();
    const l = login;
    under.current = null;
    // A one-time secret: off the screen and out of the state at once, whatever comes back.
    setCode('');
    setError(null);
    setBusy(true);
    try {
      const done = await app.api.claudeLoginCode(worker.id, l.login_id, typed);
      setStatus(done.status);
      if (done.ok) setLogin(null);
      else {
        keep(l);
        setError(done.message || 'The sign-in did not go through.');
      }
    } catch (e) {
      keep(l);
      setError(errorText(e));
    } finally {
      setBusy(false);
    }
  };

  const cancel = async () => {
    const l = login;
    under.current = null;
    setLogin(null);
    setCode('');
    setError(null);
    if (l) await dropOnWorker(l);
  };

  const again = async () => {
    await cancel();
    await start();
  };

  return { status, loadError, login, code, setCode, busy, error, start, send, cancel, again };
}

export type ClaudeSignInState = ReturnType<typeof useClaudeSignIn>;

/** The started flow under the worker's row: the page, the code, Send; Start again after an
 *  error; Cancel. And the flow's error. */
export function ClaudeSignInForm({ c }: { c: ClaudeSignInState }) {
  const href = c.login ? signInHref(c.login.url) : null;
  return (
    <>
      {c.login && href && (
        <form
          class="worker-claude-form"
          onSubmit={(e) => {
            e.preventDefault();
            void c.send();
          }}
        >
          <a class="btn btn-small claude-sign-in-page" href={href} target="_blank" rel="noopener noreferrer">
            Open the sign-in page
          </a>
          <input
            class="input claude-sign-in-code"
            name="claude_code"
            placeholder="Paste the code"
            aria-label="Paste the code"
            autocomplete="off"
            spellcheck={false}
            value={c.code}
            onInput={(e) => c.setCode((e.currentTarget as HTMLInputElement).value)}
          />
          <button type="submit" class="btn btn-small btn-primary btn-claude-send" disabled={c.busy || !c.code.trim()}>
            Send
          </button>
          {c.error && (
            <button type="button" class="btn btn-small btn-claude-again" disabled={c.busy} onClick={() => void c.again()}>
              Start again
            </button>
          )}
          <button type="button" class="btn btn-small btn-claude-cancel" disabled={c.busy} onClick={() => void c.cancel()}>
            Cancel
          </button>
        </form>
      )}
      {c.error && <div class="error-text worker-claude-form-error">{c.error}</div>}
    </>
  );
}
