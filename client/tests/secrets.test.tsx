// @vitest-environment happy-dom
// SPEC 0.147 (docs/ITERATION-6.md T59): a secret or an ssh key for the session's agent — the
// composer's key mode (only where the worker takes secrets), the agent's `hqc_secret` card,
// the service line, the workspace's remembered keys on the rules screen. The value goes only
// into the request: never into the draft, the storage or the feed.

import { afterEach, describe, expect, it, vi } from 'vitest';
import { render } from 'preact';
import { act } from 'preact/test-utils';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { ApiError, type Api, type SecretFields, type VaultEntry } from '../src/api';
import { AppState } from '../src/app';
import { parseEvent, type EventOf, type HqcEvent, type OpenRequest, type SessionInfo } from '../src/proto';
import { Timeline } from '../src/timeline';
import { ChatItems, type ChatActions } from '../src/ui/cards';
import { Chat } from '../src/ui/Chat';
import { RequestsScreen } from '../src/ui/requests';
import { RulesScreen } from '../src/ui/Rules';
import { keyIsEncrypted } from '../src/ui/secrets';
import { selectedText } from '../src/ui/selection';
import type { HubSocket } from '../src/ws';

const WIRE = join(import.meta.dirname, '../../crates/hqc-proto/examples/wire');
const raw = (name: string): any => JSON.parse(readFileSync(join(WIRE, `${name}.json`), 'utf8'));
const ev = (name: string, seq: number, patch: (e: any) => void = () => {}): HqcEvent => {
  const e = raw(name);
  e.seq = seq;
  e.session_id = 's1';
  patch(e);
  return parseEvent(e);
};

const PASSWORD = 'correct horse battery staple';
const NOTE =
  'The secret WIFI_PASS is in the file "$HQC_SECRETS/WIFI_PASS" for as long as your process runs: read it in a command, as "$(cat "$HQC_SECRETS/WIFI_PASS")", and do not print it.';

let root: HTMLElement;
afterEach(() => {
  if (root) render(null, root);
  document.body.innerHTML = '';
  localStorage.clear();
  sessionStorage.clear();
});

const $ = <E extends Element = HTMLElement>(sel: string) => root.querySelector<E>(sel);
const $$ = (sel: string) => [...root.querySelectorAll<HTMLElement>(sel)];
const buttonByText = (text: string) => $$('button').find((b) => b.textContent?.trim() === text) as HTMLButtonElement | undefined;
const flush = () => act(async () => void (await new Promise((r) => setTimeout(r, 0))));
const typeInto = (el: HTMLInputElement | HTMLTextAreaElement, value: string) =>
  act(() => {
    el.value = value;
    el.dispatchEvent(new Event('input', { bubbles: true }));
  });
/** Nothing the client keeps holds `s`. */
const nowhere = (s: string) => {
  for (const st of [localStorage, sessionStorage]) {
    for (let i = 0; i < st.length; i++) expect(st.getItem(st.key(i)!) ?? '').not.toContain(s);
  }
};

/** The text of an OpenSSH private key with the cipher `cipher` named in its header. */
const openSshKey = (cipher: string) => {
  const magic = 'openssh-key-v1\0';
  const body = magic + String.fromCharCode(0, 0, 0, cipher.length) + cipher + 'rest-of-the-key';
  return `-----BEGIN OPENSSH PRIVATE KEY-----\n${btoa(body)}\n-----END OPENSSH PRIVATE KEY-----\n`;
};

describe('which keys need a passphrase', () => {
  it('reads the cipher of an OpenSSH key and the header of a PEM', () => {
    expect(keyIsEncrypted(openSshKey('none'))).toBe(false);
    expect(keyIsEncrypted(openSshKey('aes256-ctr'))).toBe(true);
    expect(keyIsEncrypted('-----BEGIN ENCRYPTED PRIVATE KEY-----\nMIIF\n-----END ENCRYPTED PRIVATE KEY-----')).toBe(true);
    expect(keyIsEncrypted('-----BEGIN RSA PRIVATE KEY-----\nProc-Type: 4,ENCRYPTED\nDEK-Info: AES-128-CBC,AB\n\nMIIE\n-----END RSA PRIVATE KEY-----')).toBe(true);
    expect(keyIsEncrypted('-----BEGIN PRIVATE KEY-----\nMIIE\n-----END PRIVATE KEY-----')).toBe(false);
    expect(keyIsEncrypted('-----BEGIN OPENSSH PRIVATE KEY-----\n!!!\n-----END OPENSSH PRIVATE KEY-----')).toBe(false);
  });
});

