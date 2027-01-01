import type {
  Activity,
  ApiRetry,
  ApprovalCanonical,
  ApprovalOption,
  CancelReason,
  PermissionMode,
  RoomMode,
  SessionState,
  SystemNote,
} from '../proto';
import { toolLabel } from './feed';
import { resetsLabel } from './limits';

/** Button captions by `canonical` (SPEC §10.1); an unknown canonical keeps the agent's label. */
export const CANONICAL_LABELS: Record<Exclude<ApprovalCanonical, 'unknown'>, string> = {
  once: 'Allow',
  session: 'Always in this session',
  always: 'Always allow',
  deny: 'Deny',
  deny_always: 'Always deny',
};

/** What became of a request after the answer, for its collapsed row. */
const CANONICAL_OUTCOMES: Record<Exclude<ApprovalCanonical, 'unknown'>, string> = {
  once: 'allowed',
  session: 'allowed for the rest of the session',
  always: 'always allowed',
  deny: 'denied',
  deny_always: 'always denied',
};

/** Option ids of an MCP tool's card that stand for all tools of its server (SPEC 0.213). */
const SERVER_OPTIONS = ['server_session', 'server_always'];

/** The server of an MCP tool `mcp__<server>__<tool>`. */
function mcpServer(tool: string): string | undefined {
  const rest = tool.startsWith('mcp__') ? tool.slice(5) : '';
  const end = rest.indexOf('__');
  return end > 0 ? rest.slice(0, end) : undefined;
}

/** A button's caption: by `canonical`, except an unknown one and the all-tools-of-a-server ones,
 * whose canonical caption would be that of `session` or `always` and whose label names the server. */
export function optionLabel(o: ApprovalOption): string {
  return o.canonical === 'unknown' || SERVER_OPTIONS.includes(o.id) ? o.label : CANONICAL_LABELS[o.canonical];
}

/** What became of an approval after `o` answered it, for its collapsed row. */
export function optionOutcome(o: ApprovalOption, tool: string): string {
  if (o.canonical === 'unknown') return o.label;
  const server = mcpServer(tool);
  if (server && o.id === 'server_session') return `allowed all ${server} tools for this session`;
  if (server && o.id === 'server_always') return `always allowed all ${server} tools in this folder`;
  return CANONICAL_OUTCOMES[o.canonical];
}

export function isDeny(o: ApprovalOption): boolean {
  return o.canonical === 'deny' || o.canonical === 'deny_always';
}

/** Said when a session or a project is deleted: its publications go with it (`hqc_publish`,
 *  SPEC §12). The client does not know whether the hub publishes at all, so it is always said. */
export const UNPUBLISH_SESSION = 'Pages it published stop opening.';
export const UNPUBLISH_PROJECT = 'Pages its sessions published stop opening.';

/** A permission mode's name in the UI (T38). */
export const MODE_LABELS: Record<PermissionMode, string> = { ask: 'Ask', auto: 'Auto', allow_all: 'Allow all' };

/** A room's mode, in its header and in the mode menu over a new room's input. */
export const ROOM_MODE_LABELS: Record<RoomMode, string> = { conversation: 'Conversation', council: 'Council' };

/** What each room mode does, under its name in the mode's menu. */
export const ROOM_MODE_NOTES: Record<RoomMode, string> = {
  conversation: 'Agents answer one at a time, in turn; each sees what was said since its last turn',
  council: "Your message wakes every agent at once; they see the room's history",
};

/** The runtime a session's mode texts are about (SPEC §8.2, §8.6): a mode means something else
 *  in each. Absent or unknown: Claude Code. */
export type ModeRuntime = 'claude_code' | 'codex' | 'acp';

export function modeRuntime(runtime: string | undefined): ModeRuntime {
  return runtime === 'codex' || runtime === 'acp' ? runtime : 'claude_code';
}

/** What a permission mode does in each runtime (T38): `mark` the mode pill's tooltip, `pick` the
 *  tooltip of its button in the switch, `confirm` the one line asked before a switch to it (none
 *  for Ask). Claude Code: Auto is its classifier, Allow all skips it. Codex: the mode is its
 *  approval policy and sandbox, and the worker sees only what Codex asks (SPEC §8.6). An ACP
 *  agent: the mode is one of the agent's own, and hqc sees only what it asks (SPEC §8.2). */
