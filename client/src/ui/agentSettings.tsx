// A session's model: the menu of the chat header's model pill, of a new session's chip and of
// "Switch model" under a refusal (`modelMenuItems`, the name typed in `ModelName`), and the field
// of a room's agent (`ModelField`), which reports a value once it is chosen (a typed name on
// `change`). `undefined` is the runtime's default. A provider the worker allows (SPEC 0.144) is
// one more choice.

import { useEffect, useState } from 'preact/hooks';
import type { ModelProvider } from '../proto';
import type { MenuEntry } from './ContextMenu';
import { modelName } from './labels';

/** The `<option>` value of a provider: its id after this prefix. */
const PROVIDER = 'provider:';

/** The model aliases Claude Code takes; any other name is typed in. */
export const MODEL_ALIASES = ['opus', 'sonnet', 'haiku', 'fable'] as const;

/** The versions the menus list (SPEC 0.168), newest first in each family: Claude Code's own
 *  catalog gives a subscription only the aliases. */
export const MODEL_VERSIONS = [
  'claude-opus-5-6',
  'claude-opus-5-5',
  'claude-opus-5',
  'claude-opus-4-8',
  'claude-opus-4-7',
  'claude-opus-4-6',
  'claude-sonnet-5-6',
  'claude-sonnet-5-5',
  'claude-sonnet-5',
  'claude-sonnet-4-6',
  'claude-haiku-5-5',
  'claude-haiku-4-5',
  'claude-fable-5-2',
  'claude-fable-5-1',
  'claude-fable-5',
] as const;

/** A name typed in: neither Claude Code's default nor an alias, a version or a name of the
 *  user's own list (`models`) that the menus list. */
export const isTypedModel = (m: string | undefined, models: readonly string[]): boolean =>
  m !== undefined &&
  !(MODEL_ALIASES as readonly string[]).includes(m) &&
  !(MODEL_VERSIONS as readonly string[]).includes(m) &&
  !models.includes(m);

/** What a model menu picks: a Claude model (`undefined`: Claude Code's default) or a provider. */
export type ModelChoice = { model: string | undefined } | { provider: string };

/** The versions of one family (`opus`: claude-opus-*), newest first as in the whole list. */
const familyVersions = (alias: (typeof MODEL_ALIASES)[number]): string[] =>
  MODEL_VERSIONS.filter((m) => m.startsWith(`claude-${alias}-`));

/** The items of a model menu, the one now (`model`, `provider`) checked: Claude Code's default
 *  (left out with `withDefault: false`), a family each — Opus, Sonnet, Haiku, Fable: its alias
 *  picked by the item itself, its versions (SPEC 0.168) in its submenu; the family is checked
 *  for its alias and for each of its versions, and names the version as its `detail` ("4.8"),
 *  yet picked it is still its alias — then a name each of the user's own list (`models`), picked
 *  as typed, then "Another model…" (`onAnother`: the menu asks for the name next), then
 *  `providers`. */
export function modelMenuItems({
  model,
  provider,
  providers,
  models,
  withDefault = true,
  onPick,
  onAnother,
}: {
  model?: string;
  provider?: string;
  providers: ModelProvider[];
  models: string[];
  withDefault?: boolean;
  onPick: (choice: ModelChoice) => void;
  onAnother: () => void;
}): MenuEntry[] {
  const claude = !provider;
  // A version chosen in a family's submenu shows on the family, closed: "Opus  4.8".
  const detailOf = (alias: (typeof MODEL_ALIASES)[number]): string | undefined => {
    if (!claude || !model || !familyVersions(alias).includes(model)) return undefined;
    return modelName(model).slice(modelName(alias).length + 1);
  };
  const items: MenuEntry[] = [
    ...(withDefault
      ? [
          {
            label: "Claude Code's default",
            cls: 'btn-model-default',
            checked: claude && model === undefined,
            onSelect: () => onPick({ model: undefined }),
          },
        ]
      : []),
    ...MODEL_ALIASES.map((alias) => ({
      label: modelName(alias),
      cls: `btn-model-${alias}`,
      checked: claude && model !== undefined && (model === alias || familyVersions(alias).includes(model)),
      detail: detailOf(alias),
      onSelect: () => onPick({ model: alias }),
      submenu: familyVersions(alias).map(
        (m): MenuEntry => ({
          label: modelName(m),
          cls: `btn-model-${m}`,
          checked: claude && model === m,
          onSelect: () => onPick({ model: m }),
        }),
      ),
    })),
    ...models.map(
      (m): MenuEntry => ({
        label: m,
        cls: 'btn-model-listed',
        checked: claude && model === m,
        onSelect: () => onPick({ model: m }),
      }),
    ),
    'sep',
    // Another model waits for its name, in the menu.
    {
      label: 'Another model…',
      cls: 'btn-model-custom',
      checked: claude && isTypedModel(model, models),
      keepOpen: true,
      onSelect: onAnother,
    },
  ];
  if (providers.length) {
    items.push('sep');
    for (const p of providers) {
      items.push({
        label: p.label,
        detail: p.model,
        cls: 'btn-model-provider',
        checked: provider === p.id,
        onSelect: () => onPick({ provider: p.id }),
      });
    }
  }
  return items;
}