describe('the composer’s key mode', () => {
  const VAULT: VaultEntry[] = [
    { id: 'id-wifi', name: 'home wifi', user: 'admin', folder: 'Home', kind: 'secret' },
    { id: 'id-router', name: 'router', user: 'root', kind: 'secret' },
    { id: 'id-lab', name: 'pi-lab', folder: 'Keys', kind: 'ssh_key' },
  ];
  function setup(opts: { secrets?: boolean; vault?: boolean; fail?: boolean; events?: HqcEvent[] } = {}) {
    const api = {
      session: vi.fn(async () => info),
      events: vi.fn(async () => ({ events: [], invalid: [], maxSeq: 0, count: 0 })),
      eventsBefore: vi.fn(async () => ({ events: opts.events ?? [], invalid: [], maxSeq: opts.events?.length ?? 0, minSeq: opts.events ? 1 : undefined, count: opts.events?.length ?? 0 })),
      readCursor: vi.fn(async () => {}),
      approve: vi.fn(async () => {}),
      sessions: vi.fn(async () => []),
      projects: vi.fn(async () => []),
      workspaces: vi.fn(async () => []),
      vaultEntries: vi.fn(async (_id: string) => VAULT),
      giveSecret: vi.fn(async (_id: string, f: SecretFields, _requestId?: string) => {
        if (opts.fail) throw new ApiError(422, 'a wrong passphrase', 'secret_refused');
        return f.kind === 'secret'
          ? { note: NOTE, path: `$HQC_SECRETS/${f.name}` }
          : { note: `The ssh key ${f.name} (SHA256:abc) is loaded in your ssh-agent.`, fingerprint: 'SHA256:abc', remembered: f.remember };
      }),
    };
    const socket = { onState: () => () => {}, subscribe: () => () => {} } as unknown as HubSocket;
    const app = new AppState(api as unknown as Api, socket);
    app.conn = 'open';
    const info: SessionInfo = {
      id: 's1',
      project_id: 'p1',
      workspace_id: 'w1',
      worker_id: 'wk1',
      cwd: '.',
      title: 'camera',
      slug: 'camera',
      state: 'idle',
      queue_len: 0,
      unread: 0,
      last_seq: 0,
      last_read_seq: 0,
      archived: false,
      created_at: '2026-11-15T19:47:00Z',
      updated_at: '2026-11-15T19:47:00Z',
      system: false,
    };
    app.sessions.set('s1', info);
    if (opts.secrets !== false) app.secretWorkers = new Set(['wk1']);
    if (opts.vault) app.vaultWorkers = new Set(['wk1']);
    const send = vi.spyOn(app.chat('s1'), 'send');
    return { api, app, send };
  }
  async function mount(app: AppState) {
    root = document.createElement('div');
    document.body.appendChild(root);
    await act(async () => {
      render(<Chat app={app} sessionId="s1" />, root);
      await new Promise((r) => setTimeout(r, 50));
    });
  }
  const area = () => $<HTMLTextAreaElement>('.composer-input')!;
  const keyButton = () => $('.btn-secret')!;
  const tab = (label: string) => act(async () => $$('[role="radio"]').find((b) => b.textContent === label)!.click());
  const press = (el: Element, key: string, init: KeyboardEventInit = {}) =>
    act(() => void el.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...init })));
  const send = () => $<HTMLButtonElement>('.btn-send')!;
  /** The ssh key tab's file input takes `text` as the file `name`. */
  const chooseFile = async (name: string, text: string) => {
    const input = $<HTMLInputElement>('.secret-control input[type="file"]')!;
    Object.defineProperty(input, 'files', { value: [new File([text], name)], configurable: true });
    await act(async () => void input.dispatchEvent(new Event('change', { bubbles: true })));
    await flush();
  };
  afterEach(() => {
    delete (window as unknown as { webkit?: unknown }).webkit;
  });

  const secretAsked = () =>
    ev('event.approval.request', 1, (e) => {
      e.author = { kind: 'system' };
      e.payload = {
        request_id: 'toolu_1',
        tool: 'hqc_secret',
        description: 'The Wi-Fi password',
        options: [{ id: 'deny', label: 'Decline', canonical: 'deny' }],
        secret: { name: 'WIFI_PASS', kind: 'secret' },
      };
    }) as EventOf<'approval.request'>;
  const openSecret = (event: EventOf<'approval.request'>): OpenRequest => ({
    session_id: 's1',
    request_id: 'toolu_1',
    kind: 'approval',
    address: 'home/camera',
    title: 'camera',
    worker_id: 'wk1',
    system: false,
    event,
    waiting: [],
  });

  it("the card of a request closes when the secret was given, before the hub's event", async () => {
    const asked = secretAsked();
    const { app } = setup({ events: [asked] });
    app.setRequests([openSecret(asked)]);
    await mount(app);
    await flush();
    // Not a sign-in field for a password manager.
    expect($<HTMLInputElement>('.secret-value')!.name).toBe('secret');
    expect($('.secret-value')!.getAttribute('autocomplete')).toBe('off');
    await typeInto($<HTMLInputElement>('.secret-value')!, PASSWORD);
    await act(async () => buttonByText('Give')!.click());
    await flush();
    expect($('section[aria-label="Secret request"]')).toBeNull();
    expect($('.secret-done')!.textContent).toContain('given');
    expect(app.requests).toEqual([]);
  });

  it('a secret given on the Requests screen leaves the list at once', async () => {
    const { api, app } = setup();
    app.setRequests([openSecret(secretAsked())]);
    root = document.createElement('div');
    document.body.appendChild(root);
    await act(async () => render(<RequestsScreen app={app} />, root));
    await typeInto($<HTMLInputElement>('.foreign-request .secret-value')!, PASSWORD);
    await act(async () => buttonByText('Give')!.click());
    await flush();
    expect(api.giveSecret.mock.calls[0][0]).toBe('s1');
    expect(api.giveSecret.mock.calls[0][2]).toBe('toolu_1');
    expect($('.foreign-request')).toBeNull();
    expect(app.requests).toEqual([]);
  });

  it('is not offered where the worker does not take secrets', async () => {
    const { app } = setup({ secrets: false });
    await mount(app);
    expect($('.btn-secret')).toBeNull();
    expect($('.btn-attach')).not.toBeNull();
  });

  it('shows the draft with the password field after it in place of the field, and the microphone is off', async () => {
    const { app } = setup();
    await mount(app);
    await typeInto(area(), 'Write it into the camera');
    await act(async () => keyButton().click());
    expect(area().hidden).toBe(true);
    expect($('.composer-draft-text')!.textContent).toBe('Write it into the camera');
    const value = $<HTMLInputElement>('.composer-draft .secret-value')!;
    expect(value.type).toBe('password');
    expect(value.name).toBe('secret');
    expect(value.getAttribute('autocomplete')).toBe('off');
    expect(document.activeElement).toBe(value);
    expect($$('[role="radio"]').map((b) => b.textContent)).toEqual(['Password', 'SSH key']);
    expect($('.btn-mic')?.hasAttribute('disabled') ?? true).toBe(true);
    expect(send().disabled).toBe(true);
  });

  it('gives a password and sends the text with its note after it, the value nowhere', async () => {
    const { app, api, send: sent } = setup();
    await mount(app);
    await typeInto(area(), 'Write it into the camera');
    await act(async () => keyButton().click());
    await typeInto($<HTMLInputElement>('.secret-value')!, PASSWORD);
    expect(send().disabled).toBe(false);
    await act(async () => send().click());
    await flush();
    expect(api.giveSecret).toHaveBeenCalledTimes(1);
    const given = api.giveSecret.mock.calls[0][1];
    expect(given.kind).toBe('secret');
    expect(given.value).toBe(PASSWORD);
    expect(given.name).toMatch(/^[a-z0-9]{6}$/);
    expect(sent).toHaveBeenCalledWith(`Write it into the camera ${NOTE}`, []);
    // Key mode is left: the field is back, empty, and nothing holds the value.
    expect(area().hidden).toBe(false);
    expect(area().value).toBe('');
    expect($('.composer-draft')).toBeNull();
    expect(root.innerHTML).not.toContain(PASSWORD);
    nowhere(PASSWORD);
    // Opened again: empty.
    await act(async () => keyButton().click());
    expect($<HTMLInputElement>('.secret-value')!.value).toBe('');
  });

  it('sends the note alone when there is no text, and Enter gives and sends', async () => {
    const { app, api, send: sent } = setup();
    await mount(app);
    await act(async () => keyButton().click());
    const value = $<HTMLInputElement>('.secret-value')!;
    await typeInto(value, PASSWORD);
    await press(value, 'Enter', { shiftKey: true });
    expect(api.giveSecret).not.toHaveBeenCalled();
    await press(value, 'Enter');
    await flush();
    expect(sent).toHaveBeenCalledWith(NOTE, []);
  });

  it('Ctrl+Enter gives and sends for after the turn', async () => {
    const { app, send: sent } = setup();
    app.afterTurnWorkers = new Set(['wk1']);
    await mount(app);
    await act(async () => keyButton().click());
    const value = $<HTMLInputElement>('.secret-value')!;
    await typeInto(value, PASSWORD);
    await press(value, 'Enter', { ctrlKey: true });
    await flush();
    expect(sent).toHaveBeenCalledWith(NOTE, [], undefined, true);
  });

  it('leaves on Esc or on the key, wipes what was typed and keeps the draft', async () => {
    const { app, api } = setup();
    await mount(app);
    await typeInto(area(), 'draft');
    await act(async () => keyButton().click());
    await typeInto($<HTMLInputElement>('.secret-value')!, PASSWORD);
    await press($('.secret-value')!, 'Escape');
    expect($('.composer-draft')).toBeNull();
    expect(area().hidden).toBe(false);
    expect(area().value).toBe('draft');
    await act(async () => keyButton().click());
    expect($<HTMLInputElement>('.secret-value')!.value).toBe('');
    await typeInto($<HTMLInputElement>('.secret-value')!, PASSWORD);
    await act(async () => keyButton().click());
    await act(async () => keyButton().click());
    expect($<HTMLInputElement>('.secret-value')!.value).toBe('');
    expect(api.giveSecret).not.toHaveBeenCalled();
    nowhere(PASSWORD);
  });

  it('has no Vaultwarden tab where the worker does not list it', async () => {
    const { app, api } = setup();
    await mount(app);
    await act(async () => keyButton().click());
    expect($$('[role="radio"]').some((b) => b.textContent === 'Vaultwarden')).toBe(false);
    expect(api.vaultEntries).not.toHaveBeenCalled();
  });

  it('searches the Vaultwarden entries, picks one and gives it by its id', async () => {
    const { app, api, send: sent } = setup({ vault: true });
    await mount(app);
    await typeInto(area(), 'Connect');
    await act(async () => keyButton().click());
    expect(api.vaultEntries).not.toHaveBeenCalled();
    await tab('Vaultwarden');
    await flush();
    expect(api.vaultEntries).toHaveBeenCalledWith('s1');
    const search = $<HTMLInputElement>('.secret-entry')!;
    expect(document.activeElement).toBe(search);
    const items = () => $$('.secret-menu [role="option"]').map((o) => o.textContent);
    expect(items()).toEqual(['Home/home wifiadmin', 'routerroot', 'Keys/pi-lab']);
    // Name, folder and user all match, in any case.
    await typeInto(search, 'ROOT');
    expect(items()).toEqual(['routerroot']);
    await typeInto(search, 'keys');
    expect(items()).toEqual(['Keys/pi-lab']);
    await typeInto(search, '');
    await press(search, 'ArrowDown');
    expect($('.secret-menu .is-active')!.textContent).toBe('routerroot');
    expect(send().disabled).toBe(true);
    await press(search, 'Enter');
    expect($('.secret-chip-name')!.textContent).toBe('router');
    expect($('.secret-menu')).toBeNull();
    expect(send().disabled).toBe(false);
    // The chip changes the entry; picking by a click.
    await act(async () => $('.secret-chip')!.click());
    await act(async () => $$('.secret-menu [role="option"]')[2].click());
    expect($('.secret-chip-name')!.textContent).toBe('pi-lab');
    await press($('.secret-chip')!, 'Enter');
    await flush();
    expect(api.giveSecret).toHaveBeenCalledWith('s1', { kind: 'ssh_key', name: expect.stringMatching(/^pi-lab-[a-z0-9]{4}$/), vault: 'id-lab' });
    expect(sent).toHaveBeenCalledWith(expect.stringMatching(/^Connect The ssh key pi-lab-[a-z0-9]{4} /), []);
  });

  it('names an entry as the worker takes it', async () => {
    const { app, api } = setup({ vault: true });
    await mount(app);
    await act(async () => keyButton().click());
    await tab('Vaultwarden');
    await flush();
    await act(async () => $$('.secret-menu [role="option"]')[0].click());
    await act(async () => send().click());
    await flush();
    expect(api.giveSecret).toHaveBeenCalledWith('s1', { kind: 'secret', name: expect.stringMatching(/^home-wifi-[a-z0-9]{4}$/), vault: 'id-wifi' });
  });

  it('says that the entries did not load', async () => {
    const { app, api } = setup({ vault: true });
    api.vaultEntries.mockRejectedValueOnce(new Error('rbw is locked'));
    await mount(app);
    await act(async () => keyButton().click());
    await tab('Vaultwarden');
    await flush();
    expect($('.secret-menu')!.textContent).toContain('rbw is locked');
  });

  it('gives an ssh key from a file, with its passphrase when it has one, and remember', async () => {
    const { app, api, send: sent } = setup();
    await mount(app);
    await act(async () => keyButton().click());
    await tab('SSH key');
    expect(send().disabled).toBe(true);
    await act(async () => $('.secret-chip')!.click());
    expect($$('.secret-menu [role="menuitem"]').map((m) => m.textContent)).toEqual(['Choose a file…']);
    const plain = openSshKey('none');
    await chooseFile('pi lab key', plain);
    expect($('.secret-chip-name')!.textContent).toBe('pi lab key');
    expect($('.secret-passphrase')).toBeNull();
    expect(send().disabled).toBe(false);
    // Another key, an encrypted one: it asks for its passphrase.
    const locked = openSshKey('aes256-ctr');
    await act(async () => $('.secret-chip')!.click());
    await chooseFile('id_ed25519', locked);
    const pass = $<HTMLInputElement>('.secret-passphrase')!;
    expect(pass.type).toBe('password');
    expect(document.activeElement).toBe(pass);
    expect(send().disabled).toBe(true);
    await typeInto(pass, 'pass');
    await act(async () => $<HTMLInputElement>('.secret-remember input')!.click());
    expect(send().disabled).toBe(false);
    await press(pass, 'Enter');
    await flush();
    expect(api.giveSecret).toHaveBeenCalledWith('s1', { kind: 'ssh_key', name: expect.stringMatching(/^id_ed25519-[a-z0-9]{4}$/), value: locked, passphrase: 'pass', remember: true });
    expect(sent).toHaveBeenCalledWith(expect.stringMatching(/^The ssh key id_ed25519-[a-z0-9]{4} \(SHA256:abc\) is loaded in your ssh-agent\.$/), []);
    nowhere('pass');
  });

  it('lists the keys of the Mac in HQC.app and reads the one chosen', async () => {
    const post = vi.fn(async (m: { op: string; name?: string }) =>
      m.op === 'list' ? [{ name: 'id_rsa', comment: 'me@mac' }, { name: 'work' }] : openSshKey('none'),
    );
    (window as unknown as { webkit: unknown }).webkit = { messageHandlers: { hqcSshKeys: { postMessage: post } } };
    const { app, api } = setup();
    await mount(app);
    await act(async () => keyButton().click());
    await tab('SSH key');
    await act(async () => $('.secret-chip')!.click());
    await flush();
    expect($$('.secret-menu [role="menuitem"]').map((m) => m.textContent)).toEqual(['Choose a file…', 'id_rsame@mac', 'work']);
    expect($('.secret-menu')!.textContent).toContain('SSH keys on this Mac');
    await act(async () => $$('.secret-menu [role="menuitem"]')[1].click());
    await flush();
    expect(post).toHaveBeenLastCalledWith({ op: 'read', name: 'id_rsa' });
    await act(async () => send().click());
    await flush();
    expect(api.giveSecret).toHaveBeenCalledWith('s1', { kind: 'ssh_key', name: expect.stringMatching(/^id_rsa-[a-z0-9]{4}$/), value: openSshKey('none') });
  });

  it('takes nothing and says nothing when the key is not given in the app', async () => {
    const post = vi.fn(async (m: { op: string }) => (m.op === 'list' ? [{ name: 'id_rsa' }] : null));
    (window as unknown as { webkit: unknown }).webkit = { messageHandlers: { hqcSshKeys: { postMessage: post } } };
    const { app, api } = setup();
    await mount(app);
    await act(async () => keyButton().click());
    await tab('SSH key');
    await act(async () => $('.secret-chip')!.click());
    await flush();
    await act(async () => $$('.secret-menu [role="menuitem"]')[1].click());
    await flush();
    expect(post).toHaveBeenLastCalledWith({ op: 'read', name: 'id_rsa' });
    expect($('.secret-chip-name')!.textContent).toBe('Choose a key');
    expect($('.composer-key-error')).toBeNull();
    await act(async () => send().click());
    await flush();
    expect(api.giveSecret).not.toHaveBeenCalled();
  });

  it('drops a key read after the mode was left: the next open has no key', async () => {
    let late!: (t: string) => void;
    const post = vi.fn((m: { op: string }) =>
      m.op === 'list' ? Promise.resolve([{ name: 'id_rsa' }]) : new Promise<string>((r) => (late = r)),
    );
    (window as unknown as { webkit: unknown }).webkit = { messageHandlers: { hqcSshKeys: { postMessage: post } } };
    const { app, api } = setup();
    await mount(app);
    await act(async () => keyButton().click());
    await tab('SSH key');
    await act(async () => $('.secret-chip')!.click());
    await flush();
    await act(async () => $$('.secret-menu [role="menuitem"]')[1].click());
    await act(async () => keyButton().click());
    await act(async () => late(openSshKey('none')));
    await flush();
    await act(async () => keyButton().click());
    await tab('SSH key');
    expect($('.secret-chip-name')!.textContent).toBe('Choose a key');
    await act(async () => send().click());
    await flush();
    expect(api.giveSecret).not.toHaveBeenCalled();
  });

  it('stays in the key mode on a refusal, with the value and the error, and sends nothing', async () => {
    const { app, api, send: sent } = setup({ fail: true });
    await mount(app);
    await typeInto(area(), 'draft');
    await act(async () => keyButton().click());
    await tab('SSH key');
    const locked = openSshKey('aes256-ctr');
    await chooseFile('pi-lab', locked);
    await typeInto($<HTMLInputElement>('.secret-passphrase')!, 'wrongpass');
    await act(async () => send().click());
    await flush();
    expect(api.giveSecret).toHaveBeenCalledTimes(1);
    expect($('.composer-key-error')!.textContent).toBe('a wrong passphrase');
    expect($<HTMLInputElement>('.secret-passphrase')!.value).toBe('wrongpass');
    expect($('.secret-chip-name')!.textContent).toBe('pi-lab');
    expect(sent).not.toHaveBeenCalled();
    expect($('.composer-draft-text')!.textContent).toBe('draft');
    nowhere('wrongpass');
    // Esc ends it and takes the error with it.
    await press($('.secret-passphrase')!, 'Escape');
    expect($('.composer-key-error')).toBeNull();
    expect(area().value).toBe('draft');
  });

  it('names what comes from an entry or a file with four random characters after it, 64 at most', async () => {
    const long = 'k'.repeat(80);
    const { app, api } = setup();
    await mount(app);
    await act(async () => keyButton().click());
    await tab('SSH key');
    await act(async () => $('.secret-chip')!.click());
    await chooseFile(long, openSshKey('none'));
    await act(async () => send().click());
    await flush();
    const name = api.giveSecret.mock.calls[0][1].name;
    expect(name).toMatch(/^k+-[a-z0-9]{4}$/);
    expect(name.length).toBe(64);
    expect(name).toMatch(/^[A-Za-z0-9_.-]{1,64}$/);
    // The same file again is another name.
    await act(async () => keyButton().click());
    await tab('SSH key');
    await act(async () => $('.secret-chip')!.click());
    await chooseFile(long, openSshKey('none'));
    await act(async () => send().click());
    await flush();
    expect(api.giveSecret.mock.calls[1][1].name).not.toBe(name);
  });

  it('gives once on two Enters while the give is in flight', async () => {
    const { app, api, send: sent } = setup();
    let release!: (g: { note: string; path: string }) => void;
    api.giveSecret.mockImplementationOnce(() => new Promise((r) => (release = r)) as never);
    await mount(app);
    await act(async () => keyButton().click());
    const value = $<HTMLInputElement>('.secret-value')!;
    await typeInto(value, PASSWORD);
    // Both keys in one update: only the flag set at once stops the second, not the busy state.
    await act(() => {
      for (let i = 0; i < 2; i++) value.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }));
    });
    expect(api.giveSecret).toHaveBeenCalledTimes(1);
    await act(async () => release({ note: NOTE, path: '$HQC_SECRETS/x' }));
    await flush();
    expect(sent).toHaveBeenCalledTimes(1);
  });

  it('keeps the mode while a give is in flight: the key button is off, Esc does nothing, and nothing goes after', async () => {
    const { app, api, send: sent } = setup();
    let release!: (g: { note: string; path: string }) => void;
    api.giveSecret.mockImplementationOnce(() => new Promise((r) => (release = r)) as never);
    await mount(app);
    await typeInto(area(), 'draft');
    await act(async () => keyButton().click());
    const value = $<HTMLInputElement>('.secret-value')!;
    await typeInto(value, PASSWORD);
    await press(value, 'Enter');
    expect((keyButton() as HTMLButtonElement).disabled).toBe(true);
    await act(async () => keyButton().click());
    await press(value, 'Escape');
    expect($('.composer-draft')).not.toBeNull();
    expect(sent).not.toHaveBeenCalled();
    await act(async () => release({ note: NOTE, path: '$HQC_SECRETS/x' }));
    await flush();
    expect(api.giveSecret).toHaveBeenCalledTimes(1);
    expect(sent).toHaveBeenCalledTimes(1);
    expect(sent).toHaveBeenCalledWith(`draft ${NOTE}`, []);
  });

  it('opens with no error left from the last time', async () => {
    // The Mac's key list fails after the mode was left: its error is for a mode that is gone.
    let fail!: (e: Error) => void;
    (window as unknown as { webkit: unknown }).webkit = {
      messageHandlers: { hqcSshKeys: { postMessage: () => new Promise((_, r) => (fail = r)) } },
    };
    const { app } = setup();
    await mount(app);
    await act(async () => keyButton().click());
    await tab('SSH key');
    await act(async () => $('.secret-chip')!.click());
    await press($('.secret-chip')!, 'Escape');
    expect($('.composer-draft')).toBeNull();
    await act(async () => fail(new Error('the app does not answer')));
    await flush();
    await act(async () => keyButton().click());
    expect($('.composer-key-error')).toBeNull();
  });

  it('leaves on Esc with the focus nowhere, and the key is taken', async () => {
    const { app } = setup();
    await mount(app);
    await act(async () => keyButton().click());
    await typeInto($<HTMLInputElement>('.secret-value')!, PASSWORD);
    (document.activeElement as HTMLElement).blur();
    expect(document.activeElement).toBe(document.body);
    const esc = new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true });
    await act(() => void document.body.dispatchEvent(esc));
    expect(esc.defaultPrevented).toBe(true);
    expect($('.composer-draft')).toBeNull();
  });

  it('puts the focus back in the control after a refused give', async () => {
    const { app, api } = setup();
    let refuse!: (e: Error) => void;
    api.giveSecret.mockImplementationOnce(() => new Promise((_, r) => (refuse = r)) as never);
    await mount(app);
    await act(async () => keyButton().click());
    const value = $<HTMLInputElement>('.secret-value')!;
    await typeInto(value, PASSWORD);
    await act(async () => send().click());
    expect(value.readOnly).toBe(true);
    (document.activeElement as HTMLElement).blur();
    await act(async () => refuse(new ApiError(422, 'a wrong passphrase', 'secret_refused')));
    await flush();
    expect($('.composer-key-error')).not.toBeNull();
    expect(document.activeElement).toBe($('.secret-value'));
  });

  it('focuses «Choose a key» when the ssh tab opens with no key', async () => {
    const { app } = setup();
    await mount(app);
    await act(async () => keyButton().click());
    await tab('SSH key');
    expect(document.activeElement).toBe($('.secret-chip'));
  });

  it('keeps the entries that arrive after the mode was left out, and asks again on the next open', async () => {
    const { app, api } = setup({ vault: true });
    let late!: (v: VaultEntry[]) => void;
    api.vaultEntries.mockImplementationOnce(() => new Promise<VaultEntry[]>((r) => (late = r)));
    await mount(app);
    await act(async () => keyButton().click());
    await tab('Vaultwarden');
    await act(async () => keyButton().click());
    await act(async () => late(VAULT));
    await flush();
    await act(async () => keyButton().click());
    await tab('Vaultwarden');
    await flush();
    expect(api.vaultEntries).toHaveBeenCalledTimes(2);
    expect($$('.secret-menu [role="option"]').length).toBe(3);
  });

  it('shows the lists at the composer’s level, out of the draft’s scroll box, at the control', async () => {
    const { app } = setup({ vault: true });
    await mount(app);
    await act(async () => keyButton().click());
    await tab('Vaultwarden');
    await flush();
    const menu = $('.secret-menu')!;
    expect($('.composer-draft')!.contains(menu)).toBe(false);
    expect(menu.closest('form.composer')).not.toBeNull();
    expect($('.secret-popups')!.style.getPropertyValue('--secret-at')).toMatch(/^-?\d+(\.\d+)?px$/);
    await tab('SSH key');
    await act(async () => $('.secret-chip')!.click());
    const ssh = $('.secret-menu')!;
    expect($('.composer-draft')!.contains(ssh)).toBe(false);
    expect(ssh.closest('form.composer')).not.toBeNull();
  });

  it('closes the lists on a press outside them', async () => {
    const { app } = setup({ vault: true });
    await mount(app);
    await act(async () => keyButton().click());
    await tab('SSH key');
    await act(async () => $('.secret-chip')!.click());
    expect($('.secret-menu')).not.toBeNull();
    // On the list itself: it stays.
    await act(async () => void $('.secret-menu')!.dispatchEvent(new Event('pointerdown', { bubbles: true })));
    expect($('.secret-menu')).not.toBeNull();
    await act(async () => void $('.composer-draft')!.dispatchEvent(new Event('pointerdown', { bubbles: true })));
    expect($('.secret-menu')).toBeNull();
    await tab('Vaultwarden');
    await flush();
    expect($('.secret-menu')).not.toBeNull();
    await act(async () => void $('.btn-send')!.dispatchEvent(new Event('pointerdown', { bubbles: true })));
    expect($('.secret-menu')).toBeNull();
  });

  it('closes the key menu on Choose a file, whatever the dialog does after', async () => {
    const { app } = setup();
    await mount(app);
    await act(async () => keyButton().click());
    await tab('SSH key');
    await act(async () => $('.secret-chip')!.click());
    await act(async () => $$('.secret-menu [role="menuitem"]')[0].click());
    expect($('.secret-menu')).toBeNull();
  });

  /** A Bash request of the agent waiting in the feed, whose card answers Enter and Esc. */
  const bashAsked = () =>
    ev('event.approval.request', 1, (e) => {
      e.payload.expires_at = new Date(Date.now() + 3_600_000).toISOString();
    }) as EventOf<'approval.request'>;
  const waiting = (app: AppState) => app.sessions.set('s1', { ...app.sessions.get('s1')!, state: 'waiting' });
  const key = (el: Element, k: string) => {
    const e = new KeyboardEvent('keydown', { key: k, bubbles: true, cancelable: true });
    return act(() => void el.dispatchEvent(e)).then(() => e);
  };

  it('leaves Esc to a menu or dialog open above the chat, and keeps the password', async () => {
    const { app, api } = setup({ events: [bashAsked()] });
    waiting(app);
    await mount(app);
    await flush();
    await act(async () => keyButton().click());
    await typeInto($<HTMLInputElement>('.secret-value')!, PASSWORD);
    const menu = document.createElement('div');
    menu.setAttribute('role', 'menu');
    document.body.appendChild(menu);
    const esc = await key(menu, 'Escape');
    expect(esc.defaultPrevented).toBe(false);
    expect($('.composer-draft')).not.toBeNull();
    expect($<HTMLInputElement>('.secret-value')!.value).toBe(PASSWORD);
    // The menu open, Esc on the page is the menu's too.
    await key(document.body, 'Escape');
    expect($<HTMLInputElement>('.secret-value')!.value).toBe(PASSWORD);
    menu.remove();
    // A key aimed at something else than the composer is not ours either.
    const other = document.createElement('div');
    document.body.appendChild(other);
    expect((await key(other, 'Escape')).defaultPrevented).toBe(false);
    expect($('.composer-draft')).not.toBeNull();
    other.remove();
    expect(api.approve).not.toHaveBeenCalled();
  });

  it('keeps Enter from the request card: on «Choose a key» it opens the list, on the page during a give it does nothing', async () => {
    const { app, api } = setup({ events: [bashAsked()] });
    waiting(app);
    let release!: (g: { note: string; path: string }) => void;
    api.giveSecret.mockImplementationOnce(() => new Promise((r) => (release = r)) as never);
    await mount(app);
    await flush();
    await act(async () => keyButton().click());
    await tab('SSH key');
    const chip = $<HTMLButtonElement>('.secret-chip')!;
    expect(document.activeElement).toBe(chip);
    expect((await key(chip, 'Enter')).defaultPrevented).toBe(true);
    expect($('.secret-menu')).not.toBeNull();
    expect(api.approve).not.toHaveBeenCalled();
    // A key chosen and given: the chip keeps the focus during the give, the page's Enter is ours.
    await chooseFile('pi-lab', openSshKey('none'));
    await key(chip, 'Enter');
    expect(api.giveSecret).toHaveBeenCalledTimes(1);
    expect(chip.getAttribute('aria-disabled')).toBe('true');
    expect(document.activeElement).toBe(chip);
    chip.blur();
    const enter = await key(document.body, 'Enter');
    expect(enter.defaultPrevented).toBe(true);
    expect(api.giveSecret).toHaveBeenCalledTimes(1);
    expect(api.approve).not.toHaveBeenCalled();
    await act(async () => release({ note: 'done', path: 'x' }));
    await flush();
  });

  it('switches the tab on Enter and keeps it from the request card', async () => {
    const { app, api } = setup({ events: [bashAsked()] });
    waiting(app);
    await mount(app);
    await flush();
    await act(async () => keyButton().click());
    const ssh = $$('[role="radio"]').find((b) => b.textContent === 'SSH key')!;
    // The focus on the tab, as Tab puts it there: the card leaves alone an Enter typed in a field.
    ssh.focus();
    expect((await key(ssh, 'Enter')).defaultPrevented).toBe(true);
    expect(ssh.getAttribute('aria-checked')).toBe('true');
    expect(api.approve).not.toHaveBeenCalled();
  });

  it('leaves Enter on the checkbox and Send to them', async () => {
    const { app } = setup();
    await mount(app);
    await act(async () => keyButton().click());
    await tab('SSH key');
    await chooseFile('pi-lab', openSshKey('none'));
    for (const el of [$<HTMLInputElement>('.secret-remember input')!, send()]) {
      expect((await key(el, 'Enter')).defaultPrevented, el.className || el.tagName).toBe(false);
    }
  });

  it('shows no slash commands in the key mode', async () => {
    const { app, api } = setup();
    api.session.mockImplementation(async () => ({ ...app.sessions.get('s1')!, commands: ['help', 'compact'] }));
    await mount(app);
    await typeInto(area(), '/he');
    expect($('#composer-commands')).not.toBeNull();
    await act(async () => keyButton().click());
    expect($('#composer-commands')).toBeNull();
  });
});

