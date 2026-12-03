import { useEffect, useRef, useState } from 'preact/hooks';
import { ApiError } from '../api';
import type { AppState } from '../app';
import type { DirEntry } from '../proto';
import { useIsPhone } from './hooks';
import { IconChevron, IconFolder } from './icons';
import { homePath } from './labels';
import { Loading } from './Loading';

/** What stands in the way of a folder of the list: a tag on its row, and `off` when it cannot
 *  be picked (its name is muted, the row still opens). */
export interface TakenFolder {
  tag: string;
  off: boolean;
  /** The session's own folder: the tag is styled as a mark of the current one. */
  current?: boolean;
  /** Why it is taken, in a sentence. */
  note: string;
}

/** The folder the path field names, as the picker reads it. */
export interface PickedFolder {
  /** The field's path without its trailing "/"; `null` for an empty field, a path that is not
   *  absolute and a root itself. */
  path: string | null;
  /** Whether the folder is on the machine: `null` until its listing arrives, and when the listing
   *  cannot tell (a hidden name, a listing cut at the worker's cap). */
  exists: boolean | null;
  /** The folder lies in one of the machine's allowed roots (true until they are known). */
  inside: boolean;
  /** The machine's allowed roots, once known. */
  roots: string[];
}

/** The folders of the machines, read once each while the window is open: `get(worker)` is the
 *  worker's allowed roots, `get(worker, path)` the subfolders of a folder. */
export interface DirCache {
  get(worker: string, path?: string): Promise<DirEntry[]>;
}

export function makeDirCache(app: AppState): DirCache {
  const seen = new Map<string, Promise<DirEntry[]>>();
  return {
    get(worker, path) {
      const key = `${worker}\0${path ?? ''}`;
      let hit = seen.get(key);
      if (!hit) {
        hit = app.api.workerDirs(worker, path);
        // A failed read is not kept: the next look asks again.
        hit.catch(() => seen.delete(key));
        seen.set(key, hit);
      }
      return hit;
    },
  };
}

const noSlash = (p: string) => p.replace(/\/+$/, '');

/** `p` is the root `r` or lies in it; the root "/" holds every absolute path. */
const under = (p: string, r: string) => p === r || p.startsWith(r === '/' ? '/' : `${r}/`);

/** The worker lists at most this many folders (`MAX_DIR_ENTRIES` of hqc-proto) and never a hidden
 *  one, so a name such a listing lacks may still be on the machine. */
export const LISTING_CAP = 500;

function parentOf(p: string): string {
  const t = noSlash(p);
  const i = t.lastIndexOf('/');
  return i <= 0 ? '/' : t.slice(0, i);
}

function nameOf(p: string): string {
  return noSlash(p).split('/').pop() || '/';
}

/** The field split into the folder whose subfolders the list shows and the name typed after it
 *  (what the list is filtered by). */
function parse(value: string): { dir: string; q: string } {
  const raw = value.trim();
  if (!raw.startsWith('/')) return { dir: '/', q: raw };
  const clean = noSlash(raw);
  if (!clean) return { dir: '/', q: '' };
  if (raw.endsWith('/')) return { dir: clean, q: '' };
  const dir = parentOf(clean);
  return { dir, q: clean.slice(dir === '/' ? 1 : dir.length + 1) };
}

/** A worker's answer for a folder that is not there. */
function isMissing(e: unknown): boolean {
  return (e instanceof ApiError && e.status === 404) || /no such file|not found|os error 2|does not exist/i.test((e as Error)?.message ?? '');
}

const marked = (text: string, q: string) => {
  const at = q ? text.toLowerCase().indexOf(q.toLowerCase()) : -1;
  if (at < 0) return text;
  return (
    <>
      {text.slice(0, at)}
      <mark>{text.slice(at, at + q.length)}</mark>
      {text.slice(at + q.length)}
    </>
  );
};

interface Row {
  path: string;
  label: string;
}

type Listing = { key: string; entries: DirEntry[] | null; missing: boolean; error: string | null };

let pickers = 0;

