// The files of the search page (SPEC 0.392, §15 "Files"): the images, videos, audio and other
// files of the owner's sessions, or of one session, newest first, by name and caption, type,
// project and time. Each opens its session at the message it came with.

import { useEffect, useMemo, useRef, useState } from 'preact/hooks';
import type { AppState } from '../app';
import { appArtifacts, formatSize } from '../artifacts';
import type { FileHit, FileType } from '../proto';
import { projectName } from './Appearance';
import { FileThumb } from './attachments';
import { IconCross } from './icons';
import { formatWhen } from './labels';

/** Typing pause before a request. */
const DELAY_MS = 300;
/** Files a request asks for. */
const PAGE = 60;

export const FILE_TABS: { id: FileType | undefined; label: string }[] = [
  { id: undefined, label: 'Any type' },
  { id: 'image', label: 'Images' },
  { id: 'video', label: 'Videos' },
  { id: 'audio', label: 'Audio' },
  { id: 'other', label: 'Other' },
];

/** `#/s/<id>?seq=<seq>`: the chat scrolls to the message the file came with. */
export function fileHref(h: FileHit): string {
  return `#/s/${encodeURIComponent(h.session_id)}?seq=${h.seq}`;
}

/** An image is drawn as its thumbnail; anything else is the tag of its extension. */
function isImage(h: FileHit): boolean {
  return h.kind === 'image' || h.mime.startsWith('image/');
}

function extension(name: string): string {
  const m = /\.([A-Za-z0-9]{1,5})$/.exec(name);
  return m ? m[1].toUpperCase() : 'FILE';
}

export interface FilesQuery {
  q: string;
  type?: FileType;
  project?: string;
  session?: string;
  /** ISO time: files at or after it. */
  since?: string;
}

/** The files of `query`; `onSession` drops the one-session scope. */
export function SearchFiles({ app, query, onSession }: { app: AppState; query: FilesQuery; onSession: () => void }) {
  const store = useMemo(() => appArtifacts(app), [app]);
  const [hits, setHits] = useState<FileHit[]>([]);
  const [cursor, setCursor] = useState<string | undefined>();
  const [busy, setBusy] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const generation = useRef(0);
  const asked = useRef<string>(query.q.trim());
  const q = query.q.trim();
  const opts = { type: query.type, project: query.project, session: query.session, since: query.since };

  useEffect(() => {
    const mine = ++generation.current;
    setHits([]);
    setCursor(undefined);
    setError(null);
    setBusy(true);
    const ask = () => {
      asked.current = q;
      app.api.files(q, { ...opts, limit: PAGE }).then(
        (page) => {
          if (mine !== generation.current) return;
          setHits(page.results);
          setCursor(page.next_cursor);
          setBusy(false);
        },
        (e: Error) => {
          if (mine !== generation.current) return;
          setError(e.message);
          setBusy(false);
        },
      );
    };
    // A changed text waits for the typing pause; a filter asks at once.
    const typed = q !== asked.current;
    const timer = typed ? setTimeout(ask, DELAY_MS) : undefined;
    if (!typed) ask();
    return () => clearTimeout(timer);
  }, [app, q, query.type, query.project, query.session, query.since]);

  const more = () => {
    const mine = generation.current;
    setBusy(true);
    app.api.files(q, { ...opts, limit: PAGE, cursor }).then(
      (page) => {
        if (mine !== generation.current) return;
        setHits((cur) => [...cur, ...page.results]);
        setCursor(page.next_cursor);
        setBusy(false);
      },
      (e: Error) => {
        if (mine !== generation.current) return;
        setError(e.message);
        setBusy(false);
      },
    );
  };

  const now = Date.now();
  const scoped = query.session ? app.sessions.get(query.session) : undefined;
  const projects = [...app.projects.values(), ...app.archivedProjects.values()];
  const projectOf = (h: FileHit) => projects.find((p) => p.slug === h.address.split('/')[0]);
  return (
    <div class="sp-files" aria-busy={busy}>
      {query.session && (
        <div class="sp-scope">
          <span>
            In <strong>{scoped?.title || scoped?.slug || 'this session'}</strong>
          </span>
          <button type="button" class="icon-btn sp-scope-x" aria-label="Files of every session" title="Files of every session" onClick={onSession}>
            <IconCross size={14} />
          </button>
        </div>
      )}
      {error && <div class="error-text">{error}</div>}
      {!busy && !error && hits.length === 0 && <div class="sp-empty">{q ? 'No files found' : 'No files yet'}</div>}
      <ul class="sp-file-list">
        {hits.map((h) => {
          const p = projectOf(h);
          const where = query.session ? '' : `${h.title || h.address} · ${p ? projectName(p) : h.address.split('/')[0]} · `;
          return (
            <li key={`${h.artifact_id} ${h.session_id} ${h.seq}`}>
              <a class="sp-file" href={fileHref(h)} title={h.name}>
                {isImage(h) ? (
                  <FileThumb id={h.artifact_id} name={h.name} store={store} />
                ) : (
                  <span class="sp-thumb sp-ext" aria-hidden="true">
                    {extension(h.name)}
                  </span>
                )}
                <span class="sp-file-text">
                  <span class="sp-file-name">{h.name}</span>
                  {h.caption && <span class="sp-file-caption">{h.caption}</span>}
                  <span class="sp-file-meta">
                    {where}
                    {h.from === 'user' ? 'you' : 'agent'} · {formatSize(h.size)}
                    {h.archived ? ' · archived' : ''}
                  </span>
                </span>
                <span class="sp-when">{formatWhen(h.ts, now)}</span>
              </a>
            </li>
          );
        })}
      </ul>
      {cursor && (
        <button type="button" class="btn btn-small sp-next" disabled={busy} onClick={more}>
          More files
        </button>
      )}
    </div>
  );
}
