// Secrets and ssh keys for a session's agent (SPEC 0.147, docs/ITERATION-6.md T59): the
// composer's key mode and the form of the agent's `hqc_secret` card, and a workspace's
// remembered keys. A value lives only in the form's state while it is open: never in the
// draft, the feed or any storage; the agent is told only `note`, the path or the fingerprint.
// Also the card of a secret the agent made for the user (`hqc_share_secret`), whose value is
// fetched only at its Show or Copy.

import { render, type ComponentChildren, type RefObject } from 'preact';
import { useEffect, useLayoutEffect, useRef, useState } from 'preact/hooks';
import { ApiError, type SecretFields, type SecretGiven, type VaultEntry, type WorkspaceKey } from '../api';
import type { SecretAsked, SharedSecretNote } from '../proto';
import { copyText } from '../clipboard';
import { useAction } from './hooks';
import { IconKey } from './icons';
import { Loading } from './Loading';
import { appSshKey, appSshKeys, type AppSshKey } from './macapp';

/** The fields of the secret the agent asked for with `hqc_secret`, whose name and kind are
 *  fixed. `onGive` resolves once the worker has it; its error stays on the form, which keeps
 *  what was typed until it is closed. */
export function SecretForm({
  asked,
  onGive,
  onCancel,
  giveLabel,
  cancelLabel,
}: {
  asked: SecretAsked;
  onGive: (f: SecretFields) => Promise<void>;
  onCancel: () => void;
  giveLabel: string;
  cancelLabel: string;
}) {
  const { kind, name } = asked;
  const [value, setValue] = useState('');
  // The worker reads Vaultwarden: the card offers it. It starts there only when the agent
  // proposed an entry; "Type it" is today's form.
  const offersVault = !!asked.vault || !!asked.reads_vault;
  const [fromVault, setFromVault] = useState(!!asked.vault);
  const [entry, setEntry] = useState(asked.vault ?? '');
  const [vaultField, setVaultField] = useState(asked.vault_field ?? '');
  const [passphrase, setPassphrase] = useState('');
  const [remember, setRemember] = useState(false);
  const { busy, error, run } = useAction();
  const valueField = useRef<HTMLInputElement & HTMLTextAreaElement>(null);
  useEffect(() => {
    // A card that opens on a Vaultwarden entry takes no focus: an Enter typed in the composer
    // at that moment would give the secret unseen.
    if (asked.vault) return;
    valueField.current?.focus();
  }, []);
  const key = kind === 'ssh_key';
  const canGive = !busy && (fromVault ? entry.trim() !== '' : value.trim() !== '');
  const give = () => {
    if (!canGive) return;
    const f: SecretFields = fromVault ? { kind, name, vault: entry.trim() } : { kind, name, value };
    if (fromVault && vaultField.trim()) f.vault_field = vaultField.trim();
    if (key) {
      if (passphrase) f.passphrase = passphrase;
      if (remember) f.remember = true;
    }
    run(() => onGive(f));
  };
  return (
    <form
      class="secret-form"
      aria-label={`Give ${name}`}
      autocomplete="off"
      onSubmit={(e) => {
        e.preventDefault();
        give();
      }}
    >
      {offersVault && (
        <div class="seg-group secret-source" role="radiogroup" aria-label="Source">
          {(
            [
              [true, 'Vaultwarden'],
              [false, 'Type it'],
            ] as const
          ).map(([v, label]) => (
            <button
              key={label}
              type="button"
              role="radio"
              aria-checked={fromVault === v}
              class={`seg ${fromVault === v ? 'is-on' : ''}`}
              disabled={busy}
              onClick={() => setFromVault(v)}
            >
              {label}
            </button>
          ))}
        </div>
      )}
      {fromVault ? (
        <>
          <input
            class="input mono secret-entry"
            aria-label="Vaultwarden entry"
            placeholder="Vaultwarden entry"
            value={entry}
            disabled={busy}
            autocomplete="off"
            autocapitalize="off"
            spellcheck={false}
            onInput={(e) => setEntry((e.currentTarget as HTMLInputElement).value)}
          />
          {/* A field's name, not a secret: shown as typed, and named in the worker's log and the
              feed line. Labelled, so it is not taken for a place to type the password. Only on a
              card of a worker that reads fields: an older one would ignore it and give the
              password. */}
          {asked.reads_vault && (
            <label class="secret-field-row">
              <span class="secret-field-label">Field</span>
              <input
                class="input mono secret-field"
                aria-label="Vaultwarden field"
                placeholder={key ? 'empty: private key' : 'empty: password'}
                value={vaultField}
                disabled={busy}
                autocomplete="off"
                autocapitalize="off"
                spellcheck={false}
                onInput={(e) => setVaultField((e.currentTarget as HTMLInputElement).value)}
              />
            </label>
          )}
        </>
      ) : key ? (
        <textarea
          ref={valueField}
          class="input mono secret-key"
          aria-label="Private key"
          placeholder="-----BEGIN OPENSSH PRIVATE KEY-----"
          rows={4}
          value={value}
          disabled={busy}
          autocomplete="off"
          autocapitalize="off"
          spellcheck={false}
          onInput={(e) => setValue((e.currentTarget as HTMLTextAreaElement).value)}
        />
      ) : (
        <input
          ref={valueField}
          type="password"
          class="input secret-value"
          aria-label="Password"
          // Asks a password manager not to take it for the hub's sign-in (offer to save the value
          // as the hub's password, or fill that password in); a hint a manager may ignore.
          name="secret"
          autocomplete="off"
          placeholder="Password"
          value={value}
          disabled={busy}
          onInput={(e) => setValue((e.currentTarget as HTMLInputElement).value)}
        />
      )}
      {key && (
        <>
          <input
            type="password"
            class="input secret-passphrase"
            aria-label="Passphrase"
            autocomplete="off"
            placeholder="Passphrase, if the key has one"
            value={passphrase}
            disabled={busy}
            onInput={(e) => setPassphrase((e.currentTarget as HTMLInputElement).value)}
          />
          <label class="secret-remember">
            <input
              type="checkbox"
              checked={remember}
              disabled={busy}
              onChange={(e) => setRemember((e.currentTarget as HTMLInputElement).checked)}
            />
            Remember for this workspace
          </label>
        </>
      )}
      <div class="secret-hint muted small">
        {fromVault
          ? 'The worker reads this entry with rbw: the value does not pass through hqc.'
          : key
          ? 'The key goes into the agent’s ssh-agent; the agent never sees it.'
          : 'The agent gets a file with it, not the value: it stays out of the chat and the transcript.'}
      </div>
      {error && <div class="error-text">{error}</div>}
      <div class="secret-actions">
        <button type="submit" class="btn btn-primary btn-give" disabled={!canGive}>
          {giveLabel}
        </button>
        <button type="button" class="btn btn-ghost" disabled={busy} onClick={onCancel}>
          {cancelLabel}
        </button>
      </div>
    </form>
  );
}