describe('the agent’s hqc_secret card', () => {
  const asked = () =>
    ev('event.approval.request', 6, (e) => {
      e.author = { kind: 'system' };
      e.payload = {
        request_id: 'toolu_1',
        tool: 'hqc_secret',
        description: 'The Wi-Fi password to write into the camera config',
        options: [{ id: 'deny', label: 'Decline', canonical: 'deny' }],
        secret: { name: 'WIFI_PASS', kind: 'secret' },
      };
    });

  function show(over: Partial<ChatActions> = {}, more: HqcEvent[] = []) {
    const t = new Timeline();
    t.apply(asked());
    for (const e of more) t.apply(e);
    const actions: ChatActions = {
      timeline: t,
      thinking: 'separate',
      approve: vi.fn(async () => {}),
      answer: vi.fn(async () => {}),
      resend: vi.fn(),
      discard: vi.fn(),
      openArtifact: vi.fn(),
      giveSecret: vi.fn(async () => {}),
      ...over,
    };
    root = document.createElement('div');
    document.body.appendChild(root);
    act(() => render(<ChatItems items={t.items()} actions={actions} />, root));
    return actions;
  }

  it('parses the request it asks for', () => {
    const e = asked();
    expect(e.type === 'approval.request' && e.payload.secret).toEqual({ name: 'WIFI_PASS', kind: 'secret' });
  });

  it('shows what is asked and why, and gives it with its request', async () => {
    const actions = show();
    const card = $('section[aria-label="Secret request"]')!;
    expect(card.textContent).toContain('The agent asks for a secret: WIFI_PASS');
    expect(card.textContent).toContain('The Wi-Fi password to write into the camera config');
    // Name and kind are the agent's.
    expect(buttonByText('SSH key')).toBeUndefined();
    await typeInto($<HTMLInputElement>('.secret-value')!, PASSWORD);
    await act(async () => buttonByText('Give')!.click());
    await flush();
    expect(actions.giveSecret).toHaveBeenCalledWith('toolu_1', { kind: 'secret', name: 'WIFI_PASS', value: PASSWORD });
    expect(actions.approve).not.toHaveBeenCalled();
  });

  describe('the Vaultwarden source on the card', () => {
    const asksVault = (secret: object = { name: 'WIFI_PASS', kind: 'secret', vault: 'home-wifi' }) =>
      ev('event.approval.request', 6, (e) => {
        e.author = { kind: 'system' };
        e.payload = {
          request_id: 'toolu_1',
          tool: 'hqc_secret',
          description: 'The Wi-Fi password to write into the camera config',
          options: [{ id: 'deny', label: 'Decline', canonical: 'deny' }],
          secret,
        };
      });
    const showVault = (over: Partial<ChatActions> = {}, secret?: object) => {
      const t = new Timeline();
      t.apply(asksVault(secret));
      const actions: ChatActions = {
        timeline: t,
        thinking: 'separate',
        approve: vi.fn(async () => {}),
        answer: vi.fn(async () => {}),
        resend: vi.fn(),
        discard: vi.fn(),
        openArtifact: vi.fn(),
        giveSecret: vi.fn(async () => {}),
        ...over,
      };
      root = document.createElement('div');
      document.body.appendChild(root);
      act(() => render(<ChatItems items={t.items()} actions={actions} />, root));
      return actions;
    };
    const entry = () => $<HTMLInputElement>('.secret-entry')!;

    it('parses the entry, and a card without one has none', () => {
      const e = asksVault();
      expect(e.type === 'approval.request' && e.payload.secret).toEqual({ name: 'WIFI_PASS', kind: 'secret', vault: 'home-wifi' });
      const plain = asked();
      expect(plain.type === 'approval.request' && plain.payload.secret?.vault).toBeUndefined();
    });

    it('shows it filled in, and gives the entry, not a value', async () => {
      const actions = showVault();
      const seg = (label: string) => $$('.secret-source [role="radio"]').find((b) => b.textContent === label)!;
      expect(seg('Vaultwarden').getAttribute('aria-checked')).toBe('true');
      expect(seg('Type it').getAttribute('aria-checked')).toBe('false');
      expect(entry().value).toBe('home-wifi');
      expect($('.secret-value')).toBeNull();
      expect($('.secret-hint')!.textContent).toContain('the value does not pass through hqc');
      await act(async () => buttonByText('Give')!.click());
      await flush();
      expect(actions.giveSecret).toHaveBeenCalledWith('toolu_1', { kind: 'secret', name: 'WIFI_PASS', vault: 'home-wifi' });
    });

    it('takes no focus when it opens on the entry, so a typed Enter gives nothing unseen', async () => {
      showVault();
      expect(document.activeElement).not.toBe(entry());
      expect(document.activeElement?.closest('.secret-form')).toBeNull();
    });

    it('typed mode keeps the focus on the value', async () => {
      show();
      await flush();
      expect(document.activeElement).toBe($('.secret-value'));
    });

    it('lets the owner change the entry, and needs one', async () => {
      const actions = showVault();
      await typeInto(entry(), '  ');
      expect(buttonByText('Give')!.disabled).toBe(true);
      await typeInto(entry(), ' wifi-camera ');
      await act(async () => buttonByText('Give')!.click());
      await flush();
      expect(actions.giveSecret).toHaveBeenCalledWith('toolu_1', { kind: 'secret', name: 'WIFI_PASS', vault: 'wifi-camera' });
    });

    it('"Type it" is the usual form, and gives a value', async () => {
      const actions = showVault();
      await act(async () => $$('.secret-source [role="radio"]').find((b) => b.textContent === 'Type it')!.click());
      expect($('.secret-entry')).toBeNull();
      await typeInto($<HTMLInputElement>('.secret-value')!, PASSWORD);
      await act(async () => buttonByText('Give')!.click());
      await flush();
      expect(actions.giveSecret).toHaveBeenCalledWith('toolu_1', { kind: 'secret', name: 'WIFI_PASS', value: PASSWORD });
    });

    describe('on a worker that reads Vaultwarden', () => {
      const seg = (label: string) => $$('.secret-source [role="radio"]').find((b) => b.textContent === label)!;
      it('offers the switch with no entry proposed, starts on "Type it" and focuses the value', async () => {
        const actions = showVault({}, { name: 'WIFI_PASS', kind: 'secret', reads_vault: true });
        await flush();
        expect(seg('Vaultwarden').getAttribute('aria-checked')).toBe('false');
        expect(seg('Type it').getAttribute('aria-checked')).toBe('true');
        expect(document.activeElement).toBe($('.secret-value'));
        // Switching over: an entry and a field of the owner's own.
        await act(async () => seg('Vaultwarden').click());
        await typeInto($<HTMLInputElement>('.secret-entry')!, 'home-wifi');
        await typeInto($<HTMLInputElement>('.secret-field')!, 'username');
        await act(async () => buttonByText('Give')!.click());
        await flush();
        expect(actions.giveSecret).toHaveBeenCalledWith('toolu_1', {
          kind: 'secret',
          name: 'WIFI_PASS',
          vault: 'home-wifi',
          vault_field: 'username',
        });
      });

      it('prefills the field the agent proposed and gives it', async () => {
        const actions = showVault({}, { name: 'WIFI_PASS', kind: 'secret', vault: 'home-wifi', vault_field: 'username', reads_vault: true });
        expect(seg('Vaultwarden').getAttribute('aria-checked')).toBe('true');
        expect($<HTMLInputElement>('.secret-field')!.value).toBe('username');
        expect($<HTMLInputElement>('.secret-field')!.getAttribute('aria-label')).toBe('Vaultwarden field');
        // Labelled, not masked, and the placeholder says what an empty field gives.
        expect($('.secret-field-label')!.textContent).toBe('Field');
        expect($<HTMLInputElement>('.secret-field')!.type).not.toBe('password');
        expect($<HTMLInputElement>('.secret-field')!.placeholder).toBe('empty: password');
        await act(async () => buttonByText('Give')!.click());
        await flush();
        expect(actions.giveSecret).toHaveBeenCalledWith('toolu_1', {
          kind: 'secret',
          name: 'WIFI_PASS',
          vault: 'home-wifi',
          vault_field: 'username',
        });
      });

      it('sends no field when the field is empty', async () => {
        const actions = showVault({}, { name: 'WIFI_PASS', kind: 'secret', vault: 'home-wifi', vault_field: 'username', reads_vault: true });
        await typeInto($<HTMLInputElement>('.secret-field')!, '  ');
        await act(async () => buttonByText('Give')!.click());
        await flush();
        expect(actions.giveSecret).toHaveBeenCalledWith('toolu_1', { kind: 'secret', name: 'WIFI_PASS', vault: 'home-wifi' });
      });

      it('says an empty field is the private key for an ssh key', () => {
        showVault({}, { name: 'pi-lab', kind: 'ssh_key', vault: 'pi-lab', reads_vault: true });
        expect($<HTMLInputElement>('.secret-field')!.placeholder).toBe('empty: private key');
      });

      it('has no field input on a card that names an entry but not reads_vault (an older worker)', async () => {
        const actions = showVault({}, { name: 'WIFI_PASS', kind: 'secret', vault: 'home-wifi' });
        expect(seg('Vaultwarden').getAttribute('aria-checked')).toBe('true');
        expect($('.secret-field')).toBeNull();
        await act(async () => buttonByText('Give')!.click());
        await flush();
        expect(actions.giveSecret).toHaveBeenCalledWith('toolu_1', { kind: 'secret', name: 'WIFI_PASS', vault: 'home-wifi' });
      });

      it('sends no field with a typed value', async () => {
        const actions = showVault({}, { name: 'WIFI_PASS', kind: 'secret', vault: 'home-wifi', vault_field: 'username' });
        await act(async () => seg('Type it').click());
        await typeInto($<HTMLInputElement>('.secret-value')!, PASSWORD);
        await act(async () => buttonByText('Give')!.click());
        await flush();
        expect(actions.giveSecret).toHaveBeenCalledWith('toolu_1', { kind: 'secret', name: 'WIFI_PASS', value: PASSWORD });
      });
    });
  });

  it('has no source switch without an entry', () => {
    show();
    expect($('.secret-source')).toBeNull();
    expect($('.secret-entry')).toBeNull();
  });

  it('declines through the request', async () => {
    const actions = show();
    await act(async () => buttonByText('Decline')!.click());
    await flush();
    expect(actions.approve).toHaveBeenCalledWith('toolu_1', 'deny');
    expect(actions.giveSecret).not.toHaveBeenCalled();
  });

  it('folds into "given" after the hub answered it, beside the service line', () => {
    show({}, [
      ev('event.system', 7, (e) => (e.payload = { text: 'Secret WIFI_PASS given', code: 'secret_given' })),
      ev('event.approval.response', 8, (e) => (e.payload = { request_id: 'toolu_1', option_id: 'give', by: 'u1' })),
    ]);
    expect($('section[aria-label="Secret request"]')).toBeNull();
    expect($('.secret-done')!.textContent).toContain('secret WIFI_PASS');
    expect($('.secret-done')!.textContent).toContain('given');
    expect(root.textContent).toContain('Secret WIFI_PASS given');
  });

  it('only declines where it cannot be given', () => {
    show({ giveSecret: undefined });
    expect($('.secret-value')).toBeNull();
    expect(buttonByText('Decline')).toBeDefined();
  });
});

