// Settings (SPEC §6): sections, each at its own address `#/settings/<section>`. With the session
// column (a computer) the column lists the sections while Settings are open and the chat's
// place shows one, Appearance at `#/settings`; without it (a phone, a narrow window) `#/settings`
// is the list and a section is a screen of its own. Beside each section's name: what it holds,
// and in amber what waits for the owner.

import type { ComponentChildren } from 'preact';
import { useEffect, useRef, useState } from 'preact/hooks';
import { KEY_ACTIONS, defaultKey, keyFromEvent, keyLabel, sameKey, type KeyAction } from '../keys';
import { onBack, onReplace } from '../nav';
import type { AppState } from '../app';
import { ApiError, type WorkerInfo } from '../api';
import type { McpServerList, Skill, Theme } from '../proto';
import { pushStatus, subscribePush, type PushStatus } from '../push';
import { BASES, LONG_ANSWERS, LOOKS, THEMES, THINKING_LOOKS } from '../theme';
import { CLIENT_VERSION } from '../version';
import { WEB_SEARCHES } from '../websearch';
import { projectName } from './Appearance';
import { IconBack, IconChevron, IconWarn } from './icons';
import { ListHead } from './listrow';
import { McpServersSection, loadServers, mcpWaiting } from './McpServers';
import { ProvidersSection } from './Providers';
import { QuickMessagesEditor } from './QuickMessagesEditor';
import { ReactionsEditor } from './ReactionsEditor';
import { WidthGrip } from './SessionList';
import { SkillsSection, loadSkills } from './Skills';
import { WorkersSection, onlineCount } from './Workers';

/** The sections in their order; `group` is the caption's place in `CAPTIONS`. */
const SECTIONS = [
  { id: 'appearance', title: 'Appearance', group: 0 },
  { id: 'sessions', title: 'Sessions', group: 0 },
  { id: 'messages', title: 'Messages', group: 0 },
  { id: 'reactions', title: 'Reactions', group: 0 },
  { id: 'workers', title: 'Workers', group: 1 },
  { id: 'mcp', title: 'MCP servers', group: 1 },
  { id: 'skills', title: 'Skills', group: 1 },
  { id: 'agents', title: 'Agents', group: 1 },
  { id: 'models', title: 'Models', group: 1 },
  { id: 'device', title: 'This device', group: 2 },
] as const;

/** The groups of sections: the user's own, the hub's machines and tools, this device. */
const CAPTIONS = [null, 'Workers and tools', null] as const;

export type SettingsSection = (typeof SECTIONS)[number]['id'];

/** The section a route names; another word: none. */
export function settingsSection(word: string | undefined): SettingsSection | undefined {
  return SECTIONS.find((s) => s.id === word)?.id;
}

const titleOf = (id: SettingsSection) => SECTIONS.find((s) => s.id === id)!.title;

const THEME_GROUPS = [
  { id: 'dark', label: 'Dark' },
  { id: 'light', label: 'Light' },
] as const;

/** A theme tile's swatch: the background at 60 %, then the cards (the border for both
 *  high-contrast themes). */
function swatch(id: Theme): string {
  const b = BASES[id];
  const side = id === 'contrast' || id === 'contrast_light' ? b.border : b.surface;
  return `linear-gradient(90deg, ${b.bg} 0 60%, ${side} 60% 100%)`;
}

/** The notifications of this device, as the row says them (`denied` is a warning). */
const PUSH_TEXT: Record<PushStatus, string> = {
  unsupported: 'This browser cannot get them. On an iPhone only the app added to the Home Screen can.',
  insecure: 'They need HTTPS: open the client at the hub’s address, not at a local network IP.',
  denied: 'Blocked for this site in the browser settings',
  hub_off: 'Off: the hub has no VAPID keys configured.',
  subscribed: 'On for this device.',
  available: 'Off for this device.',
};

/** The same, beside "This device" in the list. */
const PUSH_SUMMARY: Record<PushStatus, string> = {
  unsupported: 'no notifications',
  insecure: 'no notifications',
  denied: 'notifications blocked',
  hub_off: 'no notifications',
  subscribed: 'notifications on',
  available: 'notifications off',
};