export const MODE_TEXTS: Record<ModeRuntime, Record<PermissionMode, { mark: string; pick: string; confirm?: string }>> = {
  claude_code: {
    ask: { mark: "Tool calls outside the worker's rules are asked about", pick: "Ask before tool calls outside the worker's rules" },
    auto: {
      mark: "Claude Code's classifier decides tool calls; only the worker's deny list stops one",
      pick: "Claude Code's classifier decides tool calls; the worker's deny list is the only limit",
      confirm: "Switch to Auto? Claude Code then runs tool calls without asking, by its classifier; the worker's deny list is the only limit.",
    },
    allow_all: {
      mark: "Claude Code runs every tool call without asking, with no classifier either; only the worker's deny list, the ask rules of Claude Code's settings and its own safety checks limit it",
      pick: "Claude Code runs every tool call without asking, with no classifier either; the worker's deny list, the ask rules of Claude Code's settings and its own safety checks are the only limits",
      confirm:
        "Switch to Allow all? Claude Code then runs every tool call without asking, with no classifier either; the worker's deny list, the ask rules of Claude Code's settings and its own safety checks are the only limits.",
    },
  },
  codex: {
    ask: {
      mark: "Codex works read-only in its sandbox; what it asks beyond that is asked about unless the worker's rules decide",
      pick: "Codex works read-only in its sandbox and asks before anything else outside the worker's rules",
    },
    auto: {
      mark: "Codex edits and runs commands in the workspace without asking, in its sandbox; of what it asks beyond that, the worker's deny list declines, its rules allow, a card asks about the rest",
      pick: "Codex edits and runs commands in the workspace without asking; the worker's rules check only what it asks beyond its sandbox",
      confirm:
        "Switch to Auto? Codex then edits and runs commands in the workspace without asking, in its sandbox; the worker's deny list checks only what it asks to do beyond that.",
    },
    allow_all: {
      mark: "Codex runs everything without asking and without a sandbox; the worker's deny list sees none of it",
      pick: "Codex runs everything without asking and without a sandbox; the worker's deny list sees none of it",
      confirm: "Switch to Allow all? Codex then runs everything without asking and without its sandbox; the worker's deny list sees none of it.",
    },
  },
  acp: {
    ask: {
      mark: "The agent asks before tool calls; the worker's rules answer what they cover, a card asks about the rest",
      pick: "The agent asks before tool calls; the worker's rules answer what they cover, a card asks about the rest",
    },
    auto: {
      mark: "The agent's own auto mode: it decides tool calls itself; hqc sees only what it asks, its own sandbox and settings limit the rest",
      pick: "The agent's own auto mode: it decides tool calls itself; the worker's deny list checks only what it asks",
      confirm:
        "Switch to Auto? The agent then runs in its own auto mode and decides tool calls itself; the worker's deny list checks only what it asks, its own sandbox and settings limit the rest.",
    },
    allow_all: {
      mark: "The agent runs tool calls without asking; hqc sees none of them, only its own sandbox and settings limit it",
      pick: "The agent runs tool calls without asking; the worker's deny list sees none of them",
      confirm:
        "Switch to Allow all? The agent then runs tool calls without asking; the worker's deny list sees none of them, only the agent's own sandbox and settings limit it.",
    },
  },
};

/** The lines asked before a Claude Code session goes to Auto or Allow all. */
export const AUTO_CONFIRM = MODE_TEXTS.claude_code.auto.confirm!;
export const ALLOW_ALL_CONFIRM = MODE_TEXTS.claude_code.allow_all.confirm!;

/** How long an approver has for a request before it comes to the owner (SPEC 0.300). */
export const APPROVER_MINUTES = 5;

/** What the owner is asked first when a session's permission requests are given to `title`. */
export function approverConfirm(title: string): string {
  return `${title} answers this session's permission requests instead of you; what it does not decide in ${APPROVER_MINUTES} minutes comes to you. While it is an approver, its agent restarts with only the tools to decide: hqc_read and hqc_decide`;
}

/** The header of a session that others give their permission requests to. */
export function approverForLabel(n: number): string {
  return n === 1 ? 'Approver for 1 session' : `Approver for ${n} sessions`;
}

/** The approver's name where the session object knows it: its title, else its address; a
 *  deleted session has neither. */
export function approverName(a: { title: string | null; address: string | null }): string {
  return a.title || a.address || 'deleted session';
}