describe('the workspace’s ssh keys', () => {
  function setup(opts: { secrets?: boolean; offline?: boolean } = {}) {
    let keys = [{ name: 'pi-kitchen', fingerprint: 'SHA256:mVPwvezndPv' }];
    const api = {
      workspaces: vi.fn(async () => [
        {
          id: 'w1',
          project_id: 'p1',
          worker_id: 'wk1',
          path: '/Users/me/work/pi',
          label: '',
          environment: 'default',
          kind: 'dir',
          mirror_enabled: true,
          hqc_rules: 0,
          created_at: '2026-10-20T10:00:00Z',
        },
      ]),
      workers: vi.fn(async () => [{ id: 'wk1', name: 'home-mac', status: 'online', session_secrets: opts.secrets !== false }]),
      workspaceRules: vi.fn(async () => []),
      workspacePermissions: vi.fn(async () => {
        throw new ApiError(409, 'the worker is offline', 'worker_offline');
      }),
      workspaceKeys: vi.fn(async () => {
        if (opts.offline) throw new ApiError(409, 'the worker is offline', 'worker_offline');
        return keys;
      }),
      deleteWorkspaceKey: vi.fn(async (_id: string, name: string) => {
        keys = keys.filter((k) => k.name !== name);
      }),
    };
    const socket = { onState: () => () => {}, subscribe: () => () => {} } as unknown as HubSocket;
    const app = new AppState(api as unknown as Api, socket);
    root = document.createElement('div');
    document.body.appendChild(root);
    act(() => render(<RulesScreen app={app} projectId="p1" workspaceId="w1" />, root));
    return api;
  }

  it('shows a spinner and "Loading…" until the keys are in', async () => {
    const api = setup();
    api.workspaceKeys.mockImplementation(() => new Promise(() => {}) as never);
    await flush();
    await flush();
    const loading = $('section[aria-label="SSH keys"] > .loading')!;
    expect(loading.textContent).toBe('Loading…');
    expect(loading.querySelector('.spinner')).not.toBeNull();
  });

  it('lists them and deletes one after a confirmation', async () => {
    const api = setup();
    await flush();
    await flush();
    const section = $('section[aria-label="SSH keys"]')!;
    expect(section.querySelector('.ws-key-name')!.textContent).toBe('pi-kitchen');
    expect(section.querySelector('.ws-key-fp')!.textContent).toBe('SHA256:mVPwvezndPv');
    await act(async () => $<HTMLButtonElement>('button[aria-label="Delete pi-kitchen"]')!.click());
    expect(api.deleteWorkspaceKey).not.toHaveBeenCalled();
    await act(async () => buttonByText('Delete pi-kitchen')!.click());
    await flush();
    expect(api.deleteWorkspaceKey).toHaveBeenCalledWith('w1', 'pi-kitchen');
    expect($('.ws-keys-none')!.textContent).toBe('No keys');
  });

  it('is not shown where the worker does not take secrets', async () => {
    const api = setup({ secrets: false });
    await flush();
    await flush();
    expect($('section[aria-label="SSH keys"]')).toBeNull();
    expect(api.workspaceKeys).not.toHaveBeenCalled();
  });

  it('says so when the worker is offline', async () => {
    setup({ offline: true });
    await flush();
    await flush();
    expect($('.ws-keys-off')!.textContent).toContain('the worker is offline');
  });
});

