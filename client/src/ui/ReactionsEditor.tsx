import { useEffect, useState } from 'preact/hooks';
import type { ReactionOption } from '../proto';
import { IconPlus } from './icons';

/** The user's reactions in the order the panel shows them: each with its emoji, what it means to
 *  the agent and a "No turn" checkbox (the agent reads it with the next message), and a form to
 *  add one and to edit one in place (SPEC 0.306). With `agent` it is the list of the emoji agents
 *  react with (SPEC 0.311): no "No turn" (an agent's reaction never starts one), at most
 *  `limit` entries, a meaning of at most 80 characters; its entries keep `quiet` false. Saved as `QuickMessagesEditor` saves: every
 *  change reads the hub's list first and sends it whole with the one change made to it, so what
 *  another device changed meanwhile stays. `read` reads the hub's list and returns it (and,
 *  where the page has it, puts it where `list` comes from); `store` sends a whole list. */
export function ReactionsEditor({
  list,
  read,
  store,
  agent = false,
  limit,
}: {
  list: ReactionOption[];
  read: () => Promise<ReactionOption[]>;
  store: (list: ReactionOption[]) => Promise<void>;
  agent?: boolean;
  /** At most this many entries: Add is off at it. */
  limit?: number;
}) {
  const name = agent ? 'agent-reaction' : 'reaction';
  // The open form: `from` is the emoji an edit started from, `null` for a new reaction.
  const [editing, setEditing] = useState<{ from: string | null } | null>(null);
  const [emoji, setEmoji] = useState('');
  const [meaning, setMeaning] = useState('');
  const [quiet, setQuiet] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    read().catch(() => {});
  }, []);

  const open = (from: ReactionOption | null) => {
    setEditing({ from: from?.emoji ?? null });
    setEmoji(from?.emoji ?? '');
    setMeaning(from?.meaning ?? '');
    setQuiet(from?.quiet ?? false);
    setError(null);
  };

  /** `change` makes the new list out of the hub's current one; `null`: nothing to send. */
  const save = async (change: (fresh: ReactionOption[]) => ReactionOption[] | null) => {
    setBusy(true);
    setError(null);
    try {
      const next = change(await read());
      if (next) await store(next);
      setEditing(null);
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setBusy(false);
    }
  };

  const submit = (e: Event) => {
    e.preventDefault();
    if (!editing) return;
    const { from } = editing;
    const made = { emoji: emoji.trim(), meaning: meaning.trim(), quiet: !agent && quiet };
    save((fresh) => {
      if (from === null) return [...fresh, made];
      // The reaction the edit started from, wherever it is now; gone: the new one is added.
      const at = fresh.findIndex((o) => o.emoji === from);
      return at < 0 ? [...fresh, made] : fresh.map((o, i) => (i === at ? made : o));
    });
  };

  /** `change` of the reaction with this emoji, wherever it is in the hub's list now. */
  const change = (of: string, make: (o: ReactionOption) => ReactionOption | null) =>
    save((fresh) => {
      const at = fresh.findIndex((o) => o.emoji === of);
      if (at < 0) return null;
      const made = make(fresh[at]);
      return made ? fresh.map((o, i) => (i === at ? made : o)) : fresh.filter((_, i) => i !== at);
    });

  const form = (
    <form class={`add-workspace ${name}-form`} onSubmit={submit}>
      <input
        class="input reaction-emoji-input"
        name={`${name}-emoji`}
        aria-label={agent ? 'Agent reaction emoji' : 'Reaction emoji'}
        maxLength={16}
        value={emoji}
        onInput={(e) => setEmoji((e.target as HTMLInputElement).value)}
      />
      <input
        class="input"
        name={`${name}-meaning`}
        aria-label={agent ? 'What the agent reaction means' : 'What the reaction means'}
        maxLength={agent ? 80 : 500}
        value={meaning}
        onInput={(e) => setMeaning((e.target as HTMLInputElement).value)}
      />
      {!agent && (
        <label class="reaction-quiet">
          <input type="checkbox" name="reaction-quiet" checked={quiet} onChange={(e) => setQuiet((e.target as HTMLInputElement).checked)} />
          No turn
        </label>
      )}
      <div class="row">
        <button type="submit" class={`btn btn-small btn-primary btn-${name}-save`} disabled={busy || !emoji.trim() || !meaning.trim()}>
          Save
        </button>
        <button
          type="button"
          class={`btn btn-small btn-${name}-cancel`}
          disabled={busy}
          onClick={() => {
            setEditing(null);
            setError(null);
          }}
        >
          Cancel
        </button>
      </div>
    </form>
  );
  // An open form holds the rest: a delete or another edit would close it and lose its text.
  const held = busy || editing !== null;
  // The row an edit stands in place of, found by its emoji as the save finds it: the list may
  // change under the form (another device). Gone from the list: the form stands at the end.
  const at = editing?.from != null ? list.findIndex((o) => o.emoji === editing.from) : -1;

  return (
    <>
      {list.map((o, i) =>
        i === at ? (
          <div key={o.emoji}>{form}</div>
        ) : (
          <div key={o.emoji} class={`${name}-row ps-card`}>
            <span class="reaction-emoji">{o.emoji}</span>
            <div class="reaction-text">{o.meaning}</div>
            {!agent && (
              <label class="reaction-quiet">
                <input
                  type="checkbox"
                  class="reaction-quiet-box"
                  checked={o.quiet}
                  disabled={held}
                  onChange={() => change(o.emoji, (r) => ({ ...r, quiet: !o.quiet }))}
                />
                No turn
              </label>
            )}
            <div class="row ps-buttons">
              <button type="button" class={`btn btn-small btn-${name}-edit`} disabled={held} onClick={() => open(o)}>
                Edit
              </button>
              <button type="button" class={`btn btn-small btn-ghost btn-${name}-delete`} disabled={held} onClick={() => change(o.emoji, () => null)}>
                Delete
              </button>
            </div>
          </div>
        ),
      )}
      {error && <div class="error-text">{error}</div>}
      {editing && at < 0 ? (
        form
      ) : (
        <div class="row ps-buttons">
          <button
            type="button"
            class={`btn btn-primary btn-${name}-add`}
            disabled={held || (limit !== undefined && list.length >= limit)}
            title={limit !== undefined && list.length >= limit ? `At most ${limit}` : undefined}
            onClick={() => open(null)}
          >
            <IconPlus size={15} />
            {agent ? 'Add an agent reaction' : 'Add a reaction'}
          </button>
        </div>
      )}
    </>
  );
}