export type KeyTab = 'password' | 'vault' | 'ssh';

export interface KeyFile {
  name: string;
  text: string;
  encrypted: boolean;
}

export interface KeyMode {
  open: boolean;
  tab: KeyTab;
  setTab: (t: KeyTab) => void;
  /** Opens the mode, with no error left from the last time. */
  enter: () => void;
  close: () => void;
  /** Taken when something is asked for: true while the mode was not left since, so what arrives
   *  after belongs to a mode gone and is dropped. */
  still: () => () => boolean;
  /** The element the composer gives the popups of the controls: they stand at the composer's
   *  level, out of the draft's scroll box. */
  host: HTMLElement | null;
  setHost: (el: HTMLElement | null) => void;
  password: string;
  setPassword: (v: string) => void;
  /** The worker's Vaultwarden entries: undefined while loading, the error's text when they did
   *  not load. */
  entries: VaultEntry[] | string | undefined;
  entry: VaultEntry | null;
  setEntry: (e: VaultEntry | null) => void;
  keyFile: KeyFile | null;
  setKeyFile: (k: KeyFile | null) => void;
  passphrase: string;
  setPassphrase: (v: string) => void;
  remember: boolean;
  setRemember: (v: boolean) => void;
  busy: boolean;
  error: string | null;
  setError: (e: string | null) => void;
  /** The secret is complete: Send is on. */
  ready: boolean;
  give: () => Promise<string | null>;
}

