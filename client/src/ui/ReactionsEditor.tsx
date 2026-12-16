import type { ComponentChildren } from 'preact';
import { useEffect, useRef, useState } from 'preact/hooks';
import type { ReactionOption } from '../proto';
import { IconPlus, IconWarn } from './icons';
import { ListHead, ListRow, NewRow, useListWrites, useOpenRows, useUndoDelete } from './listrow';

/** What "No turn" does, as the opened reaction's checkbox says it. */
const QUIET = 'The agent reads it with your next message: it does not answer it on its own';

/** Where the reaction of `emoji` is in `list`; -1 when it has none. */
const placeOf = (list: ReactionOption[], emoji: string) => list.findIndex((o) => o.emoji === emoji);

/** The user's reactions in the order the panel shows them (SPEC 0.306): a row is the emoji and
 *  what it means to the agent, "read with your next message" when the agent gets it without a
 *  turn; it opens to edit both and that in place, with Delete. With `agent` it is the list of
 *  the emoji agents react with (SPEC 0.311): no "without a turn" (an agent's reaction never
 *  starts one), at most `limit` entries, a meaning of at most 80 characters, its entries keeping
 *  `quiet` false, and under a meaning the user's own (`own`) meaning of the same emoji when it
 *  is another. Saved as `QuickMessagesEditor` saves, a reaction found by its emoji: every change
 *  reads the hub's list first and sends it whole with the one change made to it; a delete goes at
 *  once and offers its Undo, which puts nothing back when the emoji is there again; a failure
 *  says so under the list, or in `notice` (the app's) once the list is off the page. `read` reads
 *  the hub's list and returns it (and, where the page has it, puts it where `list` comes from);
 *  `store` sends a whole list. `headExtra` stands in the list's head before Add. */