/** The kinds of notices the user turns on and off, and what their boxes say. */
const NOTICES = [
  { field: 'notify_requests', label: 'Permission requests' },
  { field: 'notify_questions', label: 'Questions' },
  { field: 'notify_finished', label: 'Agent finished' },
] as const;

/** The hub keeps at most this many agent reactions (SPEC 0.311). */
const MAX_AGENT_REACTIONS = 8;

/** What the sections and the summaries beside their names share, read once when Settings open:
 *  the workers with the revoked ones, the MCP servers with the machines' ones, the skills and
 *  agents (one list), and this device's notifications. A list the hub did not give is empty with
 *  the hub's reason, or `null` (the workers: their section shows none). */
function useSettingsData(app: AppState) {
  const [workers, setWorkers] = useState<WorkerInfo[] | null>(null);
  const [mcp, setMcp] = useState<McpServerList | null>(null);
  const [mcpError, setMcpError] = useState<string | null>(null);
  const [skills, setSkills] = useState<Skill[] | null>(null);
  const [skillsError, setSkillsError] = useState<string | null>(null);
  const [push, setPush] = useState<PushStatus | null>(null);
  const readWorkers = () => app.api.workers({ includeRevoked: true });
  useEffect(() => {
    pushStatus().then(setPush, () => setPush('unsupported'));
    readWorkers().then(setWorkers, () => setWorkers(null));
    loadServers(app).then(setMcp, (e) => {
      setMcp({ servers: [], local: [] });
      if (e instanceof ApiError) setMcpError(e.message);
    });
    loadSkills(app).then(setSkills, (e) => {
      setSkills([]);
      if (e instanceof ApiError) setSkillsError(e.message);
    });
  }, [app]);
  return {
    workers,
    reloadWorkers: async () => setWorkers(await readWorkers()),
    mcp,
    setMcp,
    mcpError,
    skills,
    setSkills,
    skillsError,
    push,
    setPush,
  };
}

type SettingsData = ReturnType<typeof useSettingsData>;

/** What stands beside a section's name; `waiting`: something there waits for the owner. */
function summaryOf(id: SettingsSection, app: AppState, d: SettingsData): { text: string; waiting?: boolean } {
  const count = (n: number) => (n ? String(n) : 'none');
  switch (id) {
    case 'appearance': {
      const t = THEMES.find((x) => x.id === app.theme());
      const l = LOOKS.find((x) => x.id === app.lookName());
      return { text: [t && `${t.label} ${t.group}`, l?.label].filter(Boolean).join(' · ') };
    }
    case 'sessions': {
      const p = app.newSessionProject();
      return { text: p ? `new ones in ${projectName(p)}` : '' };
    }
    case 'messages': {
      const n = app.me?.quick_messages?.length ?? 0;
      return { text: n ? `${n} quick ${n === 1 ? 'message' : 'messages'}` : 'no quick messages' };
    }
    case 'reactions':
      return { text: `${app.me?.reactions?.length ?? 0} yours · ${app.me?.agent_reactions?.length ?? 0} agents` };
    case 'workers':
      return { text: d.workers ? `${onlineCount(d.workers)} online` : '' };
    case 'mcp': {
      if (!d.mcp) return { text: '' };
      const waiting = mcpWaiting(d.mcp.servers);
      return waiting ? { text: waiting, waiting: true } : { text: count(d.mcp.servers.length + d.mcp.local.length) };
    }
    case 'skills':
    case 'agents': {
      const kind = id === 'skills' ? 'skill' : 'agent';
      return { text: d.skills ? count(d.skills.filter((s) => s.kind === kind).length) : '' };
    }
    case 'models': {
      const names = app.me?.models?.length ?? 0;
      const providers = app.providers.length;
      const parts = [names && `${names} ${names === 1 ? 'name' : 'names'}`, providers && `${providers} ${providers === 1 ? 'provider' : 'providers'}`];
      return { text: parts.filter(Boolean).join(' · ') || 'none' };
    }
    case 'device':
      return { text: d.push ? PUSH_SUMMARY[d.push] : '' };
  }
}