/** The confirmation a switch to `mode` asks first in `runtime`; none for Ask. */
export function modeConfirm(mode: PermissionMode, runtime: ModeRuntime = 'claude_code'): string | undefined {
  return MODE_TEXTS[runtime][mode].confirm;
}

/** The state of a session in its header pill and in the session list. */
export const STATE_LABELS: Record<SessionState, string> = {
  archived: 'Archived',
  locked_vscode: 'In VS Code',
  worker_offline: 'Worker offline',
  waiting: 'Waiting for reply',
  error: 'Error',
  running: 'Running',
  paused: 'Paused',
  queued: 'Queued',
  idle: 'Idle',
  unknown: 'Unknown',
};

/** The subagents a session's agent runs now, shown next to its state; nothing at 0. */
export function agentsLabel(n: number | undefined): string | undefined {
  if (!n || n < 1) return undefined;
  return n === 1 ? '1 agent' : `${n} agents`;
}

/** `system.code` → caption before the text; other codes show the text alone (SPEC §4). */
export const SYSTEM_CODE_LABELS: Record<string, string> = {
  policy_denied: 'Blocked by worker policy',
  session_taken_over: 'Taken over from VS Code',
  session_released: 'Returned to VS Code',
  session_forked: 'Fork',
  ask_cancelled: 'Question cancelled',
  peer_evicted: 'Messages dropped',
  script_call: 'Script call',
};

/** `system.code`s drawn as a warning, with an icon (SPEC §9.3). */
export const SYSTEM_WARNING_CODES = new Set(['session_forked', 'claude_signed_out']);

/** `level` of a worker log line (`system {code: worker_log}`, SPEC §10.2). */
export const LOG_LEVEL_LABELS: Record<string, string> = {
  warn: 'warning',
  error: 'error',
};

/** `tool` of an `approval.request` in a worker's service session: the kind of
 *  `worker.approval.request` (SPEC §10.2); and of the hub's card of a move after the
 *  transcript (SPEC §9.2). Other values are shown as they are. */
export const WORKER_REQUEST_LABELS: Record<string, string> = {
  'workspace.use': 'sessions in a new folder',
  'workspace.create': 'create a workspace',
  'workspace.delete': 'delete a workspace',
  'session.follow': 'move after the transcript',
};

export const CANCEL_LABELS: Record<CancelReason, string> = {
  timeout: 'timed out',
  stopped: 'turn stopped',
  worker_restart: 'worker restarted',
  archived: 'session archived',
  withdrawn: 'withdrawn',
  message: 'you sent a message instead',
  unknown: 'cancelled',
};

/** A count with an English noun: `count(1, 'command')` → `1 command`, `count(2, 'command')` →
 *  `2 commands`; `many` for irregular plurals. */
export function count(n: number, one: string, many = `${one}s`): string {
  return `${n} ${n === 1 ? one : many}`;
}

export function formatDuration(ms: number): string {
  if (ms < 1000) return `${Math.max(0, Math.round(ms))} ms`;
  if (ms < 60_000) return `${Math.round(ms / 1000)} s`;
  return `${Math.floor(ms / 60_000)} min ${Math.round((ms % 60_000) / 1000)} s`;
}

/** What a thinking's line starts with: how long the model thought, at least a second, when that
 *  is known. */
export function thinkingLabel(ms: number | undefined): string {
  if (ms === undefined) return 'Thinking · ';
  return `Thought for ${elapsed(Math.max(1, Math.round(ms / 1000)) * 1000)} · `;
}

/** `13s`, `4m 13s`, `1h 4m 13s`. */
export function elapsed(ms: number): string {
  const s = Math.max(0, Math.floor(ms / 1000));
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  if (h) return `${h}h ${m}m ${s % 60}s`;
  return m ? `${m}m ${s % 60}s` : `${s % 60}s`;
}

/** A running timer: `0:42`, `1:24`, `1:02:03`. */
export function formatTimer(ms: number): string {
  const s = Math.max(0, Math.floor(ms / 1000));
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const ss = String(s % 60).padStart(2, '0');
  return h ? `${h}:${String(m).padStart(2, '0')}:${ss}` : `${m}:${ss}`;
}

/** Time with seconds, for log lines. */
export function formatClock(ts: string): string {
  const d = new Date(ts);
  if (Number.isNaN(d.getTime())) return '';
  return d.toLocaleTimeString('en-US', { hour: '2-digit', minute: '2-digit', second: '2-digit', hourCycle: 'h23' });
}