export function ReactionsEditor({
  title,
  list,
  read,
  store,
  agent = false,
  limit,
  own,
  headExtra,
  phone,
  notice,
}: {
  title: string;
  list: ReactionOption[];
  read: () => Promise<ReactionOption[]>;
  store: (list: ReactionOption[]) => Promise<void>;
  agent?: boolean;
  /** At most this many entries: Add is off at it. */
  limit?: number;
  own?: ReactionOption[];
  headExtra?: ComponentChildren;
  phone?: boolean;
  notice: (text: string) => void;
}) {
  const name = agent ? 'agent-reaction' : 'reaction';
  const write = useListWrites(read, store);
  const rows = useOpenRows();
  // The form of a new reaction, open at the top of the list, and what is typed in it.
  const [adding, setAdding] = useState(false);
  const [draft, setDraft] = useState<Fields>(EMPTY);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    read().catch(() => {});
  }, []);

  /** Runs a write; `true` when the hub has it, else its error shows under the list. */
  const run = async (change: (fresh: ReactionOption[]) => ReactionOption[] | null, setRunning: (on: boolean) => void) => {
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

  const made = (f: Fields): ReactionOption => ({ emoji: f.emoji.trim(), meaning: f.meaning.trim(), quiet: !agent && f.quiet });
  const full = limit !== undefined && list.length >= limit;
  // An opened reaction another device deleted meanwhile stays open at the end, as it was last
  // seen, with what is typed in it: Save adds it, Cancel lets it go.
  const seen = useRef(new Map<string, ReactionOption>());
  for (const o of list) seen.current.set(o.emoji, o);
  const gone = useUndoDelete({
    write,
    placeOf,
    has: (l, o) => placeOf(l, o.emoji) >= 0,
    label: (emoji) => `${emoji} ${seen.current.get(emoji)?.meaning ?? ''}`.trim(),
    show: setError,
    notice,
  });
  const keyed = list.map((o) => ({ key: o.emoji, o, left: false }));
  for (const emoji of rows.keys) if (placeOf(list, emoji) < 0) keyed.push({ key: emoji, o: seen.current.get(emoji)!, left: true });
  const shown = gone.rows(keyed, ({ o, left }) => {
    const mine = own?.find((r) => r.emoji === o.emoji);
    return (
      <ReactionRow
        key={o.emoji}
        agent={agent}
        phone={phone}
        option={o}
        clash={mine && mine.meaning !== o.meaning ? mine.meaning : undefined}
        open={rows.isOpen(o.emoji)}
        onToggle={() => rows.toggle(o.emoji)}
        onSave={async (f, setRunning) => {
          // The reaction the edit started from, wherever it is now; gone: the new one is added.
          const next = made(f);
          const saved = await run((fresh) => {
            const at = placeOf(fresh, o.emoji);
            return at < 0 ? [...fresh, next] : fresh.map((r, i) => (i === at ? next : r));
          }, setRunning);
          if (saved) rows.set(o.emoji, false);
          return saved;
        }}
        onCancel={() => {
          rows.set(o.emoji, false);
          setError(null);
        }}
        onDelete={
          left
            ? undefined
            : () => {
                rows.set(o.emoji, false);
                setError(null);
                gone.remove(o.emoji, keyed.findIndex((k) => k.key === o.emoji));
              }
        }
      />
    );
  });
  return (
    <>
      <ListHead title={title}>
        {headExtra}
        <button
          type="button"
          class={`btn btn-small btn-${name}-add`}
          disabled={adding || full}
          title={full ? `At most ${limit}` : undefined}
          onClick={() => setAdding(true)}
        >
          <IconPlus size={14} />
          Add
        </button>
      </ListHead>
      {(adding || shown.length > 0) && (
        <div class={`lrows ${name}-list`}>
          {adding && (
            <NewRow>
              <ReactionForm
                agent={agent}
                value={draft}
                onChange={setDraft}
                busy={busy}
                onSave={async () => {
                  const next = made(draft);
                  if (await run((fresh) => [...fresh, next], setBusy)) {
                    setAdding(false);
                    setDraft(EMPTY);
                  }
                }}
                onCancel={() => {
                  setAdding(false);
                  setDraft(EMPTY);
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

type Fields = { emoji: string; meaning: string; quiet: boolean };
const EMPTY: Fields = { emoji: '', meaning: '', quiet: false };

/** A reaction's row: its emoji and meaning, the line about another meaning of its emoji
 *  (`clash`), and "read with your next message"; opened, its form with what is typed, kept while
 *  the row is closed. A row opened with nothing typed since its form was filled (by the last
 *  opening, Cancel or Save) fills it again from `option`, the reaction as the list has it now.
 *  Cancel puts the reaction back. */
function ReactionRow({
  agent,
  phone,
  option,
  clash,
  open,
  onToggle,
  onSave,
  onCancel,
  onDelete,
}: {
  agent: boolean;
  phone?: boolean;
  option: ReactionOption;
  clash?: string;
  open: boolean;
  onToggle: () => void;
  /** `true` once the hub has it. */
  onSave: (f: Fields, setRunning: (on: boolean) => void) => Promise<boolean>;
  onCancel: () => void;
  /** None for a reaction the hub no longer has. */
  onDelete?: () => void;
}) {
  const [fields, setFields] = useState<Fields>(option);
  const typed = useRef(false);
  const fill = () => {
    typed.current = false;
    setFields(option);
  };
  const [busy, setBusy] = useState(false);
  // Beside the meaning on a computer, under it on a phone.
  const quiet = option.quiet && <span class="reaction-quiet-tag">read with your next message</span>;
  return (
    <ListRow
      open={open}
      onToggle={() => {
        if (!open && !typed.current) fill();
        onToggle();
      }}
      label={`${option.emoji} ${option.meaning}`}
      cls={`${agent ? 'agent-reaction-row' : 'reaction-row'}`}
      head={
        <>
          <span class="reaction-emoji">{option.emoji}</span>
          <span class="lrow-text lrow-lines">
            <span class="reaction-text">{option.meaning}</span>
            {clash && (
              <span class="reaction-clash">
                <IconWarn size={12} />
                In your reactions {option.emoji} means “{clash}”
              </span>
            )}
            {phone && quiet}
          </span>
          {!phone && quiet}
        </>
      }
    >
      <ReactionForm
        agent={agent}
        value={fields}
        onChange={(f) => {
          typed.current = true;
          setFields(f);
        }}
        busy={busy}
        onSave={async () => {
          if (await onSave(fields, setBusy)) typed.current = false;
        }}
        onCancel={() => {
          fill();
          onCancel();
        }}
        onDelete={onDelete}
      />
    </ListRow>
  );
}

function ReactionForm({
  agent,
  value: f,
  onChange: setF,
  busy,
  onSave,
  onCancel,
  onDelete,
}: {
  agent: boolean;
  value: Fields;
  onChange: (f: Fields) => void;
  busy: boolean;
  onSave: () => void;
  onCancel: () => void;
  onDelete?: () => void;
}) {
  const name = agent ? 'agent-reaction' : 'reaction';
  return (
    <form
      class={`${name}-form reaction-fields`}
      onSubmit={(e) => {
        e.preventDefault();
        onSave();
      }}
    >
      <div class="reaction-inputs">
        <input
          class="input reaction-emoji-input"
          name={`${name}-emoji`}
          aria-label={agent ? 'Agent reaction emoji' : 'Reaction emoji'}
          maxLength={16}
          autoFocus={!onDelete}
          value={f.emoji}
          onInput={(e) => setF({ ...f, emoji: (e.target as HTMLInputElement).value })}
        />
        <input
          class="input reaction-meaning-input"
          name={`${name}-meaning`}
          aria-label={agent ? 'What the agent reaction means' : 'What the reaction means'}
          maxLength={agent ? 80 : 500}
          value={f.meaning}
          onInput={(e) => setF({ ...f, meaning: (e.target as HTMLInputElement).value })}
        />
      </div>
      {!agent && (
        <label class="reaction-quiet">
          <input
            type="checkbox"
            name="reaction-quiet"
            checked={f.quiet}
            onChange={(e) => setF({ ...f, quiet: (e.target as HTMLInputElement).checked })}
          />
          {QUIET}
        </label>
      )}
      <div class="lrow-actions">
        <button type="submit" class={`btn btn-small btn-primary btn-${name}-save`} disabled={busy || !f.emoji.trim() || !f.meaning.trim()}>
          Save
        </button>
        <button type="button" class={`btn btn-small btn-${name}-cancel`} disabled={busy} onClick={onCancel}>
          Cancel
        </button>
        {onDelete && (
          <button type="button" class={`btn btn-small btn-ghost lrow-delete btn-${name}-delete`} disabled={busy} onClick={onDelete}>
            Delete
          </button>
        )}
      </div>
    </form>
  );
}