/** Whether a private key's text needs a passphrase: a PEM that says so, or an OpenSSH key
 *  (`openssh-key-v1`, then the cipher's name as a length-prefixed string) whose cipher is not
 *  "none". */
export function keyIsEncrypted(text: string): boolean {
  if (/^-----BEGIN [A-Z ]*ENCRYPTED[A-Z ]*-----/m.test(text) || /^Proc-Type:.*ENCRYPTED/m.test(text)) return true;
  const m = /-----BEGIN OPENSSH PRIVATE KEY-----([^-]*)-----END OPENSSH PRIVATE KEY-----/.exec(text);
  if (!m) return false;
  let bin: string;
  try {
    bin = atob(m[1].replace(/\s+/g, ''));
  } catch {
    return false;
  }
  const magic = 'openssh-key-v1\0';
  if (!bin.startsWith(magic)) return false;
  const at = magic.length;
  const len = ((bin.charCodeAt(at) << 24) | (bin.charCodeAt(at + 1) << 16) | (bin.charCodeAt(at + 2) << 8) | bin.charCodeAt(at + 3)) >>> 0;
  return bin.slice(at + 4, at + 4 + len) !== 'none';
}

/** A secret's name from what it is called where it comes from (an entry, a key file): the
 *  worker's characters only, then `-` and four random ones, 64 at most: two entries or files
 *  with one name are two secrets, not one overwritten. A random name when nothing is left. */
function secretName(from: string): string {
  const base = from
    .replace(/[^A-Za-z0-9_.-]+/g, '-')
    .replace(/-{2,}/g, '-')
    .replace(/^[.-]+/, '')
    .slice(0, 59)
    .replace(/-+$/, '');
  return base ? `${base}-${randomChars(4)}` : randomChars(6);
}

/** `n` characters of [a-z0-9]. */
function randomChars(n: number): string {
  const bytes = crypto.getRandomValues(new Uint8Array(n));
  return Array.from(bytes, (b) => 'abcdefghijklmnopqrstuvwxyz0123456789'[b % 36]).join('');
}

/** The composer's key mode: a password, a Vaultwarden entry or an ssh key given beside the
 *  message, whose `note` goes into it. The tabs, the controls and the state they edit are
 *  kept apart so that the composer's Send can give: `give` returns the note, or null with the
 *  error in `error`. Whatever was typed or chosen lives here only, and goes when the mode is
 *  left. */
export function useKeyMode({
  give: giveSecret,
  vaultEntries,
}: {
  give?: (f: SecretFields) => Promise<SecretGiven>;
  /** Present where the session's worker lists its Vaultwarden. */
  vaultEntries?: () => Promise<VaultEntry[]>;
}): KeyMode {
  const [open, setOpen] = useState(false);
  const [tab, setTab] = useState<KeyTab>('password');
  const [password, setPassword] = useState('');
  const [entries, setEntries] = useState<VaultEntry[] | string | undefined>(undefined);
  const [entry, setEntry] = useState<VaultEntry | null>(null);
  const [keyFile, setKeyFile] = useState<KeyFile | null>(null);
  const [passphrase, setPassphrase] = useState('');
  const [remember, setRemember] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [host, setHost] = useState<HTMLElement | null>(null);
  // Set at once, not through state: two Enters before a re-render give once.
  const running = useRef(false);
  // Counts the times the mode was left: a list or a key that arrives after one belongs to a mode
  // gone.
  const left = useRef(0);
  const still = () => {
    const asked = left.current;
    return () => asked === left.current;
  };
  useEffect(() => {
    if (!open || tab !== 'vault' || !vaultEntries || entries !== undefined) return;
    const now = still();
    const keep = (v: VaultEntry[] | string) => now() && setEntries(v);
    vaultEntries().then(keep, (e: Error) => keep(e.message));
  }, [open, tab]);
  const close = () => {
    left.current++;
    setOpen(false);
    setTab('password');
    setPassword('');
    setEntries(undefined);
    setEntry(null);
    setKeyFile(null);
    setPassphrase('');
    setRemember(false);
    setError(null);
  };
  const ready =
    tab === 'password' ? password !== '' : tab === 'vault' ? entry !== null : keyFile !== null && (!keyFile.encrypted || passphrase !== '');
  const fields = (): SecretFields =>
    tab === 'password'
      ? // A password's name is of no use to the user: a random one.
        { kind: 'secret', name: randomChars(6), value: password }
      : tab === 'vault'
      ? { kind: entry!.kind === 'ssh_key' ? 'ssh_key' : 'secret', name: secretName(entry!.name), vault: entry!.id }
      : {
          kind: 'ssh_key',
          name: secretName(keyFile!.name),
          value: keyFile!.text,
          ...(keyFile!.encrypted ? { passphrase } : {}),
          ...(remember ? { remember: true } : {}),
        };
  return {
    open,
    tab,
    setTab: (t) => {
      setTab(t);
      setError(null);
    },
    enter: () => {
      setError(null);
      setOpen(true);
    },
    close,
    still,
    host,
    setHost,
    password,
    setPassword,
    entries,
    entry,
    setEntry,
    keyFile,
    setKeyFile,
    passphrase,
    setPassphrase,
    remember,
    setRemember,
    busy,
    error,
    setError,
    ready,
    give: async () => {
      if (!giveSecret || !ready || running.current) return null;
      running.current = true;
      setBusy(true);
      setError(null);
      try {
        const given = await giveSecret(fields());
        close();
        return given.note;
      } catch (e) {
        setError((e as Error).message);
        return null;
      } finally {
        running.current = false;
        setBusy(false);
      }
    },
  };
}