export function formatTime(ts: string): string {
  const d = new Date(ts);
  if (Number.isNaN(d.getTime())) return '';
  return d.toLocaleTimeString('en-US', { hour: '2-digit', minute: '2-digit', hourCycle: 'h23' });
}

/** Whole days between the local dates of `ts` and `now` (0 — today, 1 — yesterday). */
export function daysAgo(ts: string, now: number): number {
  const d = new Date(ts);
  if (Number.isNaN(d.getTime())) return Infinity;
  const day = (t: Date) => new Date(t.getFullYear(), t.getMonth(), t.getDate()).getTime();
  return Math.round((day(new Date(now)) - day(d)) / 86_400_000);
}

/** A month and a day: `Oct 21`. */
function shortDate(ts: string): string {
  return new Date(ts).toLocaleDateString('en-US', { day: 'numeric', month: 'short' });
}

/** "today at 16:18", "yesterday at 09:05", "Oct 21 at 12:00". */
export function formatDay(ts: string, now: number): string {
  const days = daysAgo(ts, now);
  const at = `at ${formatTime(ts)}`;
  if (days === 0) return `today ${at}`;
  if (days === 1) return `yesterday ${at}`;
  return `${shortDate(ts)} ${at}`;
}

/** How long ago `ts` was, short: "now", "4 min", "16:18", "yesterday", "Oct 21". */
export function formatWhen(ts: string, now: number): string {
  const t = Date.parse(ts);
  if (Number.isNaN(t)) return '';
  const min = Math.floor((now - t) / 60_000);
  if (min < 1) return 'now';
  if (min < 60) return `${min} min`;
  const days = daysAgo(ts, now);
  if (days === 0) return formatTime(ts);
  if (days === 1) return 'yesterday';
  return shortDate(ts);
}

/** How long ago, for a session's card: "just now", "4 min ago", "2 h ago", "3 d ago", then
 *  the date ("Oct 21"). */
export function formatAge(ts: string, now: number): string {
  const t = Date.parse(ts);
  if (Number.isNaN(t)) return '';
  const min = Math.floor((now - t) / 60_000);
  if (min < 1) return 'just now';
  if (min < 60) return `${min} min ago`;
  if (min < 24 * 60) return `${Math.floor(min / 60)} h ago`;
  if (min < 30 * 24 * 60) return `${Math.floor(min / (24 * 60))} d ago`;
  return shortDate(ts);
}

/** Token counts: `555`, `14.4k`, `1.2M`, `8.7B`. The unit steps up where the count would round to
 *  1000 of the smaller one: 999,500 is `1M`, not `1000k`. */
export function formatTokens(n: number): string {
  if (n < 1000) return String(n);
  const [v, unit] =
    n < 999_500 ? [n / 1000, 'k'] : n < 999_500_000 ? [n / 1_000_000, 'M'] : [n / 1_000_000_000, 'B'];
  return `${v.toFixed(v < 10 ? 1 : 0).replace(/\.0$/, '')}${unit}`;
}

/** A retried API request (SPEC 0.179): `Retrying 3/10 (529), next in 8 s`, `(no response)`
 *  when the failed attempt got none; without the delay when the next attempt goes at once. A wait
 *  for a limit, which can take hours, says so instead of the count: `Usage limit, waiting · resets
 *  18:00`, or, when nobody said when it resets, `Rate limit (429), next try in 2 min 37 s`. Both
 *  are short enough for a phone's row. */
export function retryLabel(r: ApiRetry): string {
  if (r.resets_at) return `Usage limit, waiting · resets ${resetsLabel(r.resets_at)}`;
  if (r.error_status === 429 && r.retry_delay_ms > 0) {
    return `Rate limit (429), next try in ${formatDuration(Math.ceil(r.retry_delay_ms / 1000) * 1000)}`;
  }
  const why = r.error_status ?? 'no response';
  const next = r.retry_delay_ms > 0 ? `, next in ${Math.ceil(r.retry_delay_ms / 1000)} s` : '';
  return `Retrying ${r.attempt}/${r.max_retries} (${why})${next}`;
}

