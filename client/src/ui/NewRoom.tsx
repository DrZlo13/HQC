// A new room (`#/p/<project>/new-room`): a chat with several agents, each with its own model and
// prompt, opened from "New room…" in the session column head's "⋯". It is a chat window as
// a new session is: the chips over the input choose the room's mode, where its agents work (the
// workspace, the folder and the permissions, the chips of a new session) and the agents, each a
// chip that opens its name, runtime (Claude Code, Codex or an ACP agent of the workspace's
// worker, SPEC 0.327), model and prompt; the first message makes the room and goes in as its
// first message.

import type { ComponentChildren } from 'preact';
import { useEffect, useLayoutEffect, useRef, useState } from 'preact/hooks';
import type { AcpAgentInfo, CodexInfo } from '../api';
import type { AppState } from '../app';
import type { ModelProvider, RoomMode } from '../proto';
import { holdReload } from '../version';
import { ModelField } from './agentSettings';
import { ContextMenu } from './ContextMenu';
import { useSubscription } from './hooks';
import { IconPlus } from './icons';
import { modelName } from './labels';
import { ChipButton, NewChatWindow, NewSessionChips, newSessionWhere, type ChipAt, type ChipValues } from './NewSession';
import type { SessionsToggle } from './Chat';

/** An agent of the window; `key` keeps its fields with it when an agent before it is removed. */
interface AgentRow {
  key: number;
  /** What the room's feed calls the agent; empty: the hub names it. */
  name: string;
  model?: string;
  /** A provider instead of a Claude model, as on a new session. */
  provider_id?: string;
  prompt: string;
  /** Codex or an ACP agent (`acp_agent`) instead of Claude Code, as on a new session. */
  runtime?: 'acp' | 'codex';
  acp_agent?: string;
}

/** What an agent's runtime is on the chosen workspace: Claude Code (`undefined`), Codex or an
 *  ACP agent of its worker; one the worker lacks or the folder's environment may not run gives
 *  way to Claude Code, with why. */
interface Runtimes {
  codex?: CodexInfo;
  agents: AcpAgentInfo[];
  notAllowed: (name: string, environments: string[] | undefined) => string | undefined;
}

function runtimeOf(a: AgentRow, r: Runtimes): { runtime?: 'acp' | 'codex'; acp?: AcpAgentInfo; fallback?: string } {
  if (a.runtime === 'codex') {
    if (!r.codex) return { fallback: 'Codex is not on this machine' };
    const why = r.notAllowed('Codex', r.codex.environments);
    return why ? { fallback: why } : { runtime: 'codex' };
  }
  if (a.runtime === 'acp' && a.acp_agent) {
    const acp = r.agents.find((x) => x.name === a.acp_agent);
    if (!acp) return { fallback: `${a.acp_agent} is not on this machine` };
    const why = r.notAllowed(acp.name, acp.environments);
    return why ? { fallback: why } : { runtime: 'acp', acp };
  }
  return {};
}

/** The models an ACP agent offered in its last session on the worker (SPEC 0.281). */
const acpModels = (acp: AcpAgentInfo | undefined) => acp?.config?.find((o) => o.category === 'model')?.values ?? [];