/** `section`: the one the address names. `back`: where Settings close to, the address before
 *  them. `column`: the session column is on screen (a computer), and Settings take it for their
 *  list of sections; else the list and each section are screens of their own. */
export function Settings({
  app,
  section,
  back = '#/',
  phone = false,
  column = false,
}: {
  app: AppState;
  section?: SettingsSection;
  back?: string;
  phone?: boolean;
  column?: boolean;
}) {
  const data = useSettingsData(app);
  const version = `Client ${CLIENT_VERSION.spec} · ${CLIENT_VERSION.commit}`;
  const built = `Built from SPEC ${CLIENT_VERSION.spec}, commit ${CLIENT_VERSION.commit}`;
  // Closes Settings: the macOS app's New Session follows this name out of them.
  const close = (cls: string) => (
    <a class={cls} href={back} aria-label="Back to sessions" title="Back" onClick={(e) => onBack(e, back)}>
      <IconBack size={column ? 20 : undefined} />
    </a>
  );
  const sections = (row: (id: SettingsSection, title: string, sum: { text: string; waiting?: boolean }) => ComponentChildren) =>
    CAPTIONS.map((caption, i) => (
      <div key={i} class="settings-group">
        {caption && <div class="group-head settings-caption">{caption}</div>}
        <div class="settings-rows">
          {SECTIONS.filter((s) => s.group === i).map((s) => row(s.id, s.title, summaryOf(s.id, app, data)))}
        </div>
      </div>
    ));

  if (column) {
    const shown = section ?? 'appearance';
    return (
      <>
        <aside class="sidebar settings-side" aria-label="Settings sections">
          <header class="side-head">
            {close('icon-btn btn-back')}
            <h2 class="project-title">Settings</h2>
          </header>
          <nav class="settings-nav">
            {sections((id, title, sum) => {
              const href = `#/settings/${id}`;
              return (
                <a
                  key={id}
                  class={`settings-nav-row ${id === shown ? 'is-current' : ''}`}
                  href={href}
                  aria-current={id === shown ? 'page' : undefined}
                  // A section beside the list is no step back to: it replaces the one shown.
                  onClick={(e) => onReplace(e, href)}
                >
                  <span class="settings-name">{title}</span>
                  <Summary {...sum} />
                </a>
              );
            })}
          </nav>
          <div class="settings-foot">
            <div>{app.me?.email}</div>
            <div class="settings-version" title={built}>
              {version}
            </div>
          </div>
        </aside>
        <WidthGrip app={app} />
        <main class="main">
          <section class="page settings-page">
            <header class="bar">
              <div class="bar-title">
                <h1 class="title">{titleOf(shown)}</h1>
              </div>
            </header>
            <div class="page-body settings-body">
              <SectionBody id={shown} app={app} data={data} phone={phone} />
            </div>
          </section>
        </main>
      </>
    );
  }

  if (!section) {
    return (
      <section class={`page settings-page settings-list-screen ${phone ? 'is-phone' : ''}`}>
        <header class="bar">
          {close('back icon-btn')}
          <div class="bar-title">
            <h1 class="title">Settings</h1>
          </div>
        </header>
        <div class="page-body settings-body">
          <nav class="settings-list">
            {sections((id, title, sum) => (
              <a key={id} class="settings-list-row" href={`#/settings/${id}`}>
                <span class="settings-name">{title}</span>
                <Summary {...sum} />
                <IconChevron size={16} />
              </a>
            ))}
          </nav>
          <div class="settings-foot">
            {app.me?.email} ·{' '}
            <span class="settings-version" title={built}>
              {version}
            </span>
          </div>
        </div>
      </section>
    );
  }

  return (
    <section class={`page settings-page ${phone ? 'is-phone' : ''}`}>
      <header class="bar">
        <a class="back icon-btn" href="#/settings" aria-label="Back to Settings" title="Back" onClick={(e) => onBack(e, '#/settings')}>
          <IconBack />
        </a>
        <div class="bar-title">
          <h1 class="title">{titleOf(section)}</h1>
        </div>
      </header>
      <div class="page-body settings-body">
        <SectionBody id={section} app={app} data={data} phone={phone} />
      </div>
    </section>
  );
}