/** Preact's types give a textarea only the role textbox; a path field with a list under it is a combobox. */
const COMBOBOX: object = { role: 'combobox' };

/** The worker's folders: one path field over the list of the folders in it (SPEC §6, §13.1).
 *  A field ending in "/" lists that folder's subfolders; otherwise the list shows the parent's,
 *  narrowed to the names that hold the last part (those starting with it first). The field above
 *  every allowed root lists the roots. A press on a row opens it: the field becomes
 *  `<path>/`. The folder the field names is the selection (`onPick`), and it may be missing:
 *  the caller makes it. `value` and `onChange` are the field; mount with `key={worker}`.
 *  An empty field opens the machine's only root the first time it is shown. A root itself is
 *  no selection unless `rootIsFolder`.
 *
 *  Keys: a typed name lights its first match; ↑ and ↓ move the light round the matches; Enter
 *  or Tab open the lit row (Tab with one match opens it too); Esc takes the light off; Enter
 *  with nothing lit is `onSubmit`. */
export function FolderPicker({
  app,
  worker,
  workerName,
  value,
  onChange,
  onPick,
  onSubmit,
  taken,
  dirs,
  focusOnMount,
  rootIsFolder = false,
}: {
  app: AppState;
  worker: string;
  /** The machine's name, in messages. */
  workerName: string;
  value: string;
  /** The field changed; `auto` when the picker itself opened the machine's only root (the first
   *  look at an empty field), which is no choice of the user's. */
  onChange: (value: string, auto?: boolean) => void;
  onPick?: (picked: PickedFolder) => void;
  /** Enter with no row lit. */
  onSubmit?: () => void;
  /** Tags a row and mutes its name. */
  taken?: (path: string) => TakenFolder | null;
  /** The read folders of the window; the picker keeps its own when none is given. */
  dirs?: DirCache;
  /** On a computer the field takes the cursor when the picker appears. */
  focusOnMount?: boolean;
  /** A root is a folder to pick (adding a workspace, a parent for a clone); a move's is not. */
  rootIsFolder?: boolean;
}) {
  const phone = useIsPhone();
  const own = useRef<DirCache | undefined>(undefined);
  const cache = dirs ?? (own.current ??= makeDirCache(app));
  const id = useRef(`fp${++pickers}`).current;
  const area = useRef<HTMLTextAreaElement>(null);
  const [roots, setRoots] = useState<string[] | null>(null);
  const [rootsError, setRootsError] = useState<string | null>(null);
  const [listing, setListing] = useState<Listing | null>(null);
  const [hl, setHl] = useState(-1);
  const refocus = useRef(false);
  const opened = useRef(false);
  const lastPick = useRef('');
  const latest = useRef({ value, onChange, onPick, onSubmit });
  latest.current = { value, onChange, onPick, onSubmit };

  const { dir, q } = parse(value);
  // Roots that could not be read (the worker is offline) rule nothing out.
  const inside = (p: string) => roots === null || rootsError !== null || roots.some((r) => under(p, r));
  const aboveRoots = roots !== null && !inside(dir) && (dir === '/' || roots.some((r) => r.startsWith(`${dir}/`)));
  const listed = roots !== null && rootsError === null && inside(dir);
  const key = `${worker}\0${dir}`;

  useEffect(() => {
    let live = true;
    setRoots(null);
    setRootsError(null);
    cache.get(worker).then(
      (list) => {
        if (!live) return;
        const r = list.map((d) => noSlash(d.path) || '/');
        setRoots(r);
        if (!opened.current) {
          opened.current = true;
          if (r.length === 1 && latest.current.value === '') latest.current.onChange(r[0] === '/' ? '/' : `${r[0]}/`, true);
        }
      },
      (e) => live && (setRoots([]), setRootsError(`Could not read the folders of ${workerName}: ${(e as Error).message}`)),
    );
    return () => {
      live = false;
    };
  }, [cache, worker]);

  // The folder in the field is read when it changes, not for every letter typed after it.
  useEffect(() => {
    if (!listed) return;
    let live = true;
    cache.get(worker, dir).then(
      (entries) => live && setListing({ key, entries, missing: false, error: null }),
      (e) => live && setListing({ key, entries: null, missing: isMissing(e), error: isMissing(e) ? null : (e as Error).message }),
    );
    return () => {
      live = false;
    };
  }, [cache, worker, dir, listed]);

  const fresh = listing?.key === key ? listing : null;
  const needle = q.toLowerCase();
  const has = (s: string) => s.toLowerCase().includes(needle);
  const first = (s: string) => Number(s.toLowerCase().startsWith(needle));

  // What the list shows.
  let rows: Row[] = [];
  let message: { text: string; error?: boolean } | null = null;
  let up: string | null = null;
  if (roots === null) message = null;
  else if (rootsError) message = { text: rootsError, error: true };
  else if (aboveRoots) {
    const below = roots.filter((r) => r.startsWith(dir === '/' ? '/' : `${dir}/`) && has(r.slice(dir === '/' ? 1 : dir.length + 1)));
    rows = below.map((r) => ({ path: r, label: homePath(r) }));
  } else if (!listed) message = { text: `Only folders inside ${roots.map(homePath).join(', ')}` };
  else if (fresh) {
    if (fresh.missing) message = { text: `${homePath(dir)} is not on ${workerName} yet` };
    else if (fresh.error) message = { text: fresh.error, error: true };
    else {
      rows = (fresh.entries ?? [])
        .filter((d) => has(d.name))
        .sort((a, b) => first(b.name) - first(a.name))
        .map((d) => ({ path: noSlash(d.path), label: d.name }));
    }
  }
  if (roots?.some((r) => dir !== r && under(dir, r))) up = parentOf(dir);
  const empty = !message && !rows.length && (aboveRoots || (listed && fresh !== null));
  const emptyText = q ? `No folder in ${nameOf(dir)} has “${q}” in its name` : `${nameOf(dir)} has no folders inside`;
  const lit = hl >= 0 && hl < rows.length ? hl : -1;

  // The selection: the field's path, with the answer to "is it on the machine".
  const clean = noSlash(value.trim());
  const path = clean.startsWith('/') && (rootIsFolder || !(roots ?? []).includes(clean)) ? clean : null;
  let exists: boolean | null = null;
  if (path && fresh && listed && inside(path)) {
    if (fresh.missing) exists = false;
    else if (fresh.entries) {
      const listedThere = value.trim().endsWith('/') || fresh.entries.some((d) => noSlash(d.path) === path);
      // A hidden name or a cut listing tells nothing: the hub's `path_not_found` says it then.
      const unknown = nameOf(path).startsWith('.') || fresh.entries.length >= LISTING_CAP;
      exists = listedThere ? true : unknown ? null : false;
    }
  }
  const picked: PickedFolder = { path, exists, inside: path ? inside(path) : true, roots: roots ?? [] };
  const sig = JSON.stringify(picked);
  useEffect(() => {
    if (sig === lastPick.current) return;
    lastPick.current = sig;
    latest.current.onPick?.(picked);
  }, [sig]);

  const focusEnd = () => {
    const el = area.current;
    if (!el) return;
    el.focus();
    el.setSelectionRange(el.value.length, el.value.length);
  };
  useEffect(() => {
    if (focusOnMount && !phone) focusEnd();
  }, []);
  useEffect(() => {
    if (refocus.current) {
      refocus.current = false;
      focusEnd();
    }
  }, [value]);
  // A long path wraps instead of scrolling out of sight: the field grows with it.
  useEffect(() => {
    const el = area.current;
    if (!el || (globalThis.CSS?.supports?.('field-sizing', 'content') ?? false) || !el.scrollHeight) return;
    el.style.height = 'auto';
    el.style.height = `${el.scrollHeight}px`;
  }, [value]);

  const open = (p: string, keyboard: boolean) => {
    setHl(-1);
    refocus.current = keyboard || !phone;
    onChange(`${noSlash(p)}/`);
  };
  const type = (e: Event) => {
    const el = e.target as HTMLTextAreaElement;
    const v = el.value.replace(/\n/g, '');
    if (v !== el.value) el.value = v;
    // A typed name lights its first match, so Enter opens it instead of making a folder of
    // the half-typed name.
    const p = parse(v);
    setHl(p.q ? 0 : -1);
    onChange(v);
  };
  const keys = (e: KeyboardEvent) => {
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault();
      if (!rows.length) return;
      const d = e.key === 'ArrowDown' ? 1 : -1;
      const next = lit < 0 ? (d > 0 ? 0 : rows.length - 1) : (lit + d + rows.length) % rows.length;
      setHl(next);
      document.getElementById(`${id}-opt-${next}`)?.scrollIntoView?.({ block: 'nearest' });
    } else if (e.key === 'Enter') {
      e.preventDefault();
      if (lit >= 0) open(rows[lit].path, true);
      else onSubmit?.();
    } else if (e.key === 'Tab' && !e.shiftKey) {
      const one = lit >= 0 ? rows[lit] : q && rows.length === 1 ? rows[0] : null;
      if (one) {
        e.preventDefault();
        open(one.path, true);
      }
    } else if (e.key === 'Escape' && lit >= 0) {
      // The first Esc takes the light off; the window closes on the next one.
      e.preventDefault();
      e.stopPropagation();
      setHl(-1);
    }
  };

  return (
    <div class="folder-picker">
      <label class="folder-picker-paddr-wrap">
        <span class="folder-picker-fold">
          <IconFolder size={16} />
        </span>
        <textarea
          ref={area}
          class="folder-picker-paddr"
          name="folder-path"
          rows={1}
          {...COMBOBOX}
          aria-expanded="true"
          aria-autocomplete="list"
          aria-controls={`${id}-list`}
          aria-activedescendant={lit >= 0 ? `${id}-opt-${lit}` : undefined}
          aria-label={`Folder on ${workerName}`}
          spellcheck={false}
          autocomplete="off"
          autocapitalize="off"
          placeholder={`Path on ${workerName}`}
          value={value}
          onInput={type}
          onKeyDown={keys}
        />
      </label>
      <div class="folder-picker-tree" id={`${id}-list`} role="listbox" aria-label={`Folders on ${workerName}`}>
        {up && (
          <div class="folder-picker-trow is-up">
            <button type="button" class="folder-picker-tpick" tabIndex={-1} onClick={() => open(up!, false)}>
              <span class="folder-picker-fold">
                <svg class="icon" aria-hidden="true" width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round">
                  <path d="M6 3.5L2.5 7 6 10.5M2.5 7h7a4 4 0 014 4v1.5" />
                </svg>
              </span>
              <span class="folder-picker-pname">Up to {nameOf(up)}</span>
            </button>
          </div>
        )}
        {(roots === null || (listed && !fresh && !message)) && (
          <div class="folder-picker-empty">
            <Loading />
          </div>
        )}
        {message && <div class={`folder-picker-empty ${message.error ? 'is-error' : ''}`}>{message.text}</div>}
        {empty && <div class="folder-picker-empty">{emptyText}</div>}
        {rows.map((r, i) => {
          const t = taken?.(r.path) ?? null;
          return (
            <div
              key={r.path}
              id={`${id}-opt-${i}`}
              role="option"
              aria-selected={i === lit}
              class={`folder-picker-trow ${i === lit ? 'is-lit' : ''} ${t?.off ? 'is-off' : ''}`}
            >
              <button type="button" class="folder-picker-tpick" tabIndex={-1} onClick={() => open(r.path, false)}>
                <span class="folder-picker-fold">
                  <IconFolder size={16} />
                </span>
                <span class="folder-picker-pname">{marked(r.label, q)}</span>
                {t && <span class={`folder-picker-tag ${t.current ? 'is-current' : ''}`}>{t.tag}</span>}
                <span class="folder-picker-go">
                  <IconChevron size={14} />
                </span>
              </button>
            </div>
          );
        })}
      </div>
      {!phone && <div class="folder-picker-pkeys">Type to filter · ↑↓ and Enter open · Tab completes · Backspace after “/” goes up</div>}
    </div>
  );
}