const KEY_TABS: [KeyTab, string][] = [
  ['password', 'Password'],
  ['vault', 'Vaultwarden'],
  ['ssh', 'SSH key'],
];

/** The tabs of the key mode; Vaultwarden only where the worker lists it. */
export function KeyTabs({ mode, vault }: { mode: KeyMode; vault: boolean }) {
  return (
    <div class="seg-group secret-tabs" role="radiogroup" aria-label="Secret">
      {KEY_TABS.filter(([t]) => t !== 'vault' || vault).map(([t, label]) => (
        <button
          key={t}
          type="button"
          role="radio"
          aria-checked={mode.tab === t}
          class={`seg ${mode.tab === t ? 'is-on' : ''}`}
          // Not `disabled`: a focused button that is would drop the focus to the page.
          aria-disabled={mode.busy}
          onClick={() => !mode.busy && mode.setTab(t)}
          // Enter is handled here and not left to the button's click: a request card in the feed
          // takes an Enter nobody prevented for Allow.
          onKeyDown={(e) => {
            if (e.key !== 'Enter' || e.isComposing) return;
            e.preventDefault();
            if (!mode.busy) mode.setTab(t);
          }}
        >
          {label}
        </button>
      ))}
    </div>
  );
}

/** What Enter in a control of the key mode does: gives and sends. `afterTurn`: Ctrl+Enter or
 *  ⌘Enter, as in the composer's field. */
type OnEnter = (afterTurn: boolean) => void;

/** Enter without Shift in a control of the key mode gives; Shift+Enter is not a newline here
 *  either. */
function enterKey(onEnter: OnEnter) {
  return (e: KeyboardEvent) => {
    if (e.key !== 'Enter' || e.isComposing) return;
    e.preventDefault();
    if (!e.shiftKey) onEnter(e.ctrlKey || e.metaKey);
  };
}

/** Calls `away` on a press outside the elements of `inside`, while `on`. The composer keeps the
 *  focus off its buttons, so a blur is no sign of a press elsewhere. */
function useAway(on: boolean, inside: RefObject<Element | null>[], away: () => void) {
  useEffect(() => {
    if (!on) return;
    const doc = inside.find((r) => r.current)?.current?.ownerDocument ?? document;
    const down = (e: PointerEvent) => {
      if (!inside.some((r) => r.current?.contains(e.target as Node))) away();
    };
    doc.addEventListener('pointerdown', down);
    return () => doc.removeEventListener('pointerdown', down);
  }, [on]);
}

/** Puts `children` into the composer's popup host, with the left edge of `anchor` as the
 *  popup's (`--secret-at`, measured from the composer): the draft around the controls scrolls
 *  and clips what stands inside it. */