function Summary({ text, waiting }: { text: string; waiting?: boolean }) {
  return (
    <span class={`settings-summary ${waiting ? 'is-waiting' : ''}`}>
      {waiting && <span class="dot dot-wait" aria-hidden="true" />}
      {text}
    </span>
  );
}

function SectionBody({ id, app, data, phone }: { id: SettingsSection; app: AppState; data: SettingsData; phone: boolean }) {
  switch (id) {
    case 'appearance':
      return <AppearanceSection app={app} />;
    case 'sessions':
      return <SessionsSection app={app} />;
    case 'messages':
      return <MessagesSection app={app} />;
    case 'reactions':
      return <ReactionsSection app={app} phone={phone} />;
    case 'workers':
      return <WorkersSection app={app} workers={data.workers} reload={data.reloadWorkers} phone={phone} />;
    case 'mcp':
      return <McpServersSection app={app} list={data.mcp} setList={data.setMcp} loadError={data.mcpError} phone={phone} />;
    case 'skills':
    case 'agents':
      return (
        <SkillsSection
          // Skills and Agents are two sections: each its own error, done line and busy button.
          key={id}
          app={app}
          kind={id === 'skills' ? 'skill' : 'agent'}
          list={data.skills}
          setList={data.setSkills}
          loadError={data.skillsError}
          phone={phone}
        />
      );
    case 'models':
      return <ProvidersSection app={app} />;
    case 'device':
      return <DeviceSection app={app} push={data.push} setPush={data.setPush} phone={phone} />;
  }
}

/** A setting on one line: its name, then what sets it; `hint`, a line under it. */
function Setting({ label, hint, children }: { label: string; hint?: ComponentChildren; children: ComponentChildren }) {
  return (
    <div class="setting">
      <span class="setting-label">{label}</span>
      <div class="setting-control">
        {children}
        {hint && <p class="setting-hint">{hint}</p>}
      </div>
    </div>
  );
}

/** A choice of two to four, as a row of buttons. */
function Choice<T extends string>({
  label,
  options,
  value,
  onPick,
}: {
  label: string;
  options: readonly { id: T; label: string }[];
  value: T;
  onPick: (id: T) => void;
}) {
  return (
    <div class={`seg-group settings-seg seg-${options.length}`} role="group" aria-label={label}>
      {options.map((o) => (
        <button type="button" key={o.id} class={`seg ${value === o.id ? 'is-on' : ''}`} aria-pressed={value === o.id} onClick={() => onPick(o.id)}>
          {o.label}
        </button>
      ))}
    </div>
  );
}

/** A request whose failure shows under its setting: `run` starts one, `error` is the last one's. */
function useSaving() {
  const [error, setError] = useState<string | null>(null);
  const run = (p: Promise<void>) => {
    setError(null);
    p.catch((e: Error) => setError(e.message));
  };
  return { error, run };
}

/** The theme, the look and the thinking look: for every project and device, applied as soon as
 *  the hub has them, no "Save". */