export function NewRoom({
  app,
  projectId,
  phone = false,
  sessions,
}: {
  app: AppState;
  projectId: string;
  phone?: boolean;
  sessions?: SessionsToggle;
}) {
  useSubscription((fn) => app.onChange(fn), [app]);
  const [mode, setMode] = useState<RoomMode>('conversation');
  const [chosen, setChosen] = useState<Pick<ChipValues, 'workspace_id' | 'cwd' | 'permission_mode'>>({ cwd: '' });
  const [agents, setAgents] = useState<AgentRow[]>([
    { key: 0, name: '', prompt: '' },
    { key: 1, name: '', prompt: '' },
  ]);
  // An agent's name and prompt stay in this state once its menu (and so its field) is closed:
  // nothing else keeps them, and a reload for a new client would drop them.
  const written = agents.some((a) => a.name.trim() !== '' || a.prompt.trim() !== '');
  useEffect(() => (written ? holdReload() : undefined), [written]);
  const nextKey = useRef(2);
  // As for a new session: the one picked, else the project's default, else its first.
  const draft = { projectId, ...chosen };
  const ws = app.newSessionWorkspace(draft);
  // The providers its worker allows, in each agent's model menu.
  const workerId = app.workspaces.get(projectId)?.find((w) => w.id === ws)?.worker_id;
  const providers = app.providersFor(workerId);
  // Codex and the ACP agents of that worker, as a new session's Agent chip offers them (SPEC
  // 0.283: one the folder's environment may not run is offered disabled, with why).
  const env = app.newSessionEnvironment(draft);
  const runtimes: Runtimes = {
    codex: app.codexFor(workerId),
    agents: app.acpAgentsFor(workerId),
    notAllowed: (name, environments) => app.agentNotAllowed(workerId, name, environments, env),
  };
  const runs = agents.map((a) => runtimeOf(a, runtimes));
  // An agent's provider that this workspace's worker does not allow is neither shown nor sent,
  // as on a new session.
  const allowed = (id: string | undefined) => providers.find((p) => p.id === id)?.id;
  // The model each agent is sent with: a Claude model, one Codex named or one the ACP agent
  // offered; none on a runtime that gave way to Claude Code.
  const modelOf = (a: AgentRow, i: number) => {
    const r = runs[i];
    if (r.runtime === 'acp') return acpModels(r.acp).find((v) => v.value === a.model)?.value;
    if (r.runtime === 'codex') return runtimes.codex?.models?.find((m) => m.id === a.model)?.id;
    return a.runtime ? undefined : a.model;
  };
  // What the hub titles each agent left unnamed: its provider's label, else its model as typed,
  // else its runtime's name (the ACP agent's, codex), else "default", numbered among the unnamed
  // agents that have the same one.
  const label = (a: AgentRow, i: number) => {
    const r = runs[i];
    const provider = r.runtime ? undefined : providers.find((p) => p.id === allowed(a.provider_id))?.label;
    return provider ?? (modelOf(a, i)?.trim() || r.acp?.name || (r.runtime === 'codex' ? 'codex' : 'default'));
  };
  const labels = agents.map(label);
  const titles = agents.map((_, i) => {
    const mine = labels[i];
    const before = agents.slice(0, i).filter((x, j) => !x.name.trim() && labels[j] === mine).length;
    return before ? `${mine} ${before + 1}` : mine;
  });
  const edit = (key: number, patch: Partial<AgentRow>) => setAgents((cur) => cur.map((a) => (a.key === key ? { ...a, ...patch } : a)));

  const create = () => {
    const folder = chosen.cwd.trim();
    return app.createRoom(projectId, {
      mode,
      workspace_id: ws,
      cwd: folder && folder !== '.' ? folder : undefined,
      permission_mode: chosen.permission_mode,
      agents: agents.map((a, i) => ({
        name: a.name.trim() || undefined,
        model: modelOf(a, i),
        provider_id: runs[i].runtime || a.runtime ? undefined : allowed(a.provider_id),
        system_prompt: a.prompt.trim() || undefined,
        runtime: runs[i].runtime,
        acp_agent: runs[i].acp?.name,
      })),
    });
  };

  return (
    <NewChatWindow
      app={app}
      projectId={projectId}
      phone={phone}
      sessions={sessions}
      kind="room"
      where={newSessionWhere(app, draft)}
      hint="Mode, agents, workspace, folder and permissions are above the box; an agent's name, runtime, model and prompt open from its chip."
      create={create}
      chips={(disabled) => (
        <>
          <AgentChips
            agents={agents}
            titles={titles}
            models={agents.map((a, i) => (runs[i].runtime || a.provider_id ? labels[i] : a.model ? modelName(a.model) : 'default'))}
            runs={runs}
            runtimes={runtimes}
            providers={providers}
            allowed={allowed}
            edit={edit}
            onAdd={() => {
              const key = nextKey.current++;
              setAgents((cur) => [...cur, { key, name: '', prompt: '' }]);
              return key;
            }}
            onRemove={(key) => setAgents((cur) => cur.filter((x) => x.key !== key))}
            phone={phone}
            disabled={disabled}
          />
          <NewSessionChips
            app={app}
            projectId={projectId}
            values={chosen}
            onChange={(patch) => setChosen((cur) => ({ ...cur, ...patch }))}
            mode={{ value: mode, onChange: setMode }}
            phone={phone}
            disabled={disabled}
          />
        </>
      )}
    />
  );
}

