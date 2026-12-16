import { useEffect, useState } from 'preact/hooks';
import { IconPlus } from './icons';
import { ListHead, ListRow, NewRow, firstLine, useListWrites, useOpenRows, useUndoDelete } from './listrow';

/** The list keeps no ids and may hold a text twice: a row is its text and how many equal texts
 *  stand before it, which stays when other texts come or go. */
function withKeys(list: string[]): { key: string; text: string }[] {
  const seen = new Map<string, number>();
  return list.map((text) => {
    const n = seen.get(text) ?? 0;
    seen.set(text, n + 1);
    return { key: `${n}:${text}`, text };
  });
}

const textOf = (key: string) => key.slice(key.indexOf(':') + 1);

/** Where the message of `key` is in `list`: its text's n-th place there, the text's last when
 *  the list has fewer of it now; -1 when it has none. */
function placeOf(list: string[], key: string): number {
  const n = Number(key.slice(0, key.indexOf(':')));
  const text = textOf(key);
  const at = list.flatMap((m, i) => (m === text ? [i] : []));
  return at.length ? at[Math.min(n, at.length - 1)] : -1;
}

/** A list of quick messages in the order it is kept: the project's list in project settings, the
 *  user's own in Settings (`title` there). A row opens to edit its text in place, with Delete;
 *  "Add" opens a new one at the top. Rows open and close each on its own. `list` is the one on
 *  show; `read` reads the hub's list and returns it (and, where the page has it, puts it where
 *  `list` comes from); `store` sends a whole list. Writes go as `useListWrites` sends them: a
 *  change finds its message in the hub's list by its text (and which of equal texts it is). A
 *  delete goes at once and offers its Undo (`useUndoDelete`); a failure says so under the list,
 *  or in `notice` (the app's) once the list is off the page. */
export function QuickMessagesEditor({
  id,
  title,
  list,
  read,
  store,
  notice,
}: {
  id: string;
  title?: string;
  list: string[];
  read: () => Promise<string[]>;
  store: (list: string[]) => Promise<void>;
  notice: (text: string) => void;
}) {
  const write = useListWrites(read, store);
  const rows = useOpenRows();
  // The form of a new message, open at the top of the list, and what is typed in it.
  const [adding, setAdding] = useState(false);
  const [draft, setDraft] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    read().catch(() => {});
  }, [id]);

  const gone = useUndoDelete({
    write,
    placeOf,
    label: (key) => firstLine(textOf(key)),
    show: setError,
    notice,
  });

  /** Runs a write; `true` when the hub has it, else its error shows under the list. */
  const run = async (change: (fresh: string[]) => string[] | null, setRunning: (on: boolean) => void): Promise<boolean> => {
    setRunning(true);
    setError(null);
    try {
      await write(change);
      return true;
    } catch (e) {
      setError((e as Error).message);
      return false;
    } finally {
      setRunning(false);
    }
  };

  const add = async () => {
    const text = draft;
    if (await run((fresh) => [...fresh, text], setBusy)) {
      setAdding(false);
      setDraft('');
    }
  };

  const keyed = withKeys(list).map((k) => ({ ...k, left: false }));
  // An opened message another device changed or deleted meanwhile stays open at the end, with
  // what is typed in it: Save adds it, Cancel lets it go.
  for (const key of rows.keys) if (!keyed.some((k) => k.key === key)) keyed.push({ key, text: textOf(key), left: true });
  const shown = gone.rows(keyed, ({ key, text, left }) => (
    <QuickRow
      key={key}
      text={text}
      open={rows.isOpen(key)}
      onToggle={() => rows.toggle(key)}
      onSave={async (next, setRunning) => {
        // The message the edit started from, wherever it is now; gone: the text is added.
        const saved = await run((fresh) => {
          const at = placeOf(fresh, key);
          return at < 0 ? [...fresh, next] : fresh.map((m, i) => (i === at ? next : m));
        }, setRunning);
        if (saved) rows.set(key, false);
      }}
      onCancel={() => {
        rows.set(key, false);
        setError(null);
      }}
      onDelete={
        left
          ? undefined
          : () => {
              rows.set(key, false);
              setError(null);
              gone.remove(key, keyed.findIndex((k) => k.key === key));
            }
      }
    />
  ));
  return (
    <>
      <ListHead title={title}>
        <button type="button" class="btn btn-small btn-quick-add" disabled={adding} onClick={() => setAdding(true)}>
          <IconPlus size={14} />
          Add
        </button>
      </ListHead>
      {(adding || shown.length > 0) && (
        <div class="lrows quick-list">
          {adding && (
            <NewRow>
              <QuickForm
                value={draft}
                onInput={setDraft}
                busy={busy}
                autoFocus
                onSave={add}
                onCancel={() => {
                  setAdding(false);
                  setDraft('');
                  setError(null);
                }}
              />
            </NewRow>
          )}
          {shown}
        </div>
      )}
      {error && <div class="error-text">{error}</div>}
    </>
  );
}

/** A message's row: its text, opened its form with what is typed, kept while the row is closed;
 *  Cancel puts the text back. */
function QuickRow({
  text,
  open,
  onToggle,
  onSave,
  onCancel,
  onDelete,
}: {
  text: string;
  open: boolean;
  onToggle: () => void;
  onSave: (text: string, setRunning: (on: boolean) => void) => void;
  onCancel: () => void;
  /** None for a message the hub no longer has. */
  onDelete?: () => void;
}) {
  const [draft, setDraft] = useState(text);
  const [busy, setBusy] = useState(false);
  return (
    <ListRow open={open} onToggle={onToggle} label={firstLine(text)} cls="quick-row" head={<span class="lrow-text quick-text">{text}</span>}>
      <QuickForm
        value={draft}
        onInput={setDraft}
        busy={busy}
        onSave={() => onSave(draft, setBusy)}
        onCancel={() => {
          setDraft(text);
          onCancel();
        }}
        onDelete={onDelete}
      />
    </ListRow>
  );
}

function QuickForm({
  value,
  onInput,
  busy,
  autoFocus,
  onSave,
  onCancel,
  onDelete,
}: {
  value: string;
  onInput: (text: string) => void;
  busy: boolean;
  autoFocus?: boolean;
  onSave: () => void;
  onCancel: () => void;
  onDelete?: () => void;
}) {
  return (
    <form
      class="quick-form"
      onSubmit={(e) => {
        e.preventDefault();
        onSave();
      }}
    >
      <textarea
        class="input quick-input"
        name="quick-message"
        // As tall as the text, up to ten lines; past that it scrolls.
        rows={Math.min(10, Math.max(2, value.split('\n').length))}
        aria-label="Quick message"
        autoFocus={autoFocus}
        value={value}
        onInput={(e) => onInput((e.target as HTMLTextAreaElement).value)}
      />
      <div class="lrow-actions">
        <button type="submit" class="btn btn-small btn-primary btn-quick-save" disabled={busy || !value.trim()}>
          Save
        </button>
        <button type="button" class="btn btn-small btn-quick-cancel" disabled={busy} onClick={onCancel}>
          Cancel
        </button>
        {onDelete && (
          <button type="button" class="btn btn-small btn-ghost lrow-delete btn-quick-delete" disabled={busy} onClick={onDelete}>
            Delete
          </button>
        )}
      </div>
    </form>
  );
}
