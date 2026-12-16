// "Models" of Settings: the user's own model names (SPEC §3 User), listed in every Claude model
// menu, and (SPEC 0.144) the owner's model providers, an Anthropic-compatible
// endpoint with one model each, which a session picks in its model menu. The hub keeps these
// descriptions; a worker runs one only if its worker.toml allows the name with the same
// base_url, and keeps the key, so each row says which workers allow it and, opened, what to add.

import { useEffect, useMemo, useRef, useState } from 'preact/hooks';
import { ApiError, type ProviderFields, type ProviderProbe } from '../api';
import type { AppState } from '../app';
import type { ModelProvider } from '../proto';
import { IconPlus } from './icons';
import { ListHead, ListRow, NewRow, useListWrites, useOpenRows, useUndoDelete } from './listrow';
import { useUrlProbe } from './urlprobe';

const EMPTY: ProviderFields = { name: '', label: '', base_url: '', model: '' };

export function ProvidersSection({ app }: { app: AppState }) {
  const rows = useOpenRows();
  // The provider being edited: its id, `new` for one being added, `clone:<id>` for one cloned
  // from that provider (its form in that provider's opened row), or none.
  const [editing, setEditing] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const act = async (fn: () => Promise<void>) => {
    setError(null);
    try {
      await fn();
    } catch (e) {
      setError((e as Error).message);
    }
  };
  const create = (f: ProviderFields) =>
    act(async () => {
      await app.saveProvider(undefined, f);
      setEditing(null);
    });
  // The hub cannot bring a deleted provider back: asked first, no Undo.
  const remove = (p: ModelProvider) => {
    if (!confirm(`Delete the provider “${p.label}”?`)) return;
    void act(() => app.deleteProvider(p.id));
  };
  const workersOf = (p: ModelProvider) => p.workers.map((w) => app.workerName(w) ?? w).join(', ');
  return (
    <>
      <div class="settings-block settings-model-names">
        <ModelNames app={app} />
      </div>
      <div class="settings-block settings-providers">
        <ListHead title="Providers" count={app.providers.length ? String(app.providers.length) : 'none'}>
          <button type="button" class="btn btn-small btn-add-provider" disabled={editing === 'new'} onClick={() => setEditing('new')}>
            <IconPlus size={14} />
            Add
          </button>
        </ListHead>
        {app.providers.length === 0 && editing !== 'new' && (
          <p class="list-empty">
            An Anthropic-compatible endpoint with one model, picked in a session’s model menu. A worker offers it once that machine’s own
            settings allow it; the key stays on the machine.
          </p>
        )}
        {(app.providers.length > 0 || editing === 'new') && (
          <div class="lrows provider-list">
            {editing === 'new' && (
              <NewRow>
                <ProviderForm app={app} initial={EMPTY} onCancel={() => setEditing(null)} onSave={create} />
              </NewRow>
            )}
            {app.providers.map((p) => (
              <ListRow
                key={p.id}
                open={rows.isOpen(p.id)}
                onToggle={() => rows.toggle(p.id)}
                label={p.label}
                cls="provider-row"
                head={
                  <span class="lrow-text provider-text">
                    <span class="provider-label">{p.label}</span>
                    <span class="provider-model mono">{p.model}</span>
                    <span class={`provider-on ${p.workers.length ? '' : 'is-waiting'}`}>{p.workers.length ? `on ${workersOf(p)}` : 'on no worker yet'}</span>
                  </span>
                }
              >
                {editing === p.id ? (
                  <ProviderForm
                    app={app}
                    initial={p}
                    onCancel={() => setEditing(null)}
                    onSave={(f) =>
                      act(async () => {
                        await app.saveProvider(p.id, f);
                        setEditing(null);
                      })
                    }
                  />
                ) : editing === `clone:${p.id}` ? (
                  <ProviderForm app={app} initial={cloneFields(p)} cloneOf={p.name} onCancel={() => setEditing(null)} onSave={create} />
                ) : (
                  <>
                    <div class="lrow-line provider-meta mono">
                      {p.model} · {p.base_url}
                    </div>
                    <div class="lrow-line provider-workers">
                      {p.workers.length ? (
                        `on ${workersOf(p)}`
                      ) : (
                        <>
                          no worker allows it yet: add to a worker.toml{' '}
                          <code class="mono">
                            [providers.{p.name}] base_url = "{p.base_url}"
                          </code>
                        </>
                      )}
                    </div>
                    <div class="lrow-actions">
                      <button type="button" class="btn btn-small btn-ghost btn-edit-provider" onClick={() => setEditing(p.id)}>
                        Edit
                      </button>
                      <button type="button" class="btn btn-small btn-ghost btn-clone-provider" onClick={() => setEditing(`clone:${p.id}`)}>
                        Clone
                      </button>
                      <button type="button" class="btn btn-small btn-ghost lrow-delete btn-delete-provider" onClick={() => remove(p)}>
                        Delete
                      </button>
                    </div>
                  </>
                )}
              </ListRow>
            ))}
          </div>
        )}
        {error && <div class="error-text">{error}</div>}
      </div>
    </>
  );
}