function Popup({ host, anchor, children }: { host: HTMLElement | null; anchor: RefObject<HTMLElement | null>; children: ComponentChildren }) {
  useLayoutEffect(() => {
    const form = host?.parentElement;
    const at = anchor.current;
    if (!host || !form || !at) return;
    host.style.setProperty('--secret-at', `${at.getBoundingClientRect().left - form.getBoundingClientRect().left - form.clientLeft}px`);
  });
  useLayoutEffect(() => {
    if (host) render(children, host);
  });
  useLayoutEffect(
    () => () => {
      if (host) render(null, host);
    },
    [host],
  );
  return null;
}

/** What the tab asks for, to stand right after the draft's text. `onEnter` gives and sends. */
export function KeyControl({ mode, onEnter }: { mode: KeyMode; onEnter: OnEnter }) {
  const control = useRef<HTMLSpanElement>(null);
  const wasBusy = useRef(false);
  useEffect(() => {
    // A give that failed leaves the mode open and its controls enabled again: the focus, which
    // the disabled ones dropped, goes back to the one the owner fixes (the passphrase, if any).
    if (wasBusy.current && !mode.busy) {
      const at = control.current;
      (at?.querySelector<HTMLElement>('.secret-passphrase') ?? at?.querySelector<HTMLElement>('input.secret-value, input.secret-entry, .secret-chip'))?.focus();
    }
    wasBusy.current = mode.busy;
  }, [mode.busy]);
  return (
    <span class="secret-control" ref={control}>
      {mode.tab === 'password' ? (
        <PasswordField mode={mode} onEnter={onEnter} />
      ) : mode.tab === 'vault' ? (
        <VaultPick mode={mode} onEnter={onEnter} />
      ) : (
        <SshPick mode={mode} onEnter={onEnter} />
      )}
    </span>
  );
}

function PasswordField({ mode, onEnter }: { mode: KeyMode; onEnter: OnEnter }) {
  const field = useRef<HTMLInputElement>(null);
  useEffect(() => field.current?.focus(), []);
  return (
    <input
      ref={field}
      type="password"
      class="input secret-value"
      aria-label="Password"
      // Asks a password manager not to take it for the hub's sign-in (offer to save the value
      // as the hub's password, or fill that password in); a hint a manager may ignore.
      name="secret"
      autocomplete="off"
      placeholder="Password"
      value={mode.password}
      readOnly={mode.busy}
      onInput={(e) => mode.setPassword((e.currentTarget as HTMLInputElement).value)}
      onKeyDown={enterKey(onEnter)}
    />
  );
}

/** The Vaultwarden entries, searched in a list that opens above the field; the one picked
 *  stands as a chip. */