// SPEC 0.346: the card of a secret the agent made with `hqc_share_secret`. The value is
// fetched at the click of Copy or Show; the event and the storage never hold it, the DOM only
// between Show and Hide.
describe('a secret the agent shares', () => {
  const VALUE = 'q7Jb2mVx0sT1lKcE4uHq9Zp8';
  let writeText: ReturnType<typeof vi.fn>;
  let written: Promise<string>[];
  afterEach(() => {
    delete (window as { ClipboardItem?: unknown }).ClipboardItem;
    Object.defineProperty(window.navigator, 'clipboard', { value: undefined, configurable: true });
  });

  /** A clipboard that has `write` of `ClipboardItem`s (what Safari and Chromium give) or only
   *  `writeText`. Its `write` fails with its own `DOMException`, as a browser's does, when the
   *  item's data fails or when `refuse` (a write the browser does not allow). */
  function clipboard(withItems: boolean, refuse = false) {
    writeText = vi.fn(async () => {});
    written = [];
    const clip: Record<string, unknown> = { writeText };
    if (withItems) {
      class FakeItem {
        constructor(readonly data: Record<string, Promise<Blob>>) {}
      }
      (window as unknown as { ClipboardItem: unknown }).ClipboardItem = FakeItem;
      clip.write = vi.fn(async (items: FakeItem[]) => {
        for (const it of items) {
          const text = it.data['text/plain'].then((b) => b.text());
          // A failed request rejects it too; the test reads it only where the request succeeds.
          text.catch(() => {});
          written.push(text);
        }
        try {
          await Promise.all(items.map((it) => it.data['text/plain']));
        } catch {
          throw new DOMException('Write rejected', 'NotAllowedError');
        }
        if (refuse) throw new DOMException('Write rejected', 'NotAllowedError');
      });
    }
    Object.defineProperty(window.navigator, 'clipboard', { value: clip, configurable: true });
    return clip;
  }

  function show(over: Partial<ChatActions> = {}) {
    const t = new Timeline();
    t.apply(ev('event.system.secret_shared', 1));
    const actions: ChatActions = {
      timeline: t,
      thinking: 'separate',
      approve: vi.fn(async () => {}),
      answer: vi.fn(async () => {}),
      resend: vi.fn(),
      discard: vi.fn(),
      openArtifact: vi.fn(),
      sharedSecret: vi.fn(async () => VALUE),
      ...over,
    };
    root = document.createElement('div');
    document.body.appendChild(root);
    act(() => render(<ChatItems items={t.items()} actions={actions} />, root));
    return actions;
  }

  it('shows its name and purpose, and nothing that is the value', () => {
    show();
    const card = $('section[aria-label="Shared secret"]')!;
    expect(card.textContent).toContain('The agent shares a secret: db_pass');
    expect(card.textContent).toContain('the password of the new database user');
    expect(buttonByText('Copy')).toBeDefined();
    expect(root.textContent).not.toContain(VALUE);
  });

  it('writes the clipboard with the promise of the value, from the click', async () => {
    const clip = clipboard(true);
    let answer!: (v: string) => void;
    const actions = show({ sharedSecret: vi.fn(() => new Promise<string>((r) => (answer = r))) });
    act(() => buttonByText('Copy')!.click());
    // Within the click, before the hub answers: Safari keeps the click's permission only so.
    expect(clip.write).toHaveBeenCalledTimes(1);
    expect(actions.sharedSecret).toHaveBeenCalledWith('0199f3a2-7c10-7000-8000-000000000134');
    await act(async () => answer(VALUE));
    await flush();
    expect(await written[0]).toBe(VALUE);
    expect(writeText).not.toHaveBeenCalled();
    expect(buttonByText('Copied')).toBeDefined();
    expect(root.textContent).not.toContain(VALUE);
    nowhere(VALUE);
  });

  it('copies the text the old way when the browser refuses the write', async () => {
    const clip = clipboard(true, true);
    show();
    await act(async () => buttonByText('Copy')!.click());
    await flush();
    expect(clip.write).toHaveBeenCalledTimes(1);
    expect(writeText).toHaveBeenCalledWith(VALUE);
    expect(buttonByText('Copied')).toBeDefined();
  });

  it('copies the text where the browser has no ClipboardItem', async () => {
    clipboard(false);
    show();
    await act(async () => buttonByText('Copy')!.click());
    await flush();
    expect(writeText).toHaveBeenCalledWith(VALUE);
    expect(buttonByText('Copied')).toBeDefined();
  });

  it('says so when the hub no longer holds it', async () => {
    for (const withItems of [true, false]) {
      clipboard(withItems);
      show({
        sharedSecret: vi.fn(async () => {
          throw new ApiError(404, 'not found');
        }),
      });
      await act(async () => buttonByText('Copy')!.click());
      await flush();
      expect($('.secret-shared')!.textContent, `items ${withItems}`).toContain('Not on the hub for this chat: the hub restarted, or this chat is a copy');
      expect(writeText).not.toHaveBeenCalled();
      render(null, root);
    }
  });

  it('shows another error as it is', async () => {
    clipboard(false);
    show({ sharedSecret: vi.fn(async () => { throw new ApiError(500, 'hub is down'); }) });
    await act(async () => buttonByText('Copy')!.click());
    await flush();
    expect($('.secret-shared')!.textContent).toContain('hub is down');
  });

  it('shows the value at Show and masks it again at Hide', async () => {
    const actions = show();
    const value = () => $('.secret-shared pre')!.textContent;
    const mask = value();
    expect(mask).toMatch(/^•+$/);
    await act(async () => buttonByText('Show')!.click());
    await flush();
    expect(actions.sharedSecret).toHaveBeenCalledWith('0199f3a2-7c10-7000-8000-000000000134');
    expect(value()).toBe(VALUE);
    nowhere(VALUE);
    await act(async () => buttonByText('Hide')!.click());
    expect(value()).toBe(mask);
    expect(root.textContent).not.toContain(VALUE);
    expect(buttonByText('Show')).toBeDefined();
  });

  it('says why Show got no value, and drops the reason once it has one', async () => {
    const sharedSecret = vi.fn(async () => VALUE);
    sharedSecret.mockRejectedValueOnce(new ApiError(404, 'not found'));
    show({ sharedSecret });
    await act(async () => buttonByText('Show')!.click());
    await flush();
    expect($('.secret-shared')!.textContent).toContain('Not on the hub for this chat');
    expect(buttonByText('Hide')).toBeUndefined();
    await act(async () => buttonByText('Show')!.click());
    await flush();
    expect($('.secret-shared pre')!.textContent).toBe(VALUE);
    expect($('.secret-shared .error-text')).toBeNull();
  });

  it('sends one request for two presses of Show, so the value stays hidden after Hide', async () => {
    const answers: ((v: string) => void)[] = [];
    const actions = show({ sharedSecret: vi.fn(() => new Promise<string>((r) => answers.push(r))) });
    await act(async () => buttonByText('Show')!.click());
    await act(async () => buttonByText('Show')!.click());
    expect(actions.sharedSecret).toHaveBeenCalledTimes(1);
    await act(async () => answers[0](VALUE));
    await flush();
    await act(async () => buttonByText('Hide')!.click());
    expect(root.textContent).not.toContain(VALUE);
    // The next Show asks again.
    await act(async () => buttonByText('Show')!.click());
    expect(actions.sharedSecret).toHaveBeenCalledTimes(2);
  });

  it('leaves the shown value out of a quote that runs across the card', async () => {
    show();
    await act(async () => buttonByText('Show')!.click());
    await flush();
    const range = document.createRange();
    range.selectNodeContents(root);
    const quoted = selectedText(root, range);
    expect(quoted).toContain('the password of the new database user');
    expect(quoted).not.toContain(VALUE);
  });

  it('has no Copy and no Show where the session cannot be read', () => {
    show({ sharedSecret: undefined });
    expect(buttonByText('Copy')).toBeUndefined();
    expect(buttonByText('Show')).toBeUndefined();
    expect($('.secret-shared')!.textContent).toContain('db_pass');
  });
});

describe('the api reads a shared secret', () => {
  it('posts for the value and keeps nothing', async () => {
    const calls: [string, string][] = [];
    const { Api } = await import('../src/api');
    const api = new Api(
      '',
      (async (url: string, init?: RequestInit) => {
        calls.push([init?.method ?? 'GET', String(url)]);
        return new Response(JSON.stringify({ value: 'v1' }), { status: 200, headers: { 'content-type': 'application/json' } });
      }) as unknown as typeof fetch,
    );
    expect(await api.sharedSecretValue('s1', 'x1')).toBe('v1');
    expect(calls).toEqual([['POST', '/api/sessions/s1/secrets/x1/value']]);
  });
});