/** The user's own model names (SPEC §3 User): each one an item of every Claude model menu,
 *  between the families and "Another model…", picked as if typed there; the same on every
 *  device. A row is a name; it opens to edit the name in place, with Delete; "Add" opens a new
 *  one at the top. Writes go as `useListWrites` sends them, a name found in the hub's list by
 *  itself; a delete goes at once and offers its Undo (`useUndoDelete`), which puts nothing back
 *  when the name is there again. */
function ModelNames({ app }: { app: AppState }) {
  const names = app.me?.models ?? [];
  const write = useListWrites(
    () => app.refreshUserModels(),
    (list) => app.setUserModels(list),
  );
  const rows = useOpenRows();
  // The form of a new name, open at the top of the list, and what is typed in it.
  const [adding, setAdding] = useState(false);
  const [draft, setDraft] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    app.refreshUserModels().catch(() => {});
  }, [app]);

  const gone = useUndoDelete({
    write,
    placeOf: (list: string[], name: string) => list.indexOf(name),
    has: (list, name) => list.includes(name),
    label: (name) => name,
    show: setError,
    notice: (text) => app.setListNotice(text),
  });

  /** Runs a write; `true` when the hub has it, else its refusal shows under the list. */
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
    const name = draft.trim();
    if (await run((fresh) => [...fresh, name], setBusy)) {
      setAdding(false);
      setDraft('');
    }
  };

  const keyed = names.map((name) => ({ key: name, name, left: false }));
  // An opened name another device deleted meanwhile stays open at the end, with what is typed
  // in it: Save adds it, Cancel lets it go.
  for (const name of rows.keys) if (!names.includes(name)) keyed.push({ key: name, name, left: true });
  const shown = gone.rows(keyed, ({ name, left }) => (
    <ModelNameRow
      key={name}
      name={name}
      open={rows.isOpen(name)}
      onToggle={() => rows.toggle(name)}
      onSave={async (next, setRunning) => {
        // The name the edit started from, wherever it is now; gone: the new one is added.
        const saved = await run((fresh) => {
          const at = fresh.indexOf(name);
          return at < 0 ? [...fresh, next] : fresh.map((m, i) => (i === at ? next : m));
        }, setRunning);
        if (saved) rows.set(name, false);
      }}
      onCancel={() => {
        rows.set(name, false);
        setError(null);
      }}
      onDelete={
        left
          ? undefined
          : () => {
              rows.set(name, false);
              setError(null);
              gone.remove(name, keyed.findIndex((k) => k.key === name));
            }
      }
    />
  ));
  return (
    <>
      <ListHead title="Model names" count={names.length ? String(names.length) : 'none'}>
        <button type="button" class="btn btn-small btn-model-name-add" disabled={adding} onClick={() => setAdding(true)}>
          <IconPlus size={14} />
          Add
        </button>
      </ListHead>
      {shown.length === 0 && !adding && (
        <p class="list-empty">Each is an item of every Claude model menu, picked as if typed under “Another model…”.</p>
      )}
      {(adding || shown.length > 0) && (
        <div class="lrows model-name-list">
          {adding && (
            <NewRow>
              <ModelNameForm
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

/** A model name's row: the name; opened, its form with what is typed, kept while the row is
 *  closed. Cancel puts the name back. */
function ModelNameRow({
  name,
  open,
  onToggle,
  onSave,
  onCancel,
  onDelete,
}: {
  name: string;
  open: boolean;
  onToggle: () => void;
  onSave: (name: string, setRunning: (on: boolean) => void) => void;
  onCancel: () => void;
  /** None for a name the hub no longer has. */
  onDelete?: () => void;
}) {
  const [draft, setDraft] = useState(name);
  const [busy, setBusy] = useState(false);
  return (
    <ListRow open={open} onToggle={onToggle} label={name} cls="model-name-row" head={<span class="lrow-text model-name mono">{name}</span>}>
      <ModelNameForm
        value={draft}
        onInput={setDraft}
        busy={busy}
        onSave={() => onSave(draft.trim(), setBusy)}
        onCancel={() => {
          setDraft(name);
          onCancel();
        }}
        onDelete={onDelete}
      />
    </ListRow>
  );
}

function ModelNameForm({
  value,
  onInput,
  busy,
  autoFocus,
  onSave,
  onCancel,
  onDelete,
}: {
  value: string;
  onInput: (name: string) => void;
  busy: boolean;
  autoFocus?: boolean;
  onSave: () => void;
  onCancel: () => void;
  onDelete?: () => void;
}) {
  return (
    <form
      class="model-name-form"
      onSubmit={(e) => {
        e.preventDefault();
        if (value.trim() && !busy) onSave();
      }}
    >
      <input
        class="input mono"
        type="text"
        name="model-name"
        aria-label="Model name"
        placeholder="Model name"
        autoFocus={autoFocus}
        value={value}
        onInput={(e) => onInput((e.target as HTMLInputElement).value)}
      />
      <div class="lrow-actions">
        <button type="submit" class="btn btn-small btn-primary btn-model-name-save" disabled={busy || !value.trim()}>
          Save
        </button>
        <button type="button" class="btn btn-small btn-model-name-cancel" disabled={busy} onClick={onCancel}>
          Cancel
        </button>
        {onDelete && (
          <button type="button" class="btn btn-small btn-ghost lrow-delete btn-model-name-delete" disabled={busy} onClick={onDelete}>
            Delete
          </button>
        )}
      </div>
    </form>
  );
}

/** The fields of a new provider cloned from `p`: all but the key, which the hub never has. The
 *  name and the label say it is a copy until another model is picked; they follow that model. */
export function cloneFields(p: ModelProvider): ProviderFields {
  return {
    name: `${p.name.slice(0, 59).replace(/-+$/, '')}-copy`,
    label: `${p.label} copy`,
    base_url: p.base_url,
    model: p.model,
    context_tokens: p.context_tokens,
  };
}

type Key = 'name' | 'label' | 'base_url' | 'model' | 'context_tokens';

/** A provider name from a model id: `Qwen3.8 27B` -> `qwen3-8-27b`. */
export function providerNameOf(model: string): string {
  return model
    .toLowerCase()
    .replace(/[^a-z0-9_-]/g, '-')
    .replace(/-+/g, '-')
    .replace(/^-+|-+$/g, '')
    .slice(0, 64)
    .replace(/-+$/, '');
}

type Probe = { state: 'busy' } | { state: 'done'; text: string; error?: boolean };

/** The probe's answer for the line under the base URL. */
function probeText(r: ProviderProbe): Probe {
  if (r.models.length) return { state: 'done', text: r.models.length === 1 ? '1 model' : `${r.models.length} models` };
  return { state: 'done', text: r.error ?? 'No models listed', error: true };
}

function ProviderForm({
  app,
  initial,
  cloneOf,
  onSave,
  onCancel,
}: {
  app: AppState;
  initial: ProviderFields;
  /** The name of the provider this one is cloned from: the URL is checked at once (the model
   *  list) as that provider, and the fields other than the URL and the model follow a model
   *  picked. */
  cloneOf?: string;
  onSave: (f: ProviderFields) => void;
  onCancel: () => void;
}) {
  const [f, setF] = useState<ProviderFields>(initial);
  const [models, setModels] = useState<ProviderProbe['models']>([]);
  const [probe, setProbe] = useState<Probe | null>(null);
  // The fields the owner typed in: a probe fills only the others. An edit starts with all.
  const touched = useRef(
    new Set<Key>(cloneOf !== undefined ? ['base_url', 'model'] : initial === EMPTY ? [] : ['name', 'label', 'base_url', 'model', 'context_tokens']),
  );
  const listId = useMemo(() => `provider-models-${Math.random().toString(36).slice(2)}`, []);

  /** The fields that follow a model, those not typed in. */
  const follow = (cur: ProviderFields, model: string, list: ProviderProbe['models']): ProviderFields => {
    const next = { ...cur };
    const t = touched.current;
    const m = list.find((x) => x.id === model);
    if (!t.has('context_tokens')) next.context_tokens = m?.context_tokens;
    if (!t.has('name')) next.name = providerNameOf(model);
    if (!t.has('label')) next.label = model;
    return next;
  };

  const urlProbe = useUrlProbe(f.base_url, (url, current) => {
    setProbe({ state: 'busy' });
    // A clone's endpoint is read first by a worker that allows its source: it holds the key.
    const name = (cloneOf !== undefined && !touched.current.has('name') ? cloneOf : f.name.trim()) || undefined;
    // Through a promise: an api without the call (a stub) is a failed check, not a throw.
    Promise.resolve(url).then((x) => app.api.probeProvider(x, name)).then(
      (r) => {
        if (!current()) return;
        setModels(r.models);
        setProbe(probeText(r));
        if (!touched.current.has('model') && r.models.length) {
          const model = r.models[0].id;
          setF((cur) => follow({ ...cur, model }, model, r.models));
        }
      },
      (e) => {
        if (!current()) return;
        setModels([]);
        setProbe({
          state: 'done',
          error: true,
          text: e instanceof ApiError && e.code === 'worker_offline' ? 'No worker is online to read it' : (e as Error).message,
        });
      },
    );
  }, cloneOf !== undefined);

  const set = (key: Key, v: string) => {
    touched.current.add(key);
    // From the state at the time: browser autofill sets several fields before a render.
    if (key === 'context_tokens') setF((cur) => ({ ...cur, context_tokens: v.trim() ? Number(v.trim()) : undefined }));
    else if (key === 'model') setF((cur) => follow({ ...cur, model: v }, v.trim(), models));
    else setF((cur) => ({ ...cur, [key]: v }));
  };

  const field = (key: 'name' | 'label' | 'base_url' | 'model', label: string, placeholder: string, extra = {}) => (
    <label class="field">
      <span class="field-label">{label}</span>
      <input
        class={`input ${key === 'label' ? '' : 'mono'}`}
        name={`provider_${key}`}
        placeholder={placeholder}
        autocomplete="off"
        value={f[key]}
        onInput={(e) => set(key, (e.currentTarget as HTMLInputElement).value)}
        {...extra}
      />
    </label>
  );
  return (
    <form
      class="provider-form"
      onSubmit={(e) => {
        e.preventDefault();
        onSave(f);
      }}
    >
      {field('base_url', 'Base URL', 'http://192.168.1.229:8082', urlProbe)}
      {probe && (
        <span class={`small provider-probe ${probe.state === 'done' && probe.error ? 'error-text' : 'muted'}`} role="status">
          {probe.state === 'busy' ? 'Checking…' : probe.text}
        </span>
      )}
      {field('model', 'Model', 'qwen3.8-27b', { list: listId })}
      <datalist id={listId}>
        {models.map((m) => (
          <option key={m.id} value={m.id} />
        ))}
      </datalist>
      <label class="field">
        <span class="field-label">Context window, tokens (optional)</span>
        <input
          class="input mono"
          name="provider_context_tokens"
          inputMode="numeric"
          placeholder="200000"
          value={f.context_tokens ?? ''}
          onInput={(e) => set('context_tokens', (e.currentTarget as HTMLInputElement).value)}
        />
      </label>
      {field('name', 'Name, as in [providers.<name>]', 'qwen-local')}
      {field('label', 'Label', 'Qwen 3.8 (local)')}
      <div class="actions">
        <button type="submit" class="btn btn-primary btn-save-provider">
          Save
        </button>
        <button type="button" class="btn btn-ghost" onClick={onCancel}>
          Cancel
        </button>
      </div>
    </form>
  );
}