function VaultPick({ mode, onEnter }: { mode: KeyMode; onEnter: OnEnter }) {
  const [query, setQuery] = useState('');
  const [listed, setListed] = useState(true);
  const [at, setAt] = useState(0);
  const input = useRef<HTMLInputElement>(null);
  const chip = useRef<HTMLButtonElement>(null);
  const list = useRef<HTMLUListElement>(null);
  const combo = useRef<HTMLSpanElement>(null);
  useAway(listed, [list, input], () => setListed(false));
  const q = query.trim().toLowerCase();
  const shown = (Array.isArray(mode.entries) ? mode.entries : []).filter((e) => [e.name, e.folder, e.user].some((f) => f?.toLowerCase().includes(q)));
  const active = Math.min(at, shown.length - 1);
  useEffect(() => (mode.entry ? chip : input).current?.focus(), [mode.entry]);
  useLayoutEffect(() => {
    list.current?.children[active]?.scrollIntoView?.({ block: 'nearest' });
  }, [active, listed]);
  const pick = (e: VaultEntry) => {
    mode.setEntry(e);
    setQuery('');
    setAt(0);
  };
  if (mode.entry) {
    const e = mode.entry;
    return (
      <button
        ref={chip}
        type="button"
        class="secret-chip"
        aria-label={`Vaultwarden entry ${e.name}, change`}
        aria-disabled={mode.busy}
        onClick={() => {
          if (mode.busy) return;
          mode.setEntry(null);
          setListed(true);
        }}
        onKeyDown={enterKey(onEnter)}
      >
        <span class="secret-chip-name">{e.name}</span>
        <span aria-hidden="true">▾</span>
      </button>
    );
  }
  return (
    <span class="secret-combo" ref={combo}>
      <Popup host={mode.host} anchor={combo}>
          {listed && (
          <ul class="cmd-popup secret-menu" id="secret-vault-list" role="listbox" aria-label="Vaultwarden entries" ref={list}>
            {mode.entries === undefined ? (
              <li class="secret-menu-note">
                <Loading />
              </li>
            ) : typeof mode.entries === 'string' ? (
              <li class="secret-menu-note error-text">Not available: {mode.entries}</li>
            ) : shown.length === 0 ? (
              <li class="secret-menu-note muted">No entries</li>
            ) : (
              shown.map((e, i) => (
                <li
                  key={e.id}
                  id={`secret-vault-${i}`}
                  role="option"
                  aria-selected={i === active}
                  class={`cmd-item ${i === active ? 'is-active' : ''}`}
                  // Keep the focus in the field.
                  onMouseDown={(ev) => ev.preventDefault()}
                  onClick={() => pick(e)}
                >
                  {e.folder ? `${e.folder}/` : ''}
                  {e.name}
                  {e.user && <span class="cmd-args">{e.user}</span>}
                </li>
              ))
            )}
          </ul>
        )}
      </Popup>
      <input
        ref={input}
        type="text"
        role="combobox"
        class="input secret-entry"
        aria-label="Vaultwarden entry"
        aria-expanded={listed}
        aria-controls={listed ? 'secret-vault-list' : undefined}
        aria-activedescendant={listed && shown.length > 0 ? `secret-vault-${active}` : undefined}
        placeholder="Search Vaultwarden"
        value={query}
        readOnly={mode.busy}
        autocomplete="off"
        autocapitalize="off"
        spellcheck={false}
        onFocus={() => setListed(true)}
        onBlur={() => setListed(false)}
        onInput={(e) => {
          setQuery((e.currentTarget as HTMLInputElement).value);
          setAt(0);
          setListed(true);
        }}
        onKeyDown={(e) => {
          if (e.isComposing) return;
          if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
            e.preventDefault();
            setListed(true);
            if (shown.length > 0) setAt((active + (e.key === 'ArrowDown' ? 1 : shown.length - 1)) % shown.length);
          } else if (e.key === 'Enter') {
            e.preventDefault();
            if (!e.shiftKey && listed && shown[active]) pick(shown[active]);
          }
        }}
      />
    </span>
  );
}

/** An ssh key from a file, or from the Mac's `~/.ssh` in HQC.app; the key's passphrase when it
 *  has one, and whether the workspace keeps it. */