function AppearanceSection({ app }: { app: AppState }) {
  const theme = useSaving();
  const look = useSaving();
  const thinking = useSaving();
  const lookName = app.lookName();
  const thinkingName = app.thinkingName();
  const foldName = app.device.foldAnswers ? 'folded' : 'whole';
  return (
    <>
      <Setting label="Theme">
        <div class="theme-picks">
          {THEME_GROUPS.map((g) => (
            <div key={g.id} class="theme-group" role="group" aria-label={`${g.label} themes`}>
              <span class="theme-group-label">{g.label}</span>
              <div class="base-picks">
                {THEMES.filter((t) => t.group === g.id).map((t) => (
                  <button
                    type="button"
                    key={t.id}
                    class={`base-pick ${app.theme() === t.id ? 'is-on' : ''}`}
                    aria-pressed={app.theme() === t.id}
                    onClick={() => theme.run(app.setTheme(t.id))}
                  >
                    <span class="base-swatch" style={{ background: swatch(t.id) }} />
                    <span>{t.label}</span>
                  </button>
                ))}
              </div>
            </div>
          ))}
        </div>
        {theme.error && <div class="error-text">{theme.error}</div>}
      </Setting>
      <Setting label="Look" hint={LOOKS.find((l) => l.id === lookName)?.hint}>
        <Choice label="Look" options={LOOKS} value={lookName} onPick={(l) => look.run(app.setLookName(l))} />
        {look.error && <div class="error-text">{look.error}</div>}
      </Setting>
      <Setting label="Thinking" hint={THINKING_LOOKS.find((t) => t.id === thinkingName)?.hint}>
        <Choice label="Thinking" options={THINKING_LOOKS} value={thinkingName} onPick={(t) => thinking.run(app.setThinkingName(t))} />
        {thinking.error && <div class="error-text">{thinking.error}</div>}
      </Setting>
      <Setting label="Long answers" hint={LONG_ANSWERS.find((l) => l.id === foldName)?.hint}>
        <Choice label="Long answers" options={LONG_ANSWERS} value={foldName} onPick={(l) => app.setDevice({ foldAnswers: l === 'folded' || undefined })} />
      </Setting>
    </>
  );
}

/** The project of a new session, the agents' task list and the kinds of notices, for every
 *  device. */
function SessionsSection({ app }: { app: AppState }) {
  const project = useSaving();
  const tasks = useSaving();
  const notices = useSaving();
  return (
    <>
      <Setting label="New session in" hint="the + on a phone’s first screen and the desktop app’s shortcut start sessions here">
        <select
          class="input settings-new-session"
          aria-label="Project of a new session"
          value={app.newSessionProject()?.id ?? ''}
          onChange={(e) => project.run(app.setNewSessionProject((e.target as HTMLSelectElement).value))}
        >
          {app.sortedProjects().map((p) => (
            <option key={p.id} value={p.id}>
              {projectName(p)}
            </option>
          ))}
        </select>
        {project.error && <div class="error-text">{project.error}</div>}
      </Setting>
      <Setting label="Task list" hint="takes effect when an agent starts or restarts">
        <label class="settings-check settings-task-tools">
          <input
            type="checkbox"
            name="task-tools"
            checked={app.me?.task_tools ?? false}
            onChange={(e) => tasks.run(app.setTaskTools((e.target as HTMLInputElement).checked))}
          />
          Agents keep one, shown above the input
        </label>
        {tasks.error && <div class="error-text">{tasks.error}</div>}
      </Setting>
      <Setting label="Notifications" hint="on every device where they are on">
        <div class="settings-notices">
          {NOTICES.map(({ field, label }) => (
            <label key={field} class="settings-check">
              <input
                type="checkbox"
                name={field}
                checked={app.me?.[field] ?? true}
                onChange={(e) => notices.run(app.setNotices({ [field]: (e.target as HTMLInputElement).checked }))}
              />
              {label}
            </label>
          ))}
        </div>
        {notices.error && <div class="error-text">{notices.error}</div>}
      </Setting>
    </>
  );
}

