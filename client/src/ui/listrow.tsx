// The one row of every list in Settings, and of the quick messages in project settings: the
// whole row opens it in place and a chevron at its end shows that it does; editing and the
// actions on the thing are in the opened row. A delete goes to the hub at once and leaves
// "Deleted «…» · Undo" in the row's place for `UNDO_MS`, as an archived project does.

import type { ComponentChildren, VNode } from 'preact';
import { useEffect, useRef, useState } from 'preact/hooks';
import { UNDO_MS } from '../app';
import { IconChevronDown } from './icons';

/** Controls in a row's head act on their own: a press on one neither opens nor closes the row. */
const OWN_CONTROLS = 'a, button:not(.lrow-chevron), input, label, select, textarea';

/** A list's head: its title (none where the page's title says it), a count or state, and the
 *  list's own buttons (Add, Upload) at the end. */
export function ListHead({ title, count, children }: { title?: string; count?: ComponentChildren; children?: ComponentChildren }) {
  return (
    <div class="list-head">
      {title && <span class="list-title">{title}</span>}
      {count !== undefined && <span class="list-count">{count}</span>}
      <span class="list-acts">{children}</span>
    </div>
  );
}

/** One row: `head` is what the closed row shows, `children` what the opened one adds under it.
 *  `label` names the thing for the chevron, which is the row's control for the keyboard. */
export function ListRow({
  open,
  onToggle,
  label,
  head,
  children,
  cls = '',
}: {
  open: boolean;
  onToggle: () => void;
  label: string;
  head: ComponentChildren;
  children?: ComponentChildren;
  cls?: string;
}) {
  return (
    <div class={`lrow ${open ? 'is-open' : ''} ${cls}`}>
      <div
        class="lrow-head"
        onClick={(e) => {
          if (!(e.target as Element).closest(OWN_CONTROLS)) onToggle();
        }}
      >
        {head}
        <button type="button" class="lrow-chevron" aria-expanded={open} aria-label={label}>
          <IconChevronDown size={14} />
        </button>
      </div>
      {open && <div class="lrow-body">{children}</div>}
    </div>
  );
}

/** A form that stands as an opened row of its own: a new thing being added, at the top of its
 *  list, under the Add that opened it. */
export function NewRow({ children }: { children: ComponentChildren }) {
  return (
    <div class="lrow is-open lrow-new">
      <div class="lrow-body">{children}</div>
    </div>
  );
}

/** The place of a deleted row while its Undo lasts; Undo as in "Archived «…» · Undo". */
function UndoRow({ label, onUndo }: { label: string; onUndo: () => void }) {
  return (
    <div class="lrow lrow-undo" role="status">
      <div class="lrow-head">
        <span class="lrow-text undo-text">Deleted «{label}»</span>
        <button type="button" class="btn-link btn-undo" onClick={onUndo}>
          Undo
        </button>
      </div>
    </div>
  );
}

/** Which rows of a list are open: any number, each by its key (`keys`). */
export function useOpenRows() {
  const [open, setOpen] = useState<ReadonlySet<string>>(new Set());
  const set = (key: string, on: boolean) =>
    setOpen((cur) => {
      if (cur.has(key) === on) return cur;
      const next = new Set(cur);
      if (on) next.add(key);
      else next.delete(key);
      return next;
    });
  return {
    keys: open,
    isOpen: (key: string) => open.has(key),
    toggle: (key: string) => setOpen((cur) => {
      const next = new Set(cur);
      if (!next.delete(key)) next.add(key);
      return next;
    }),
    set,
  };
}

/** One change of a list the hub keeps whole: made to the hub's list (`null`: nothing to send).
 *  `stored` runs once the hub has taken it, before the next write of the page starts. */
export type ListWrite<T> = (change: (fresh: T[]) => T[] | null, stored?: () => void) => Promise<void>;

/** Writes of a list the hub keeps whole (quick messages, reactions, model names), one after
 *  another: each reads the hub's list, makes its one change to it and sends it whole, so what
 *  another device changed meanwhile stays, and two writes of this page never both start from
 *  the same list. */
export function useListWrites<T>(read: () => Promise<T[]>, store: (list: T[]) => Promise<void>): ListWrite<T> {
  const queue = useRef<Promise<unknown>>(Promise.resolve());
  const io = useRef({ read, store });
  io.current = { read, store };
  return (change, stored) => {
    const run = queue.current.then(async () => {
      const next = change(await io.current.read());
      if (!next) return;
      await io.current.store(next);
      stored?.();
    });
    queue.current = run.catch(() => {});
    return run;
  };
}