/** The model of a session: Claude Code's default, an alias, a version (SPEC 0.168), a typed
 *  name, or (SPEC 0.144) one of `providers`, the ones the session's worker allows; `provider` is
 *  the one it runs on. */
export function ModelField({
  value,
  onChange,
  providers = [],
  models,
  provider,
  onProvider,
}: {
  value?: string;
  onChange: (model: string | undefined) => void;
  providers?: ModelProvider[];
  /** The user's own model names, listed between the families and "Another model…". */
  models: string[];
  provider?: string;
  onProvider?: (id: string) => void;
}) {
  const typed = !provider && isTypedModel(value, models);
  const [custom, setCustom] = useState(typed);
  const [name, setName] = useState(typed ? value : '');
  useEffect(() => {
    const t = !provider && isTypedModel(value, models);
    setCustom(t);
    setName(t ? value : '');
  }, [value, provider]);
  return (
    <>
      <label class="field">
        <span class="field-label">Model</span>
        <select
          class="input"
          name="model"
          value={provider ? `${PROVIDER}${provider}` : custom ? 'custom' : (value ?? '')}
          onChange={(e) => {
            const v = (e.target as HTMLSelectElement).value;
            if (v.startsWith(PROVIDER)) return onProvider?.(v.slice(PROVIDER.length));
            // Another model waits for its name.
            setCustom(v === 'custom');
            if (v !== 'custom') onChange(v || undefined);
          }}
        >
          <option value="">Claude Code's default</option>
          <option value="opus">Opus</option>
          <option value="sonnet">Sonnet</option>
          <option value="haiku">Haiku</option>
          <option value="fable">Fable</option>
          <optgroup label="Versions">
            {MODEL_VERSIONS.map((m) => (
              <option key={m} value={m}>
                {modelName(m)}
              </option>
            ))}
          </optgroup>
          {models.map((m) => (
            <option key={m} value={m}>
              {m}
            </option>
          ))}
          <option value="custom">Another model…</option>
          {providers.length > 0 && (
            <optgroup label="Providers">
              {providers.map((p) => (
                <option key={p.id} value={`${PROVIDER}${p.id}`}>
                  {p.label}
                </option>
              ))}
            </optgroup>
          )}
        </select>
      </label>
      {custom && (
        <label class="field">
          <span class="field-label">Model name</span>
          <input
            class="input mono"
            name="model_name"
            placeholder="claude-sonnet-4-5"
            value={name}
            onInput={(e) => setName((e.target as HTMLInputElement).value)}
            onChange={(e) => {
              const m = (e.target as HTMLInputElement).value.trim();
              if (m && m !== value) onChange(m);
            }}
          />
        </label>
      )}
    </>
  );
}

/** The name of another model, typed in the next step of a model menu ("Another model…"):
 *  `onChange`, where the menu takes the name as it is typed (a new session's chip), hears each
 *  change, trimmed (an empty name is the runtime's default); `onKeyDown` the keys, Enter to
 *  finish. */
export function ModelName({
  value,
  onChange,
  onKeyDown,
}: {
  value: string;
  onChange?: (model: string | undefined) => void;
  onKeyDown?: (e: KeyboardEvent) => void;
}) {
  // Its own text: a name that becomes an alias as it is typed ("opus") stays in the field.
  const [name, setName] = useState(value);
  return (
    <label class="menu-field">
      <span class="field-label">Model name</span>
      <input
        class="input mono"
        name="model_name"
        placeholder="claude-sonnet-4-5"
        data-focus
        value={name}
        onInput={(e) => {
          const v = (e.currentTarget as HTMLInputElement).value;
          setName(v);
          onChange?.(v.trim() || undefined);
        }}
        onKeyDown={onKeyDown}
      />
    </label>
  );
}