/** The agents' chips over the input, one each: its name and model, opening its menu (name,
 *  model, prompt, "Remove agent"); "+ Agent" adds one and opens its menu. */
function AgentChips({
  agents,
  titles,
  models,
  runs,
  runtimes,
  providers,
  allowed,
  edit,
  onAdd,
  onRemove,
  phone,
  disabled,
}: {
  agents: AgentRow[];
  /** What the hub would title each agent, for the name's placeholder and the chip. */
  titles: string[];
  /** The model each agent's chip shows: its provider's label, else the model's name. */
  models: string[];
  /** Each agent's runtime on the chosen workspace. */
  runs: ReturnType<typeof runtimeOf>[];
  runtimes: Runtimes;
  providers: ModelProvider[];
  allowed: (id: string | undefined) => string | undefined;
  edit: (key: number, patch: Partial<AgentRow>) => void;
  /** Adds an agent; its key. */
  onAdd: () => number;
  onRemove: (key: number) => void;
  phone: boolean;
  disabled: boolean;
}) {
  // The agent whose menu is open, and the chip it stands on: its own, or "+ Agent" that added it.
  const [open, setOpen] = useState<(ChipAt & { key: number; added?: boolean }) | null>(null);
  const close = () => setOpen(null);
  const shown = open ? agents.findIndex((a) => a.key === open.key) : -1;
  let menu: ComponentChildren = null;
  if (open && shown >= 0) {
    const a = agents[shown];
    menu = (
      <ContextMenu x={open.x} y={open.y} above anchor={open.anchor} backdrop={phone} onClose={close} label="Agent">
        <div class="menu-agent">
          <label class="field">
            <span class="field-label">Name</span>
            <input
              class="input"
              name="agent_name"
              placeholder={titles[shown]}
              data-focus
              value={a.name}
              onInput={(e) => edit(a.key, { name: (e.currentTarget as HTMLInputElement).value })}
            />
          </label>
          {(runtimes.codex || runtimes.agents.length > 0) && <RuntimeField row={a} runtimes={runtimes} onChange={(patch) => edit(a.key, { ...patch, model: undefined, provider_id: undefined })} />}
          {runs[shown].fallback && <div class="new-chip-note">{runs[shown].fallback}: the agent starts with Claude Code.</div>}
          {runs[shown].runtime ? (
            <RuntimeModelField run={runs[shown]} codex={runtimes.codex} value={a.model} onChange={(model) => edit(a.key, { model })} />
          ) : (
            !a.runtime && (
              <ModelField
                value={a.model}
                onChange={(model) => edit(a.key, { model, provider_id: undefined })}
                providers={providers}
                provider={allowed(a.provider_id)}
                onProvider={(provider_id) => edit(a.key, { provider_id, model: undefined })}
              />
            )
          )}
          <label class="field">
            <span class="field-label">Prompt</span>
            <PromptBox value={a.prompt} onInput={(prompt) => edit(a.key, { prompt })} />
          </label>
          <button
            type="button"
            class="btn btn-small btn-ghost btn-remove-agent"
            disabled={agents.length < 2}
            onClick={() => {
              close();
              onRemove(a.key);
            }}
          >
            Remove agent
          </button>
        </div>
      </ContextMenu>
    );
  }
  return (
    <div class="new-chips-row">
      {agents.map((a, i) => (
        <ChipButton
          key={a.key}
          cls="btn-chip-agent"
          open={open?.key === a.key && !open.added}
          label={`Agent: ${a.name.trim() || titles[i]}`}
          disabled={disabled}
          onOpen={(chipAt) => setOpen({ ...chipAt, key: a.key })}
          onClose={close}
        >
          <span class="new-chip-text">
            {a.name.trim() ? (
              <>
                <b>{a.name.trim()}</b> · {models[i]}
              </>
            ) : (
              // Its title says the model already.
              <b>{titles[i]}</b>
            )}
          </span>
        </ChipButton>
      ))}
      <ChipButton
        cls="btn-add-agent"
        open={!!open?.added}
        label="Add an agent"
        disabled={disabled}
        onOpen={(chipAt) => setOpen({ ...chipAt, key: onAdd(), added: true })}
        onClose={close}
      >
        <IconPlus size={13} />
        <span class="new-chip-text">Agent</span>
      </ChipButton>
      {menu}
    </div>
  );
}