/** The phrase that ends a dictation (with voice input only) and the user's quick messages. */
function MessagesSection({ app }: { app: AppState }) {
  const phrase = useSaving();
  // What is typed in the phrase field and not saved yet.
  const [draft, setDraft] = useState<string | null>(null);
  const save = () => {
    if (draft === null) return;
    if (draft.trim() === app.me?.dictation_stop_phrase) return setDraft(null);
    phrase.run(app.setDictationStopPhrase(draft.trim()).then(() => setDraft(null)));
  };
  return (
    <>
      {app.me?.voice_input && (
        <Setting label="Dictation" hint="say it to stop dictating and send what came before it; with no phrase, nothing you say stops it">
          <input
            class="input settings-stop-phrase"
            type="text"
            name="dictation-stop-phrase"
            aria-label="Phrase that ends dictation"
            maxLength={100}
            value={draft ?? app.me.dictation_stop_phrase}
            onInput={(e) => setDraft((e.target as HTMLInputElement).value)}
            onKeyDown={(e) => e.key === 'Enter' && save()}
            onBlur={save}
          />
          {phrase.error && <div class="error-text">{phrase.error}</div>}
        </Setting>
      )}
      <div class="settings-block settings-quick">
        <QuickMessagesEditor
          id="user"
          title="Quick messages"
          list={app.me?.quick_messages ?? []}
          read={async () => app.refreshUserQuickMessages()}
          store={(list) => app.setUserQuickMessages(list)}
          notice={(text) => app.setListNotice(text)}
        />
      </div>
    </>
  );
}

/** The user's reactions and the agents': the panel's emoji over a selected piece of an agent's
 *  text, and the ones agents may put on the user's messages instead of a short reply (SPEC
 *  0.311), with "Let agents react". */
function ReactionsSection({ app, phone }: { app: AppState; phone: boolean }) {
  const enabled = useSaving();
  return (
    <>
      <div class="settings-block settings-reactions">
        <ReactionsEditor
          title="Yours"
          phone={phone}
          list={app.me?.reactions ?? []}
          read={async () => app.refreshUserReactions()}
          store={(list) => app.setUserReactions(list)}
          notice={(text) => app.setListNotice(text)}
        />
      </div>
      <div class="settings-block settings-agent-reactions">
        <ReactionsEditor
          agent
          title="Agent reactions"
          phone={phone}
          limit={MAX_AGENT_REACTIONS}
          own={app.me?.reactions ?? []}
          headExtra={
            <label class="settings-check settings-agent-reactions-on">
              <input
                type="checkbox"
                name="agent-reactions-enabled"
                checked={app.me?.agent_reactions_enabled ?? true}
                onChange={(e) => enabled.run(app.setAgentReactionsEnabled((e.target as HTMLInputElement).checked))}
              />
              Let agents react
            </label>
          }
          list={(app.me?.agent_reactions ?? []).map((o) => ({ ...o, quiet: false }))}
          read={async () => (await app.refreshAgentReactions()).map((o) => ({ ...o, quiet: false }))}
          store={(list) => app.setAgentReactions(list.map(({ emoji, meaning }) => ({ emoji, meaning })))}
          notice={(text) => app.setListNotice(text)}
        />
        {enabled.error && <div class="error-text">{enabled.error}</div>}
      </div>
    </>
  );
}

/** What only this device keeps: the web search of selected text, the notifications, the copies
 *  of chats, and on a computer the keys (a phone has no keyboard to press them on). */