function SshPick({ mode, onEnter }: { mode: KeyMode; onEnter: OnEnter }) {
  const [menu, setMenu] = useState(false);
  // The Mac's keys: undefined before the menu is first opened; null outside the app.
  const [onMac, setOnMac] = useState<AppSshKey[] | null | undefined>(undefined);
  const picker = useRef<HTMLInputElement>(null);
  const button = useRef<HTMLButtonElement>(null);
  const list = useRef<HTMLUListElement>(null);
  const combo = useRef<HTMLSpanElement>(null);
  useAway(menu, [list, button], () => setMenu(false));
  const passphrase = useRef<HTMLInputElement>(null);
  const file = mode.keyFile;
  useEffect(() => {
    if (file?.encrypted) passphrase.current?.focus();
    else button.current?.focus();
  }, [file]);
  /** `text` null: the user did not give the key in the app's alert, which says nothing here. */
  const choose = (name: string, text: Promise<string | null>) => {
    setMenu(false);
    // A key read after the mode was left would stay in it: the value lives only while it is open.
    const now = mode.still();
    text.then(
      (t) => t !== null && now() && mode.setKeyFile({ name, text: t, encrypted: keyIsEncrypted(t) }),
      (e: Error) => now() && mode.setError(e.message),
    );
  };
  const toggle = () => {
    if (mode.busy) return;
    if (!menu) {
      const keys = appSshKeys();
      setOnMac(keys ? [] : null);
      keys?.then(setOnMac, (e: Error) => mode.setError(e.message));
    }
    setMenu(!menu);
  };
  return (
    <>
      <span class="secret-combo" ref={combo}>
        <Popup host={mode.host} anchor={combo}>
          {menu && (
            <ul class="cmd-popup secret-menu" role="menu" aria-label="SSH key" ref={list}>
              <li
                role="menuitem"
                class="cmd-item"
                onMouseDown={(e) => e.preventDefault()}
                onClick={() => {
                  // The dialog's Cancel says nothing: the menu goes with the click.
                  picker.current?.click();
                  setMenu(false);
                }}
              >
                Choose a file…
              </li>
              {onMac && onMac.length > 0 && (
                <>
                  <li class="secret-menu-note muted" role="presentation">
                    SSH keys on this Mac
                  </li>
                  {onMac.map((k) => (
                    <li
                      key={k.name}
                      role="menuitem"
                      class="cmd-item"
                      onMouseDown={(e) => e.preventDefault()}
                      onClick={() => choose(k.name, appSshKey(k.name)!)}
                    >
                      {k.name}
                      {k.comment && <span class="cmd-args">{k.comment}</span>}
                    </li>
                  ))}
                </>
              )}
            </ul>
          )}
        </Popup>
        <button
          ref={button}
          type="button"
          class="secret-chip"
          aria-haspopup="menu"
          aria-expanded={menu}
          aria-disabled={mode.busy}
          onClick={toggle}
          onBlur={() => setMenu(false)}
          onKeyDown={(e) => {
            if (file) enterKey(onEnter)(e);
            // With no key chosen Enter opens the list, as the click does: it is not left to
            // fall through to a request card of the feed.
            else if (e.key === 'Enter' && !e.isComposing) {
              e.preventDefault();
              toggle();
            }
          }}
        >
          <span class="secret-chip-name">{file ? file.name : 'Choose a key'}</span>
          <span aria-hidden="true">▾</span>
        </button>
        <input
          ref={picker}
          type="file"
          hidden
          onChange={(e) => {
            const el = e.currentTarget as HTMLInputElement;
            const f = el.files?.[0];
            if (f) choose(f.name, f.text());
            el.value = '';
          }}
        />
      </span>
      {file?.encrypted && (
        <input
          ref={passphrase}
          type="password"
          class="input secret-passphrase"
          aria-label="Passphrase"
          autocomplete="off"
          placeholder="Passphrase"
          value={mode.passphrase}
          readOnly={mode.busy}
          onInput={(e) => mode.setPassphrase((e.currentTarget as HTMLInputElement).value)}
          onKeyDown={enterKey(onEnter)}
        />
      )}
      {file && (
        <label class="secret-remember">
          <input
            type="checkbox"
            checked={mode.remember}
            disabled={mode.busy}
            onChange={(e) => mode.setRemember((e.currentTarget as HTMLInputElement).checked)}
          />
          Remember for this workspace
        </label>
      )}
    </>
  );
}

/** The ssh keys a workspace's worker keeps for it (SPEC 0.147), with Delete. */
export function WorkspaceKeys({
  load,
  remove,
}: {
  load: () => Promise<WorkspaceKey[]>;
  remove: (name: string) => Promise<void>;
}) {
  const [keys, setKeys] = useState<WorkspaceKey[] | null | undefined>(undefined);
  const [failed, setFailed] = useState<string | null>(null);
  const [confirm, setConfirm] = useState<string | null>(null);
  const { busy, error, run } = useAction();
  const reload = () =>
    load().then(
      (k) => {
        setKeys(k);
        setFailed(null);
      },
      (e: Error) => {
        setKeys(null);
        setFailed(e.message);
      },
    );
  useEffect(() => {
    void reload();
  }, []);
  return (
    <section class="ws-keys" aria-label="SSH keys">
      <h3>SSH keys</h3>
      <p class="muted small">
        Keys remembered for this workspace: every session here gets them in its ssh-agent. Added from a chat with
        “Remember for this workspace” or made by the agent with hqc_ssh_keygen.
      </p>
      {keys === undefined && <Loading />}
      {keys === null && <div class="muted ws-keys-off">Not available: {failed}</div>}
      {keys && keys.length === 0 && <div class="muted ws-keys-none">No keys</div>}
      {keys && keys.length > 0 && (
        <ul class="ws-keys-list">
          {keys.map((k) => (
            <li key={k.name} class="ws-key">
              <span class="ws-key-name mono">{k.name}</span>
              <span class="ws-key-fp mono muted">{k.fingerprint}</span>
              {confirm === k.name ? (
                <span class="ws-key-confirm">
                  <button
                    type="button"
                    class="btn btn-danger btn-small"
                    disabled={busy}
                    onClick={() =>
                      run(async () => {
                        await remove(k.name);
                        setConfirm(null);
                        await reload();
                      })
                    }
                  >
                    Delete {k.name}
                  </button>
                  <button type="button" class="btn btn-ghost btn-small" disabled={busy} onClick={() => setConfirm(null)}>
                    Keep
                  </button>
                </span>
              ) : (
                <button
                  type="button"
                  class="btn btn-ghost btn-small"
                  aria-label={`Delete ${k.name}`}
                  onClick={() => setConfirm(k.name)}
                >
                  Delete
                </button>
              )}
            </li>
          ))}
        </ul>
      )}
      {error && <div class="error-text">{error}</div>}
    </section>
  );
}