/** An agent's runtime: Claude Code, Codex or an ACP agent of the workspace's worker, as a new
 *  session's Agent chip offers them: one the folder's environment may not run is disabled, its
 *  title saying why. */
function RuntimeField({ row, runtimes, onChange }: { row: AgentRow; runtimes: Runtimes; onChange: (patch: Pick<AgentRow, 'runtime' | 'acp_agent'>) => void }) {
  const value = row.runtime === 'codex' ? 'codex' : row.runtime === 'acp' && row.acp_agent ? `acp:${row.acp_agent}` : '';
  const codexWhy = runtimes.codex && runtimes.notAllowed('Codex', runtimes.codex.environments);
  return (
    <label class="field">
      <span class="field-label">Agent</span>
      <select
        class="input"
        name="agent_runtime"
        value={value}
        onChange={(e) => {
          const v = (e.target as HTMLSelectElement).value;
          if (v === 'codex') onChange({ runtime: 'codex', acp_agent: undefined });
          else if (v.startsWith('acp:')) onChange({ runtime: 'acp', acp_agent: v.slice(4) });
          else onChange({ runtime: undefined, acp_agent: undefined });
        }}
      >
        <option value="">Claude Code</option>
        {runtimes.codex && (
          <option value="codex" disabled={!!codexWhy} title={codexWhy || "OpenAI's Codex on this machine, signed in there"}>
            Codex{runtimes.codex.signed_in === false ? ' (not signed in)' : ''}
          </option>
        )}
        {runtimes.agents.map((x) => {
          const why = runtimes.notAllowed(x.name, x.environments);
          return (
            <option key={x.name} value={`acp:${x.name}`} disabled={!!why} title={why || "An agent of this machine's worker.toml, signed in on the machine"}>
              {x.name} (ACP{x.version ? ` ${x.version}` : ''})
            </option>
          );
        })}
      </select>
    </label>
  );
}

/** The model of an agent on Codex (the models Codex named) or on an ACP agent (those it offered
 *  in its last session on the worker; none yet: no field). */
function RuntimeModelField({ run, codex, value, onChange }: { run: ReturnType<typeof runtimeOf>; codex?: CodexInfo; value?: string; onChange: (model: string | undefined) => void }) {
  const options = run.runtime === 'codex' ? (codex?.models ?? []).map((m) => ({ value: m.id, name: m.name || m.id })) : acpModels(run.acp).map((v) => ({ value: v.value, name: v.name || v.value }));
  if (options.length === 0) return null;
  return (
    <label class="field">
      <span class="field-label">Model</span>
      <select class="input" name="model" value={options.some((o) => o.value === value) ? value : ''} onChange={(e) => onChange((e.target as HTMLSelectElement).value || undefined)}>
        <option value="">Default</option>
        {options.map((o) => (
          <option key={o.value} value={o.value}>
            {o.name}
          </option>
        ))}
      </select>
    </label>
  );
}

/** An agent's prompt: at least 8 rows, as tall as its text up to 45vh (`.room-prompt`), scrolling
 *  past that. The height follows the text as it is typed and when the menu opens with a prompt
 *  in it; a height dragged by hand holds until the next keystroke. */
function PromptBox({ value, onInput }: { value: string; onInput: (value: string) => void }) {
  const box = useRef<HTMLTextAreaElement>(null);
  useLayoutEffect(() => {
    const el = box.current;
    if (!el) return;
    // Shrunk first: `scrollHeight` is not less than the box's own height.
    el.style.height = 'auto';
    el.style.height = `${el.scrollHeight}px`;
  }, [value]);
  return <textarea ref={box} class="input room-prompt" name="system_prompt" rows={8} value={value} onInput={(e) => onInput((e.currentTarget as HTMLTextAreaElement).value)} />;
}