function DeviceSection({
  app,
  push,
  setPush,
  phone,
}: {
  app: AppState;
  push: PushStatus | null;
  setPush: (p: PushStatus) => void;
  phone: boolean;
}) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [forgetting, setForgetting] = useState<'idle' | 'busy' | 'done'>('idle');
  // The action whose key is being recorded: one at a time.
  const [recordingKey, setRecordingKey] = useState<KeyAction | null>(null);

  const subscribe = async () => {
    setBusy(true);
    setError(null);
    try {
      setPush(await subscribePush(app.api));
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setBusy(false);
    }
  };

  const forgetDevice = async () => {
    setForgetting('busy');
    await app.forgetDevice();
    setForgetting('done');
  };

  return (
    <>
      <Setting label="Web search" hint="where “Search in…” of the right-click menu, and its key, look up the selected text">
        <Choice
          label="Web search"
          options={WEB_SEARCHES}
          value={app.webSearch.id}
          onPick={(id) => app.setWebSearch(WEB_SEARCHES.find((w) => w.id === id)!)}
        />
      </Setting>
      <Setting label="Notifications">
        {push === 'denied' ? (
          <span class="setting-warn">
            <IconWarn size={13} />
            {PUSH_TEXT.denied}
          </span>
        ) : (
          <span class="setting-text">{push ? PUSH_TEXT[push] : '…'}</span>
        )}
        {(push === 'available' || push === 'subscribed') && (
          <button type="button" class="btn btn-small btn-primary btn-subscribe" disabled={busy} onClick={() => void subscribe()}>
            {push === 'subscribed' ? 'Subscribe again' : 'Subscribe to notifications'}
          </button>
        )}
        {error && <div class="error-text">{error}</div>}
      </Setting>
      <Setting label="Chat copies" hint="the chats and attachments kept here, so they open without downloading again">
        <button type="button" class="btn btn-small btn-forget-device" disabled={forgetting !== 'idle' || !app.deviceUser()} onClick={forgetDevice}>
          {forgetting === 'done' ? 'Forgotten' : 'Forget this device'}
        </button>
      </Setting>
      {!phone && (
        <div class="settings-block settings-keys-block">
          <ListHead title="Keys" />
          <div class="settings-keys">
            {KEY_ACTIONS.map((a) => (
              <KeyRow
                key={a.id}
                app={app}
                action={a.id}
                label={a.label}
                recording={recordingKey === a.id}
                onRecording={(on) => setRecordingKey(on ? a.id : (now) => (now === a.id ? null : now))}
              />
            ))}
          </div>
          <p class="setting-hint">
            Click a key and press the new one with ⌘, ⌃ or ⌥ (Ctrl or Alt off a Mac). Esc cancels, Delete leaves the action without a key;
            a key given to another action leaves that one without.
          </p>
        </div>
      )}
    </>
  );
}

/** An action's key and the button that records another: while it waits ("Press keys…") the window
 *  takes every key before the actions do. Esc cancels, Delete or Backspace leaves the action
 *  without a key, a key with ⌘, Ctrl or Alt is the new one; a bare key or a modifier alone keeps
 *  waiting. A press anywhere but on the button cancels (a click does not focus a button in WebKit,
 *  so its blur is no sign), and so does its blur where it had the focus. One row records at a time:
 *  `recording` is the section's. */
function KeyRow({
  app,
  action,
  label,
  recording,
  onRecording,
}: {
  app: AppState;
  action: KeyAction;
  label: string;
  recording: boolean;
  onRecording: (on: boolean) => void;
}) {
  const key = app.keyFor(action);
  const button = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    if (!recording) return;
    const record = (e: KeyboardEvent) => {
      e.preventDefault();
      e.stopImmediatePropagation();
      const bare = !e.metaKey && !e.ctrlKey && !e.altKey && !e.shiftKey;
      if (bare && e.code === 'Escape') onRecording(false);
      else if (bare && (e.code === 'Backspace' || e.code === 'Delete')) {
        onRecording(false);
        app.setKey(action, null);
      } else {
        const picked = keyFromEvent(e);
        if (!picked) return;
        onRecording(false);
        app.setKey(action, picked);
      }
    };
    const away = (e: PointerEvent) => {
      if (!button.current?.contains(e.target as Node)) onRecording(false);
    };
    addEventListener('keydown', record, true);
    addEventListener('pointerdown', away, true);
    return () => {
      removeEventListener('keydown', record, true);
      removeEventListener('pointerdown', away, true);
    };
  }, [app, action, recording, onRecording]);
  const shown = recording ? 'Press keys…' : key ? keyLabel(key) : 'None';
  return (
    <div class="key-row">
      <span class="key-label">{label}</span>
      {!sameKey(key, defaultKey(action)) && (
        <button type="button" class="btn btn-small btn-ghost btn-key-default" onClick={() => app.setKey(action, undefined)}>
          Default
        </button>
      )}
      <button
        ref={button}
        type="button"
        class={`btn btn-small btn-key ${recording ? 'is-recording' : ''}`}
        aria-label={`Key of «${label}»: ${shown}`}
        onClick={() => onRecording(true)}
        onBlur={() => onRecording(false)}
      >
        {shown}
      </button>
    </div>
  );
}