/** The card of a secret the agent made with `hqc_share_secret` (SPEC 0.346): its name, what it
 *  is for, the value behind a mask, Copy and Show. `read` fetches the value at each click; it is
 *  in state only while it is shown. Where the browser has `ClipboardItem`, the clipboard is
 *  written with the promise of the value, which keeps the click's permission across the request
 *  (Safari). */
export function SharedSecretCard({ secret, read }: { secret: SharedSecretNote; read?: (secretId: string) => Promise<string> }) {
  const [state, setState] = useState<'idle' | 'copied' | string>('idle');
  const [shown, setShown] = useState<string | null>(null);
  // One request of Show at a time: the answer to a second press would open the value again after
  // Hide.
  const { run } = useAction();
  useEffect(() => {
    if (state !== 'copied') return;
    const t = setTimeout(() => setState('idle'), 1500);
    return () => clearTimeout(t);
  }, [state]);
  // The hub keeps the value in memory for the session the agent shared it in: a restart drops
  // it, and a copy of the session (fork) carries the card but not the value.
  const failed = (err: Error) =>
    setState(err instanceof ApiError && err.status === 404 ? 'Not on the hub for this chat: the hub restarted, or this chat is a copy' : err.message);
  const onShow = () => {
    if (!read) return;
    if (shown !== null) {
      setShown(null);
      return;
    }
    run(() =>
      read(secret.secret_id).then((v) => {
        setShown(v);
        setState('idle');
      }, failed),
    );
  };
  const onCopy = (e: MouseEvent) => {
    if (!read) return;
    const doc = (e.currentTarget as HTMLElement).ownerDocument;
    const win = doc.defaultView;
    const value = read(secret.secret_id);
    const copied = () => setState('copied');
    const oldWay = () => value.then((v) => copyText(v, doc)).then(copied, failed);
    const clipboard = win?.isSecureContext !== false ? win?.navigator.clipboard : undefined;
    const Item = (win as (Window & { ClipboardItem?: typeof ClipboardItem }) | null)?.ClipboardItem;
    if (!Item || !clipboard?.write) {
      oldWay();
      return;
    }
    // A write the browser refused copies the text the old way once the value is there; a failed
    // request ends in its error there too.
    clipboard.write([new Item({ 'text/plain': value.then((v) => new Blob([v], { type: 'text/plain' })) })]).then(copied, oldWay);
  };
  return (
    <section class="perm perm-card is-open secret-card secret-shared" aria-label="Shared secret">
      <div class="perm-head">
        <span class="perm-icon">
          <IconKey size={15} />
        </span>
        <div class="perm-titles">
          <div class="perm-title">
            The agent shares a secret: <span class="mono">{secret.name}</span>
          </div>
          <div class="perm-sub secret-purpose">{secret.purpose}</div>
        </div>
      </div>
      {read && (
        <>
          <div class="perm-args secret-shared-value">
            {/* The mask has one length for every value, so it does not tell the value's. */}
            <pre>{shown ?? '••••••••'}</pre>
          </div>
          <div class="perm-actions">
            <button type="button" class="btn btn-small" onClick={onCopy}>
              {state === 'copied' ? 'Copied' : 'Copy'}
            </button>
            <button type="button" class="btn btn-small" onClick={onShow}>
              {shown === null ? 'Show' : 'Hide'}
            </button>
            {state !== 'idle' && state !== 'copied' && <span class="error-text">{state}</span>}
          </div>
        </>
      )}
    </section>
  );
}