/** The last delete of a list, while its Undo is offered. */
type Deleted<T> = {
  key: string;
  label: string;
  /** Where its row stood in the list on show. */
  row: number;
  /** The hub has answered: the list on show is without it. */
  done: boolean;
  /** The item and its place in the hub's list, as the delete took it out. */
  out: { at: number; item: T } | null;
  /** The hub has taken the list without it. */
  gone: boolean;
  sent: Promise<void>;
};

/** Deletes of a list's items, as an archived project's (`AppState.archiveProject`): a delete
 *  goes to the hub at once (`write`, the item found by `placeOf`) and leaves "Deleted «…» · Undo"
 *  in its row's place for `UNDO_MS`. Undo is another write, after the delete: the item back at
 *  the place it had in the hub's list, in the hub's list as it is then (at its end when that is
 *  shorter), or nothing when `has` finds it there again (an emoji or a name another device put
 *  back). A failure says "Not deleted «…»" or "Not restored «…»": with `show` under the list
 *  while the list is on the page, else with `notice` in the app's notice (`AppState.listNotice`),
 *  as an archive that failed does. */
export function useUndoDelete<T>(how: {
  write: ListWrite<T>;
  placeOf: (list: T[], key: string) => number;
  has?: (list: T[], item: T) => boolean;
  label: (key: string) => string;
  show: (text: string) => void;
  notice: (text: string) => void;
}) {
  const last = useRef<Deleted<T> | null>(null);
  const [, redraw] = useState(0);
  const timer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  const here = useRef(true);
  const io = useRef(how);
  io.current = how;
  useEffect(
    () => () => {
      here.current = false;
      clearTimeout(timer.current);
    },
    [],
  );
  const set = (d: Deleted<T> | null) => {
    last.current = d;
    redraw((n) => n + 1);
  };
  const fail = (text: string) => (here.current ? io.current.show(text) : io.current.notice(text));

  const undo = () => {
    const d = last.current;
    if (!d) return;
    clearTimeout(timer.current);
    set(null);
    // Queued when pressed, right behind its delete, so a change pressed after it (the same item
    // deleted again) comes after it. A delete that failed has nothing to bring back; its own
    // failure is shown.
    io.current
      .write((fresh) => {
        const out = d.out;
        if (!d.gone || !out || io.current.has?.(fresh, out.item)) return null;
        return [...fresh.slice(0, out.at), out.item, ...fresh.slice(out.at)];
      })
      .catch((e: Error) => fail(`Not restored «${d.label}»: ${e.message}`));
  };

  return {
    /** The rows of `list` (by `key`) as they stand, with the Undo row of the last delete in its place: in
     *  place of its row while the hub has not answered, then where that row stood. */
    rows<R extends { key: string }>(list: R[], row: (r: R) => VNode | null): (VNode | null)[] {
      const d = last.current;
      if (!d) return list.map(row);
      const shown = (d.done ? list : list.filter((r) => r.key !== d.key)).map(row);
      // No key of a row has a line break.
      shown.splice(Math.min(d.row, shown.length), 0, <UndoRow key={'\nundo'} label={d.label} onUndo={undo} />);
      return shown;
    },
    /** Deletes the item of `key`, whose row is the `row`th of the list on show. */
    remove: (key: string, row: number) => {
      const d: Deleted<T> = { key, label: io.current.label(key), row, done: false, out: null, gone: false, sent: Promise.resolve() };
      d.sent = io.current.write(
        (fresh) => {
          const at = io.current.placeOf(fresh, key);
          if (at < 0) return null;
          d.out = { at, item: fresh[at] };
          return fresh.filter((_, i) => i !== at);
        },
        () => {
          d.gone = true;
        },
      );
      clearTimeout(timer.current);
      set(d);
      timer.current = setTimeout(() => {
        if (last.current === d) set(null);
      }, UNDO_MS);
      d.sent.then(
        () => {
          d.done = true;
          // Gone from the hub's list before it: nothing to undo.
          if (last.current === d) set(d.out ? d : null);
        },
        (e: Error) => {
          if (last.current === d) set(null);
          fail(`Not deleted «${d.label}»: ${e.message}`);
        },
      );
    },
  };
}

/** The first line of a text, for a name in "Deleted «…»". */
export const firstLine = (text: string) => text.trim().split('\n')[0];