/** What the agent waits on or writes, in the main agent's row instead of "Working" (SPEC §17.1). */
export function activityLabel(a: Activity): string {
  switch (a.kind) {
    case 'retrying':
      return retryLabel(a);
    case 'compacting':
      return 'Compacting the conversation…';
    case 'thinking':
    case 'writing': {
      const what =
        a.kind === 'thinking' ? 'Thinking' : `Writing ${a.tool === 'Bash' ? 'a command' : a.tool === 'Write' ? 'a file' : toolLabel(a.tool)}`;
      // Two decimals from 1k up: the count runs up (`useRunUp`), and whole thousands would
      // hold still for seconds. 0: before the first estimate.
      const n = a.estimated_tokens;
      return n ? `${what} · ${n < 1000 ? n : `${(n / 1000).toFixed(2)}k`} tokens` : what;
    }
  }
}

/** After "Context compacted" (SPEC 0.179): ` · auto · 153k tokens freed`; what the runtime did
 *  not say is left out. */
export function compactionNote(p: SystemNote): string {
  const parts: string[] = [];
  if (p.trigger) parts.push(p.trigger);
  if (p.pre_tokens !== undefined && p.post_tokens !== undefined) {
    parts.push(`${formatTokens(p.pre_tokens - p.post_tokens)} tokens freed`);
  }
  return parts.map((x) => ` · ${x}`).join('');
}

/** Cost in dollars: `$0.07` (from a cent up; below it three digits), `precise`: three, as under
 *  an answer (`$0.073`); from $100 up whole dollars either way (`$3325`). */
export function formatCost(usd: number, precise = false): string {
  // By the rounded text, so that $99.996 is `$100`, not `$100.00`.
  const text = usd.toFixed(precise || usd < 0.01 ? 3 : 2);
  return `$${Number(text) >= 100 ? Math.round(usd) : text}`;
}

/** The header's spending item (SPEC 0.229): `$2.25 · 3.4M tokens this session`, with only
 *  the one of the two that is known; `this room` for a room. `short`, on a phone (SPEC 0.277):
 *  `$2.25 · 3.4M`, no last words, and the tokens after a cost without the word, as a subagent's
 *  there (0.205); alone they keep it. */
export function spendLabel(cost: number | undefined, tokens: number | undefined, as: 'session' | 'room' | 'short'): string {
  const word = as !== 'short' || cost === undefined ? ' tokens' : '';
  const parts = [cost !== undefined && formatCost(cost), tokens !== undefined && `${formatTokens(tokens)}${word}`];
  const spend = parts.filter(Boolean).join(' · ');
  return as === 'short' ? spend : `${spend} this ${as}`;
}

const MODEL_ID = /^claude-([a-z]+)-(\d+)(?:-(\d+))?(?:-\d{8})?$/;

/** `claude-opus-5-5` → `Opus 5.5`, an alias `fable` → `Fable`; other names as they are. */
export function modelName(model: string): string {
  const m = MODEL_ID.exec(model);
  if (!m) return /^[a-z]+$/.test(model) ? model[0].toUpperCase() + model.slice(1) : model;
  const family = m[1][0].toUpperCase() + m[1].slice(1);
  return `${family} ${m[2]}${m[3] ? `.${m[3]}` : ''}`;
}

/** The model the header names: the one the last turn used (`used`), unless the session was
 *  switched to another one since (`chosen`, an alias or a full name), which shows at once. */
export function shownModel(chosen: string | undefined, used: string | undefined): string | undefined {
  if (!chosen || !used) return chosen ?? used;
  return used === chosen || MODEL_ID.exec(used)?.[1] === chosen ? used : chosen;
}

/** First line, cut to `max` characters, for collapsed previews. */
export function oneLine(s: string, max = 80): string {
  const line = s.replace(/\s+/g, ' ').trim();
  return line.length > max ? `${line.slice(0, max - 1)}…` : line;
}

/** A path with the home folder as `~`: `/Users/me/work/hqc` → `~/work/hqc`. */
/** The path of a session row (T49): without `~/work/`; elsewhere in the home it keeps `~`. */
export function shortPath(p: string): string {
  return homePath(p).replace(/^~\/work\//, '');
}

export function homePath(p: string): string {
  return p.replace(/^\/(?:Users|home)\/[^/]+(?=\/|$)/, '~');
}

/** Why Auto is off on a session on a model provider (#194): the worker would run Ask. */
export const AUTO_NEEDS_ANTHROPIC =
  "Auto does not work on a model provider: its safety check runs on Anthropic's servers. Use Ask or Allow all, or a Claude model";
