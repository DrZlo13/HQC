// Event and frame schema (SPEC §3 Event, §4, §5, §6), mirrored from crates/hqc-proto.
// The contract is crates/hqc-proto/examples/wire/*.json; tests/proto.test.ts parses all of it.
//
// Tolerance rules (SPEC §4): unknown payload fields are ignored, an event of unknown `type`
// parses as `UnknownEvent`, an unknown enum value inside an event reads as "unknown".
// An event of a known `type` with a wrong payload is an error (`ProtoError`).
// Worker <-> hub frames are strict (SPEC §5.2): unknown frame `type` is an error.

export class ProtoError extends Error {
  constructor(message: string) {
    super(message);
    this.name = 'ProtoError';
  }
}

export type Uuid = string;
export type Unknown = 'unknown';

// ---- enums ----------------------------------------------------------------------------

export const SESSION_STATES = [
  'archived',
  'locked_vscode',
  'worker_offline',
  'waiting',
  'error',
  'running',
  'paused',
  'queued',
  'idle',
] as const;
export type SessionState = (typeof SESSION_STATES)[number] | Unknown;

export const CANONICALS = ['once', 'session', 'always', 'deny', 'deny_always'] as const;
export type ApprovalCanonical = (typeof CANONICALS)[number] | Unknown;

export const GRANT_PLACES = ['session', 'local_settings'] as const;
export type GrantPlace = (typeof GRANT_PLACES)[number] | Unknown;
export const POLICY_HINTS = ['allow', 'deny'] as const;
export type PolicyHint = (typeof POLICY_HINTS)[number] | Unknown;

export const CANCEL_REASONS = ['timeout', 'stopped', 'worker_restart', 'archived', 'withdrawn', 'message'] as const;
export type CancelReason = (typeof CANCEL_REASONS)[number] | Unknown;

/** What the person did with an MCP server's request (`clarify.response.action`, since 0.180);
 *  since 0.382 `decline` also on the agent's own question. */
export const CLARIFY_ACTIONS = ['accept', 'decline'] as const;
export type ClarifyAction = (typeof CLARIFY_ACTIONS)[number] | Unknown;

/** `reaction`: another session's reaction to a message this one sent it (SPEC 0.311). */
export const PEER_MODES = ['send', 'ask', 'reaction'] as const;
export type PeerMode = (typeof PEER_MODES)[number] | Unknown;

/** `site`: the archive of a page or a file an agent publishes with `hqc_publish` (SPEC 0.209). */
export const ARTIFACT_KINDS = ['file', 'image', 'diff', 'html', 'text', 'site'] as const;
export type ArtifactKind = (typeof ARTIFACT_KINDS)[number] | Unknown;

/** `withdrawn` (SPEC 0.219): the owner took the message back before the agent took it; no client
 *  shows it. */
export const DELIVERIES = ['pending', 'delivered', 'failed', 'withdrawn'] as const;
export type Delivery = (typeof DELIVERIES)[number];

export const PROCESS_STATES = ['stopped', 'starting', 'running', 'stopping'] as const;
export type ProcessState = (typeof PROCESS_STATES)[number];

export const LOCKED_BY = ['none', 'hqc', 'vscode'] as const;
export type LockedBy = (typeof LOCKED_BY)[number];

export const START_MODES = ['new', 'resume'] as const;

/** A session's permission mode (T38), from the lowest: ask the worker owner, Claude Code's
 *  classifier decides, or (since SPEC 0.129) Claude Code runs every call without asking. */
export const PERMISSION_MODES = ['ask', 'auto', 'allow_all'] as const;
export type PermissionMode = (typeof PERMISSION_MODES)[number];
/** The app's base palette (T49): three dark ones and their light counterparts. */
export const THEME_NAMES = ['warm', 'graphite', 'contrast', 'warm_light', 'graphite_light', 'contrast_light'] as const;
export type Theme = (typeof THEME_NAMES)[number];
/** The client's look (SPEC §3 User): everything dense, or the roomy default. */
export const LOOK_NAMES = ['compact', 'spacious'] as const;
export type LookName = (typeof LOOK_NAMES)[number];
/** How the feed draws the agent's thinking (SPEC §3 User): each on a line of its own, folded
 *  into the run of tool calls it comes in, or not at all (since 0.392). */
export const FEED_THINKING_NAMES = ['separate', 'folded', 'hidden'] as const;
export type FeedThinking = (typeof FEED_THINKING_NAMES)[number];
/** The project bar's order (SPEC §3 User): the user's own, by name, or by the user's last input to a session of the project. */
export const PROJECT_SORT_NAMES = ['custom', 'name', 'recent'] as const;
export type ProjectSort = (typeof PROJECT_SORT_NAMES)[number];
/** A project's color (T49); `theme.ts` maps it to its hex value. */
export const PROJECT_COLOR_NAMES = ['teal', 'plum', 'blue', 'rose', 'moss', 'coral', 'cyan', 'slate'] as const;
export type ProjectColor = (typeof PROJECT_COLOR_NAMES)[number];
export type StartMode = (typeof START_MODES)[number];

// ---- event envelope -------------------------------------------------------------------

export type Author =
  | { kind: 'user'; id: Uuid }
  | { kind: 'agent'; id: Uuid }
  | { kind: 'system' };

export interface Chain {
  chain_id: Uuid;
  depth: number;
  hops: number;
}

export interface EventBase {
  session_id: Uuid;
  event_id: Uuid;
  /** Assigned by the hub; absent only on `agent.delta`, `subagents.live` and `schedules.live` (SPEC §5.2, §6). */
  seq?: number;
  ts: string;
  author: Author;
  chain?: Chain;
  client_op_id?: string;
  delivery?: Delivery;
  delivered_at?: string;
  /** On the final `agent.message` that answered an `hqc_ask`: when the asking worker
   *  acknowledged the reply (SPEC §6, T51); absent until then. */
  reply_delivered_at?: string;
}

// ---- payloads (SPEC §4) ---------------------------------------------------------------

/** One entry of the owner's list of reactions (SPEC 0.306): an emoji that may stand on a piece of
 *  the agent's text, what it means to the agent, and whether it goes without a turn. */
export interface ReactionOption {
  emoji: string;
  meaning: string;
  quiet: boolean;
}

/** The owner's reaction to a piece of an agent's text (SPEC 0.303), sent with the input and
 *  stored in the `user.message` payload; the message's text is the quote of `quote`, the `emoji`
 *  and its `meaning`. The hub sets `meaning` and `quiet` from the owner's list when it stores the
 *  reaction; a reaction stored before SPEC 0.306 has none (`''`, `false`). */
export interface Reaction {
  emoji: string;
  meaning: string;
  quiet: boolean;
  /** The `seq` of the event the piece is in: any event of the feed. */
  seq: number;
  /** The file of the event `seq` whose text the piece is in; absent: the event's own text. */
  artifact_id?: string;
  /** The selected text, as Quote takes it. */
  quote: string;
  /** The letters and digits (`quoteKey`'s alphabet) in that text before the piece. */
  at: number;
  /** The letters and digits of the piece, counted as `at` is (so a formula in it is not). */
  len: number;
}

/** One entry of the user's list of agent reactions (SPEC 0.311): an emoji an agent may put on a
 *  message of the owner or of another session with `hqc_react`, and what it means. */
export interface AgentReactionOption {
  emoji: string;
  meaning: string;
}

/** What a `peer.message` of mode `reaction` carries (SPEC 0.311): the sender's reaction to a piece
 *  of a message this session sent it; no `emoji` when the sender took it back. */
export interface PeerReaction {
  emoji?: string;
  meaning?: string;
  /** The piece, at most 100 characters. */
  quote: string;
}

/** The session's agent reacted to a piece of a message of the owner or of another session in this
 *  session (`hqc_react`, SPEC 0.311). The latest one for the same `seq`, `at` and `len` counts; one
 *  without `emoji` takes the reaction back. */
export interface AgentReaction {
  /** The `seq` of the `user.message` or `peer.message`. */
  seq: number;
  /** As `Reaction.at` and `.len`; 0 and the message's count for the whole message. */
  at: number;
  len: number;
  /** The piece as the agent quoted it; absent for the whole message. */
  quote?: string;
  emoji?: string;
  /** The meaning of `emoji` in the list when the agent reacted. */
  meaning?: string;
  from_session_id: Uuid;
  from?: string;
}

export interface UserMessage {
  text: string;
  artifact_ids: Uuid[];
  /** The hub cron sent it for this schedule, on the owner's behalf (SPEC §16). */
  schedule_id?: Uuid;
  /** The hub sent it for the session's trigger, on the owner's behalf (SPEC §16, since 0.354): a
   *  run's `/clear`, its message or the reminder to save the memory. */
  trigger_id?: Uuid;
  /** Set by the hub: the agent's text or, since SPEC 0.208, its thinking was being written when
   *  it came, so it stands under that text (SPEC §6, since 0.108). Absent = false. */
  during_text?: boolean;
  /** The runtime took it into the turn already running (SPEC §17.2); the hub sets it on
   *  delivery. */
  joined?: boolean;
  /** The runtime wrote it into the agent's history without a turn, at the owner's Stop
   *  (SPEC 0.231) or as an owner's reaction set to go without a turn (SPEC 0.303, 0.306); the hub
   *  sets it on delivery. */
  quiet?: boolean;
  /** The user typed it in the input route (SPEC 0.219): the only kind of message that can be
   *  taken back or sent now; the hub's own notes and a schedule's runs do not have it. */
  human?: boolean;
  /** Since SPEC 0.221, with `joined` or `quiet`: the `seq` of the last event that is no input, stored before
   *  the hub took the runtime's ack: where the agent took the message (SPEC §6). Absent on a message
   *  joined before. */
  joined_after?: number;
  /** The text is a reaction to a piece of an agent's text (SPEC 0.303); absent on any other
   *  message, and when the field is not one this build knows. */
  reaction?: Reaction;
  /** The owner asked for it after the turn that runs: the agent gets it as a turn of its own
   *  once that turn is over (SPEC §17.2). Absent = false. */
  after_turn?: boolean;
}
export interface AgentDelta {
  text: string;
  /** Since 0.161: the runtime abandoned the attempt that wrote the text so far, which the client
   *  drops, and the thinking being written with it; `text` is empty. Absent = false. */
  reset?: boolean;
  /** A piece of the agent's thinking being written, not of its answer (SPEC §4, since 0.208).
   *  Absent = false. */
  thinking?: boolean;
}
/** One subagent the agent runs now (SPEC §4, since 0.101), or (since 0.127) one background
 *  shell command of the agent, with only `task_id`, `description`, `duration_ms`, `call_id`,
 *  `kind`, `stoppable` and (since 0.362) `long_run_notes`; since 0.415 also a Workflow, with its
 *  `workflow`. */
export interface LiveSubagent {
  task_id: string;
  /** Its task. */
  description: string;
  /** What it does now; absent before any progress. */
  activity?: string;
  total_tokens?: number;
  tool_uses?: number;
  /** How long it had run when the list was sent. */
  duration_ms: number;
  /** `call_id` of the `tool.call` that started it (since 0.135); absent before the runtime
   *  names it. */
  call_id?: string;
  /** A subagent or a background command (since 0.141), a Monitor watcher, a wakeup or a cron
   *  job (since 0.169); absent from an older worker. */
  kind?: LiveKind;
  /** Since 0.161: it can be stopped alone (`POST .../tasks/{task_id}/stop`), a subagent's row,
   *  a command's and (since 0.169) a Monitor's; absent from an older worker. */
  stoppable?: boolean;
  /** Since 0.362: whether the worker tells the agent when the task runs long, `false` once the
   *  owner turned that off for it (`POST .../tasks/{task_id}/long_run_notes`); absent on a row
   *  the worker sends no such notes about and from an older worker. */
  long_run_notes?: boolean;
  /** On a `wakeup` or `cron` row (since 0.169): milliseconds until it fires when the list was
   *  sent, 0 once due; absent on a cron job whose next fire is not known. */
  due_in_ms?: number;
  /** Its request to the model API failed and will be retried (since SPEC 0.179). */
  retry?: ApiRetry;
  /** On a `workflow` row (since 0.415): its phases and agents; absent before the runtime said
   *  any, or when they are too large for a message. */
  workflow?: WorkflowProgress;
}
/** Where a Workflow is (since 0.415): the titles of its phases and its agents so far. */
export interface WorkflowProgress {
  phases: string[];
  agents: WorkflowAgent[];
}
/** `stopped`: the end of the run cut it off. */
export const WORKFLOW_AGENT_STATES = ['queued', 'running', 'done', 'failed', 'stopped'] as const;
export type WorkflowAgentState = (typeof WORKFLOW_AGENT_STATES)[number];
export interface WorkflowAgent {
  label: string;
  /** The index of its phase in `phases`; absent: it is in none. */
  phase?: number;
  state: WorkflowAgentState | Unknown;
  /** What it does now; only while it runs. */
  activity?: string;
  /** Why it failed. */
  error?: string;
  total_tokens?: number;
  tool_uses?: number;
  /** From the start of the Workflow to its own; absent while it is queued. */
  start_ms?: number;
  /** How long it ran, or had run when this was sent; absent while it is queued. */
  duration_ms?: number;
}
/** `monitor` (a watcher, a command to the client), `wakeup` and `cron` (what the agent armed)
 *  since 0.169, `workflow` since 0.415. */
export const LIVE_KINDS = ['agent', 'command', 'monitor', 'wakeup', 'cron', 'workflow'] as const;
export type LiveKind = (typeof LIVE_KINDS)[number];
/** A request to the model API that failed and will be retried (SPEC 0.179). */
export interface ApiRetry {
  attempt: number;
  max_retries: number;
  /** How long the runtime waits before the next attempt. */
  retry_delay_ms: number;
  /** The HTTP status of the failed attempt; absent: it got no response. */
  error_status?: number;
  /** When the usage limit that refused the attempt resets, Unix seconds; absent: not told. */
  resets_at?: number;
}
/** What the agent waits on now, shown in the main agent's row instead of "Working"
 *  (`activity` of the session and its summary, SPEC 0.179, §17.1). */
export type Activity =
  | ({ kind: 'retrying' } & ApiRetry)
  | { kind: 'compacting' }
  | { kind: 'thinking'; estimated_tokens: number }
  | { kind: 'writing'; tool: string; estimated_tokens: number };
/** The whole list: the subagents in the order they started, then (since 0.127) the agent's
 *  background commands, and (since 0.169) its watchers, wakeup and cron jobs; empty: none.
 *  Transport only. */
export interface SubagentsLive {
  agents: LiveSubagent[];
}
/** One enabled schedule of the session (SPEC §16) with a next run (since 0.169). */
export interface LiveSchedule {
  schedule_id: Uuid;
  message: string;
  /** Milliseconds until its next run when the list was sent, 0 when due. */
  due_in_ms: number;
  /** The pattern of a recurring schedule, or the time of a one-off. */
  cron?: string;
  at?: string;
  timezone: string;
}
/** The session's schedules, the next one first; empty: none. Transport only. */
export interface SchedulesLive {
  schedules: LiveSchedule[];
}

/** How a live card stands (SPEC 0.313): `live` while its script runs; `done` (exit 0),
 *  `stopped` (■, an archive, a replacement), `failed` (another code or a signal), `lost` (it died
 *  with the worker). */
export const CARD_STATES = ['live', 'done', 'stopped', 'failed', 'lost'] as const;
export type CardState = (typeof CARD_STATES)[number] | Unknown;
/** A live card's values by key: the last one the script set for each. */
export type CardValues = Record<string, unknown>;
/** A live card started (SPEC 0.313): the page `artifact_id` (an `html` artifact) its script keeps
 *  up to date; the feed shows the card at this place. */
export interface CardStarted {
  card_id: Uuid;
  /** The `hqc_card` call. */
  request_id: string;
  title: string;
  command: string;
  artifact_id: Uuid;
  /** The worker's start the script runs under. */
  boot_id: Uuid;
}
/** A live card ended (SPEC 0.313) with its last values; `code` or `signal` of a script that
 *  failed, `error_tail` the last of its stderr. */
export interface CardEnded {
  card_id: Uuid;
  state: CardState;
  code?: number;
  signal?: string;
  error_tail: string;
  values: CardValues;
  artifact_id: Uuid;
}
/** The values of a live card, worker to hub (SPEC 0.313). Transport only, never sent to a
 *  client: the hub sends it on as the `card.state` frame. */
export interface CardStateChange {
  card_id: Uuid;
  values: CardValues;
  full: boolean;
  error_tail?: string;
}
/** A live card of the `cards` frame (SPEC 0.313): its values now; its page is the `html`
 *  artifact `artifact_id`, opened by a signed link of the client's own. */
export interface LiveCard {
  card_id: Uuid;
  session_id: Uuid;
  title: string;
  artifact_id: Uuid;
  values: CardValues;
  started_at: string;
}
/** The hub's card of an agent's `hqc_card` (SPEC 0.313): the card asked for and the live card
 *  of the session it stops once it runs, with that one's title. */
export interface CardAsk {
  title: string;
  command: string;
  replaces?: Uuid;
  replaces_title?: string;
}
/** The hub's card of an agent's `hqc_api` change (SPEC 0.314): the call it asks to make; the body,
 *  if any, is in the request's `args_preview`. */
export interface ApiAsk {
  method: string;
  /** The path and the query. */
  path: string;
}
/** Output tokens per second of the agent and its subagents. Transport only: the hub keeps it
 *  as the session's `output_per_s`. */
export interface TokensRate {
  output_per_s: number;
}
export interface AgentMessage {
  text: string;
  final: boolean;
  in_reply_to?: Uuid;
  /** A reply the runtime wrote itself instead of the model (an API error, "Credit balance is
   *  too low"; since SPEC 0.67): a service line of the feed, not the agent's text. Absent =
   *  false. */
  runtime?: boolean;
  /** An interrupt cut the reply off before the runtime finished it (Stop, "No" to a permission
   *  request; since SPEC 0.161): shown muted and marked. Absent = false. */
  interrupted?: boolean;
  /** The runtime's reply to a model refusal (`stop_reason: "refusal"`; since SPEC 0.168): the
   *  feed offers another model under it. Absent = false. */
  refusal?: boolean;
  /** The turn this ends was an approver's, deciding a request of another session (SPEC 0.300):
   *  not a message for the owner. Absent = false. */
  approval_turn?: boolean;
}
export interface AgentThinking {
  text: string;
  /** How long the model thought; absent when the runtime gave no time. */
  duration_ms?: number;
}
export interface ToolCall {
  call_id: string;
  tool: string;
  args_preview: string;
}
export interface ToolResult {
  call_id: string;
  result_preview: string;
  error: boolean;
  error_text?: string;
  duration_ms?: number;
  /** A diff, or the whole text of a result longer than `result_preview` (since SPEC 0.180). */
  artifact_id?: Uuid;
  /** The result's images, in order (since SPEC 0.180); empty when none. */
  artifact_ids: Uuid[];
  /** The change to the file of an Edit, a MultiEdit or a Write (since 0.411). */
  patch?: Patch;
}
export interface Patch {
  /** Lines of the whole change, also those `hunks` leave out. */
  added: number;
  removed: number;
  /** None for a new file, and none when the first change is past the cut. */
  hunks: PatchHunk[];
  /** `hunks` end before the change does. */
  cut?: boolean;
}
export interface PatchHunk {
  /** The number of the hunk's first line in the file before the change, and after it. */
  old_start: number;
  new_start: number;
  /** Lines of a unified diff: ` `, `-`, `+` or `\` before each. */
  lines: string[];
}
export interface ApprovalOption {
  id: string;
  label: string;
  canonical: ApprovalCanonical;
  /** What the option grants beyond this call (since SPEC 0.207). */
  grant?: OptionGrant;
}
/** Where a standing allowance is kept, the rules it holds (Claude Code's `toolName` or
 *  `toolName(ruleContent)`), and whether the exact call is allowed too. */
export interface OptionGrant {
  place: GrantPlace;
  rules: string[];
  exact: boolean;
}
export interface ApprovalRequest {
  request_id: string;
  /** The `tool.call` the request is for (Claude Code, since SPEC 0.411). */
  call_id?: string;
  tool: string;
  description: string;
  /** The call's arguments, as `tool.call.args_preview` (since SPEC 0.207). */
  args_preview?: string;
  options: ApprovalOption[];
  expires_at?: string;
  /** A rule of the worker's `[permissions]` matches the call (SPEC §8.1, §14). */
  policy_hint?: PolicyHint;
  /** hqc rules the worker suggests for "Allow in this folder" (T48), one per part. */
  rule_suggestions?: RuleSuggestion[];
  /** The hub's card of an agent's `hqc_secret` (SPEC 0.147): what it asks for. */
  secret?: SecretAsked;
  /** The hub's card of an agent's `hqc_card` (SPEC 0.313): the live card it runs. */
  card?: CardAsk;
  /** The hub's card of an agent's `hqc_api` (SPEC 0.314): the call it asks to make. */
  api?: ApiAsk;
  /** Why the runtime asks (since 0.180). */
  reason?: string;
  /** The runtime's name of the tool (since 0.180). */
  display_name?: string;
  /** Only a person may answer it: no rule, no `auto_approve` (since 0.180). Absent = false. */
  human_only?: boolean;
  /** The subagent whose call it is (since 0.181); absent for the agent itself. */
  subagent?: RequestSubagent;
  /** Written by the hub (SPEC 0.300): the request is given to another session of the owner, the
   *  session's approver, and is not the owner's until it is handed over. */
  approver?: ApproverRef;
  /** Written by the hub (SPEC 0.300): the approver could not be asked, so the request is the
   *  owner's from the start. */
  handover?: RequestHandover;
}
/** The session that decides a session's permission requests: its id and address
 *  `<project-slug>/<session-slug>` (SPEC 0.300). */
export interface ApproverRef {
  session_id: Uuid;
  address: string;
}
/** Why a request that was with an approver is the owner's now (SPEC 0.300): the approver sent
 *  it back (`declined`, with its note), did not answer in 5 minutes (`timeout`), could not be
 *  asked or was lost (`unavailable`), or the owner changed the session's mode or approver. */
export const HANDOVER_WHYS = ['declined', 'timeout', 'unavailable', 'mode_changed'] as const;
export type HandoverWhy = (typeof HANDOVER_WHYS)[number] | Unknown;
export interface RequestHandover {
  why: HandoverWhy;
  approver: ApproverRef;
}
/** The request an approver had is the owner's now (SPEC 0.300): `request` is the card's
 *  `approval.request` fields, which the card is built from. */
export interface ApprovalHandover {
  request_id: string;
  why: HandoverWhy;
  /** What the approver told the owner when it sent the request back. */
  note?: string;
  approver: ApproverRef;
  request: ApprovalRequest;
}
/** The secret an `hqc_secret` card asks for: its name and kind are the agent's, fixed. */
export interface SecretAsked {
  name: string;
  kind: 'secret' | 'ssh_key';
  /** The Vaultwarden entry the agent proposes; only where the worker reads Vaultwarden. The
   *  owner confirms or changes it on the card. */
  vault?: string;
  /** The field of that entry the agent proposes, when it is not the password; only where the
   *  worker also reads fields. */
  vault_field?: string;
  /** The worker reads Vaultwarden and fields of an entry: the card offers the vault also without
   *  a proposed entry, and the "Field" box is shown only with it (an older worker would ignore
   *  a field and give the password). */
  reads_vault?: boolean;
}
/** The subagent that asks: its `task_id`, as `subagents.live` names it, and its task. */
export interface RequestSubagent {
  task_id: string;
  description: string;
}
/** A simple part of a command and the hqc rule suggested for it (none: no pattern). */
export interface RuleSuggestion {
  part: string;
  rule?: string;
}
export interface ApprovalResponse {
  request_id: string;
  option_id: string;
  by: string;
  /** The user's text instead of the call, with a deny option (SPEC §10.1). */
  message?: string;
  /** With `by: "approver"` (SPEC 0.300): the session that answered. */
  approver?: ApproverRef;
  /** An approver's deny without text: the turn was stopped (SPEC 0.300). */
  stopped?: boolean;
}
export interface RequestCancel {
  request_id: string;
  reason: CancelReason;
}
export interface ClarifyQuestion {
  id: string;
  text: string;
  /** A short caption of the question (Claude Code's `header`). */
  header?: string;
  options?: string[];
  /** A description per option, in the order of `options`; "" where an option has none. */
  option_descriptions?: string[];
  /** A mockup per option (Claude Code's `preview`), by the rule of `option_descriptions`;
   *  shown as plain text, never rendered. */
  option_previews?: string[];
  multi?: boolean;
  /** A field an MCP server's form requires (since 0.180). */
  required?: boolean;
  /** What the free-text answer of an MCP server's form field must read as (since 0.180);
   *  absent for text, a boolean, an enum, and a kind this client does not know. */
  input?: AnswerInput;
}
export const ANSWER_INPUTS = ['integer', 'number'] as const;
export type AnswerInput = (typeof ANSWER_INPUTS)[number];
export interface ClarifyRequest {
  request_id: string;
  questions: ClarifyQuestion[];
  /** The MCP server that asks (since 0.180); absent: the agent asks. */
  server?: string;
  /** The server's text above the questions. */
  message?: string;
  /** The page the server sends the person to, with no questions. */
  url?: string;
  /** As in `approval.request` (since 0.181). */
  subagent?: RequestSubagent;
}
export type ClarifyAnswer = string | string[];
export interface ClarifyResponse {
  request_id: string;
  answers: Record<string, ClarifyAnswer>;
  /** `accept` only for an MCP server's request (since 0.180). */
  action?: ClarifyAction;
}
export interface Attachment {
  artifact_id: Uuid;
  kind: ArtifactKind;
  name: string;
  caption?: string;
}
export interface PeerMessage {
  from_session_id: Uuid;
  /** The sender's address `<project-slug>/<session-slug>` (since SPEC 0.34). */
  from?: string;
  text: string;
  mode: PeerMode;
  request_id?: string;
  /** The files the sender handed over (since SPEC 0.46, T41); empty when it had none. */
  artifact_ids: Uuid[];
  /** As `UserMessage.during_text`. */
  during_text?: boolean;
  /** As `UserMessage.joined`: set on a `send` and on a room's input (SPEC §17.2). */
  joined?: boolean;
  /** As `UserMessage.joined_after`. */
  joined_after?: number;
  /** As `UserMessage.quiet` (SPEC 0.231). */
  quiet?: boolean;
  /** The hub's request to this session, an approver, to decide a request of the session in
   *  `from_session_id` (SPEC 0.300): not a message for the owner. */
  approval?: { session_id: Uuid; request_id: string };
  /** The `request_id` of the ask this send answered while the ask's question joined the target's
   *  running turn (SPEC 0.302): the reply of that ask shows it, the feed leaves it out. */
  reply_to_ask?: string;
  /** Only for `mode: reaction` (SPEC 0.311). */
  reaction?: PeerReaction;
}
export const TASK_STATUSES = ['pending', 'in_progress', 'completed'] as const;
/** How far a task of the agent's task list is (SPEC §4, since 0.223). */
export type TaskStatus = (typeof TASK_STATUSES)[number] | Unknown;
/** One task of the agent's task list. */
export interface AgentTask {
  subject: string;
  status: TaskStatus;
  /** What the agent is doing while the task is in progress, as the runtime names it. */
  active_form?: string;
}
/** The agent's task list after a change, the whole list; empty: none (SPEC §4, since 0.223).
 *  Stored, but never a feed item: the latest one is the list (`Timeline.tasks`). */
export interface Tasks {
  items: AgentTask[];
}
export interface CostTokens {
  input: number;
  output: number;
  cache_read: number;
  cache_write: number;
}
export interface Usage {
  input_tokens: number;
  output_tokens: number;
  cache_read?: number;
  cache_write?: number;
  /** This turn's cost. */
  cost_usd?: number;
  /** The tokens behind `cost_usd`, where they are not this turn's own: what the runtime's
   *  counts grew by over the span of the cost, background subagents included (SPEC 0.285). */
  cost_tokens?: CostTokens;
  /** The runtime's running total of the whole session after this turn (T27). */
  session_cost_usd?: number;
  /** The runtime's running token total of the whole session after this turn: input, output,
   *  cache reads and cache writes (SPEC 0.229). */
  session_tokens?: number;
  model?: string;
  /** Tokens the main agent's context holds after this turn (SPEC §4, 0.222). */
  context_tokens?: number;
  /** Tokens it may hold before the runtime compacts it by itself. */
  context_limit?: number;
  /** Seconds the runtime's prompt cache of the session lives after the turn. */
  cache_ttl_s?: number;
}
export interface Status {
  state: SessionState;
  detail?: string;
  /** On the `idle` that ends a turn: the turn's input, as on `agent.message` (SPEC §4). */
  in_reply_to?: Uuid;
}
export interface SystemNote {
  text: string;
  code: string;
  /** `warn` | `error` for `code: worker_log`, a log line of the worker (SPEC §10.2). */
  level?: string;
  /** For `code: task_notification` (since 0.135): `call_id` of the `tool.call` that started
   *  the task, how it ended as the runtime says it (`completed`, `failed`, `stopped`), and the
   *  runtime's id of the task (a subagent's `agentId`). */
  call_id?: string;
  status?: string;
  task_id?: string;
  /** For `code: context_compacted` when the runtime said (SPEC 0.179): `auto` | `manual`,
   *  and the context's tokens before and after. */
  trigger?: string;
  pre_tokens?: number;
  post_tokens?: number;
  /** For `code: model_not_switched` (SPEC 0.179): the model the runtime kept. */
  model?: string;
  /** For `code: task_notification` (since 0.181): what the task spent, when the runtime says. */
  usage?: TaskUsage;
  /** For `code: task_notification` of a Workflow (since 0.415): its last state, absent when it
   *  is too large for a message. */
  workflow?: WorkflowProgress;
  /** For `code: goal` (SPEC 0.218): the goal of the session and where its check stands. */
  goal?: GoalNote;
  /** For `code: secret_shared` (SPEC 0.346): a secret the agent made for the owner;
   *  the value is not in the event. */
  shared_secret?: SharedSecretNote;
  /** Only with `mcp_not_connected` and `mcp_server_status` (SPEC 0.416): the MCP servers the
   *  line speaks of. */
  mcp_servers?: McpServerStatus[];
}
/** A server's name and the status the runtime gives it (Claude Code: `connected`, `failed`,
 *  `needs-auth`, `pending`, `disabled`). */
export interface McpServerStatus {
  name: string;
  status: string;
}
export interface SharedSecretNote {
  secret_id: Uuid;
  name: string;
  purpose: string;
}
/** Where a `/goal` stands (SPEC 0.218): set; checked and not met yet (the agent goes on); met;
 *  given up (`failed`); cleared. */
export const GOAL_STATES = ['set', 'unmet', 'met', 'failed', 'cleared'] as const;
export type GoalState = (typeof GOAL_STATES)[number];
export interface GoalNote {
  condition: string;
  state: GoalState | Unknown;
  /** Why the check said "not met" or the goal failed, in the runtime's words. */
  reason?: string;
  /** How many checks it took, and what they spent, when the runtime says (met). */
  checks?: number;
  duration_ms?: number;
  tokens?: number;
}
export interface TaskUsage {
  total_tokens: number;
  tool_uses: number;
  duration_ms: number;
}
/** Events of the session the runtime took back (SPEC 0.179): not shown. */
export interface Retraction {
  event_ids: string[];
}

/** A side question the owner asked the session's agent (SPEC 0.232): the agent never sees it. */
export interface SideQuestion {
  text: string;
  /** As `UserMessage.during_text`. */
  during_text?: boolean;
}
/** The runtime's answer to side question `question` (SPEC 0.232): its text, or `error` why there
 *  is none; exactly one of them. */
export interface SideAnswer {
  question: Uuid;
  text?: string;
  error?: string;
}

export interface PayloadByType {
  'user.message': UserMessage;
  'agent.delta': AgentDelta;
  'subagents.live': SubagentsLive;
  'tokens.rate': TokensRate;
  'schedules.live': SchedulesLive;
  'agent.message': AgentMessage;
  'agent.thinking': AgentThinking;
  'tool.call': ToolCall;
  'tool.result': ToolResult;
  'approval.request': ApprovalRequest;
  'approval.response': ApprovalResponse;
  'approval.handover': ApprovalHandover;
  'approval.cancel': RequestCancel;
  'clarify.request': ClarifyRequest;
  'clarify.response': ClarifyResponse;
  'clarify.cancel': RequestCancel;
  attachment: Attachment;
  'peer.message': PeerMessage;
  usage: Usage;
  tasks: Tasks;
  status: Status;
  system: SystemNote;
  retraction: Retraction;
  'side.question': SideQuestion;
  'side.answer': SideAnswer;
  'agent.reaction': AgentReaction;
  card: CardStarted;
  'card.ended': CardEnded;
  'card.state': CardStateChange;
}
export type EventType = keyof PayloadByType;

export type KnownEvent = {
  [T in EventType]: EventBase & { type: T; payload: PayloadByType[T] };
}[EventType];

/** An event whose `type` this build does not know (SPEC §4): kept as is, not rendered. */
export interface UnknownEvent extends EventBase {
  type: 'unknown';
  wire_type: string;
  payload: unknown;
}

export type HqcEvent = KnownEvent | UnknownEvent;
export type EventOf<T extends EventType> = Extract<KnownEvent, { type: T }>;

// ---- field readers --------------------------------------------------------------------

type Obj = Record<string, unknown>;

function isObj(v: unknown): v is Obj {
  return typeof v === 'object' && v !== null && !Array.isArray(v);
}

function obj(v: unknown, what: string): Obj {
  if (!isObj(v)) throw new ProtoError(`${what}: expected an object`);
  return v;
}

function present(o: Obj, k: string): boolean {
  return o[k] !== undefined && o[k] !== null;
}

function str(o: Obj, k: string): string {
  const v = o[k];
  if (typeof v !== 'string') throw new ProtoError(`${k}: expected a string`);
  return v;
}

function optStr(o: Obj, k: string): string | undefined {
  return present(o, k) ? str(o, k) : undefined;
}

function num(o: Obj, k: string): number {
  const v = o[k];
  if (typeof v !== 'number' || !Number.isFinite(v)) throw new ProtoError(`${k}: expected a number`);
  return v;
}

function optNum(o: Obj, k: string): number | undefined {
  return present(o, k) ? num(o, k) : undefined;
}

function bool(o: Obj, k: string): boolean {
  const v = o[k];
  if (typeof v !== 'boolean') throw new ProtoError(`${k}: expected a bool`);
  return v;
}

function optBool(o: Obj, k: string): boolean | undefined {
  return present(o, k) ? bool(o, k) : undefined;
}

/** A reaction, or undefined for a field of another shape: a message with it is then an ordinary
 *  one, whose text is the quote and the emoji. */
function reactionOf(v: unknown): Reaction | undefined {
  if (!isObj(v)) return undefined;
  const { emoji, meaning, quiet, seq, artifact_id, quote, at, len } = v;
  const index = (n: unknown): n is number => typeof n === 'number' && Number.isInteger(n) && n >= 0;
  if (typeof emoji !== 'string' || !emoji) return undefined;
  if (!index(seq) || !index(at) || !index(len) || typeof quote !== 'string') return undefined;
  if (artifact_id !== undefined && typeof artifact_id !== 'string') return undefined;
  return { emoji, meaning: typeof meaning === 'string' ? meaning : '', quiet: quiet === true, seq, artifact_id, quote, at, len };
}

function arr(o: Obj, k: string): unknown[] {
  const v = o[k];
  if (!Array.isArray(v)) throw new ProtoError(`${k}: expected an array`);
  return v;
}

function parsePatch(p: Obj): Patch {
  return {
    added: num(p, 'added'),
    removed: num(p, 'removed'),
    hunks: arr(p, 'hunks').map((v, i) => {
      const h = obj(v, `hunks[${i}]`);
      return { old_start: num(h, 'old_start'), new_start: num(h, 'new_start'), lines: strArr(h, 'lines') };
    }),
    cut: optBool(p, 'cut'),
  };
}

function parseGrant(g: Obj): OptionGrant {
  return {
    place: tolerantEnum(g, 'place', GRANT_PLACES),
    rules: present(g, 'rules') ? strArr(g, 'rules') : [],
    exact: present(g, 'exact') ? bool(g, 'exact') : false,
  };
}

function optStrArr(o: Obj, k: string): string[] | undefined {
  return present(o, k) ? strArr(o, k) : undefined;
}

function strArr(o: Obj, k: string): string[] {
  return arr(o, k).map((v, i) => {
    if (typeof v !== 'string') throw new ProtoError(`${k}[${i}]: expected a string`);
    return v;
  });
}

/** Tolerant enum: a string outside `values` reads as "unknown"; a non-string is an error. */
function tolerantEnum<T extends string>(o: Obj, k: string, values: readonly T[]): T | Unknown {
  const v = str(o, k);
  return (values as readonly string[]).includes(v) ? (v as T) : 'unknown';
}

/** Strict enum, for fields outside the SPEC §4 tolerance list. */
function strictEnum<T extends string>(o: Obj, k: string, values: readonly T[]): T {
  const v = str(o, k);
  if (!(values as readonly string[]).includes(v)) throw new ProtoError(`${k}: unknown value ${v}`);
  return v as T;
}

// ---- payload parsers ------------------------------------------------------------------

const cancel = (p: Obj): RequestCancel => ({
  request_id: str(p, 'request_id'),
  reason: tolerantEnum(p, 'reason', CANCEL_REASONS),
});

const PAYLOAD_PARSERS: { [T in EventType]: (p: Obj) => PayloadByType[T] } = {
  'user.message': (p) => ({
    text: str(p, 'text'),
    artifact_ids: present(p, 'artifact_ids') ? strArr(p, 'artifact_ids') : [],
    schedule_id: optStr(p, 'schedule_id'),
    trigger_id: optStr(p, 'trigger_id'),
    during_text: optBool(p, 'during_text'),
    joined: optBool(p, 'joined'),
    quiet: optBool(p, 'quiet'),
    human: optBool(p, 'human'),
    joined_after: optNum(p, 'joined_after'),
    reaction: reactionOf(p.reaction),
    after_turn: optBool(p, 'after_turn'),
  }),
  'agent.delta': (p) => ({ text: str(p, 'text'), reset: optBool(p, 'reset'), thinking: optBool(p, 'thinking') }),
  'subagents.live': (p) => ({
    agents: arr(p, 'agents').map((v, i) => {
      const a = obj(v, `agents[${i}]`);
      return {
        task_id: str(a, 'task_id'),
        description: str(a, 'description'),
        activity: optStr(a, 'activity'),
        total_tokens: optNum(a, 'total_tokens'),
        tool_uses: optNum(a, 'tool_uses'),
        duration_ms: num(a, 'duration_ms'),
        call_id: optStr(a, 'call_id'),
        kind: oneOf(a, 'kind', LIVE_KINDS),
        stoppable: optBool(a, 'stoppable'),
        long_run_notes: optBool(a, 'long_run_notes'),
        due_in_ms: optNum(a, 'due_in_ms'),
        retry: present(a, 'retry') ? parseApiRetry(obj(a.retry, 'retry')) : undefined,
        workflow: present(a, 'workflow') ? parseWorkflow(obj(a.workflow, 'workflow')) : undefined,
      };
    }),
  }),
  'tokens.rate': (p) => ({ output_per_s: num(p, 'output_per_s') }),
  'schedules.live': (p) => ({
    schedules: arr(p, 'schedules').map((v, i) => {
      const s = obj(v, `schedules[${i}]`);
      return {
        schedule_id: str(s, 'schedule_id'),
        message: str(s, 'message'),
        due_in_ms: num(s, 'due_in_ms'),
        cron: optStr(s, 'cron'),
        at: optStr(s, 'at'),
        timezone: str(s, 'timezone'),
      };
    }),
  }),
  'agent.message': (p) => ({
    text: str(p, 'text'),
    final: bool(p, 'final'),
    in_reply_to: optStr(p, 'in_reply_to'),
    runtime: optBool(p, 'runtime'),
    interrupted: optBool(p, 'interrupted'),
    refusal: optBool(p, 'refusal'),
    approval_turn: optBool(p, 'approval_turn'),
  }),
  'agent.thinking': (p) => ({ text: str(p, 'text'), duration_ms: optNum(p, 'duration_ms') }),
  'tool.call': (p) => ({
    call_id: str(p, 'call_id'),
    tool: str(p, 'tool'),
    args_preview: str(p, 'args_preview'),
  }),
  'tool.result': (p) => ({
    call_id: str(p, 'call_id'),
    result_preview: str(p, 'result_preview'),
    error: bool(p, 'error'),
    error_text: optStr(p, 'error_text'),
    duration_ms: optNum(p, 'duration_ms'),
    artifact_id: optStr(p, 'artifact_id'),
    artifact_ids: present(p, 'artifact_ids') ? strArr(p, 'artifact_ids') : [],
    patch: present(p, 'patch') ? parsePatch(obj(p.patch, 'patch')) : undefined,
  }),
  'approval.request': (p) => ({
    request_id: str(p, 'request_id'),
    call_id: optStr(p, 'call_id'),
    tool: str(p, 'tool'),
    description: str(p, 'description'),
    args_preview: optStr(p, 'args_preview'),
    options: arr(p, 'options').map((v, i) => {
      const o = obj(v, `options[${i}]`);
      return {
        id: str(o, 'id'),
        label: str(o, 'label'),
        canonical: tolerantEnum(o, 'canonical', CANONICALS),
        grant: present(o, 'grant') ? parseGrant(obj(o.grant, `options[${i}].grant`)) : undefined,
      };
    }),
    expires_at: optStr(p, 'expires_at'),
    policy_hint: present(p, 'policy_hint') ? tolerantEnum(p, 'policy_hint', POLICY_HINTS) : undefined,
    rule_suggestions: present(p, 'rule_suggestions') ? parseSuggestions(p, 'rule_suggestions') : undefined,
    secret: present(p, 'secret') ? parseSecretAsked(obj(p.secret, 'secret')) : undefined,
    card: present(p, 'card') ? parseCardAsk(obj(p.card, 'card')) : undefined,
    api: present(p, 'api') ? { method: str(obj(p.api, 'api'), 'method'), path: str(obj(p.api, 'api'), 'path') } : undefined,
    reason: optStr(p, 'reason'),
    display_name: optStr(p, 'display_name'),
    human_only: optBool(p, 'human_only'),
    subagent: parseSubagent(p),
    approver: parseApproverRef(p, 'approver'),
    handover: present(p, 'handover') ? parseRequestHandover(obj(p.handover, 'handover')) : undefined,
  }),
  'approval.response': (p) => ({
    request_id: str(p, 'request_id'),
    option_id: str(p, 'option_id'),
    by: str(p, 'by'),
    message: optStr(p, 'message'),
    approver: parseApproverRef(p, 'approver'),
    stopped: optBool(p, 'stopped'),
  }),
  'approval.handover': (p) => ({
    request_id: str(p, 'request_id'),
    why: tolerantEnum(p, 'why', HANDOVER_WHYS),
    note: optStr(p, 'note'),
    approver: requiredApproverRef(p, 'approver'),
    // The card's fields; its `request_id` is the event's.
    request: PAYLOAD_PARSERS['approval.request']({ request_id: str(p, 'request_id'), ...obj(p.request, 'request') }),
  }),
  'approval.cancel': cancel,
  'clarify.request': (p) => ({
    request_id: str(p, 'request_id'),
    questions: arr(p, 'questions').map((v, i) => {
      const q = obj(v, `questions[${i}]`);
      return {
        id: str(q, 'id'),
        text: str(q, 'text'),
        header: optStr(q, 'header'),
        options: present(q, 'options') ? strArr(q, 'options') : undefined,
        option_descriptions: optStrArr(q, 'option_descriptions'),
        option_previews: optStrArr(q, 'option_previews'),
        multi: optBool(q, 'multi'),
        required: optBool(q, 'required'),
        input: oneOf(q, 'input', ANSWER_INPUTS),
      };
    }),
    server: optStr(p, 'server'),
    message: optStr(p, 'message'),
    url: optStr(p, 'url'),
    subagent: parseSubagent(p),
  }),
  'clarify.response': (p) => ({
    request_id: str(p, 'request_id'),
    answers: parseAnswers(p),
    action: present(p, 'action') ? tolerantEnum(p, 'action', CLARIFY_ACTIONS) : undefined,
  }),
  'clarify.cancel': cancel,
  attachment: (p) => ({
    artifact_id: str(p, 'artifact_id'),
    kind: tolerantEnum(p, 'kind', ARTIFACT_KINDS),
    name: str(p, 'name'),
    caption: optStr(p, 'caption'),
  }),
  'peer.message': (p) => ({
    from_session_id: str(p, 'from_session_id'),
    from: optStr(p, 'from'),
    text: str(p, 'text'),
    mode: tolerantEnum(p, 'mode', PEER_MODES),
    request_id: optStr(p, 'request_id'),
    artifact_ids: present(p, 'artifact_ids') ? strArr(p, 'artifact_ids') : [],
    during_text: optBool(p, 'during_text'),
    joined: optBool(p, 'joined'),
    joined_after: optNum(p, 'joined_after'),
    quiet: optBool(p, 'quiet'),
    approval: present(p, 'approval') ? parseInputApproval(obj(p.approval, 'approval')) : undefined,
    reply_to_ask: optStr(p, 'reply_to_ask'),
    reaction: present(p, 'reaction')
      ? (() => {
          const r = obj(p.reaction, 'reaction');
          return { emoji: optStr(r, 'emoji'), meaning: optStr(r, 'meaning'), quote: str(r, 'quote') };
        })()
      : undefined,
  }),
  usage: (p) => ({
    input_tokens: num(p, 'input_tokens'),
    output_tokens: num(p, 'output_tokens'),
    cache_read: optNum(p, 'cache_read'),
    cache_write: optNum(p, 'cache_write'),
    cost_usd: optNum(p, 'cost_usd'),
    cost_tokens: optCostTokens(p),
    session_cost_usd: optNum(p, 'session_cost_usd'),
    session_tokens: optNum(p, 'session_tokens'),
    model: optStr(p, 'model'),
    context_tokens: optNum(p, 'context_tokens'),
    context_limit: optNum(p, 'context_limit'),
    cache_ttl_s: optNum(p, 'cache_ttl_s'),
  }),
  tasks: (p) => ({
    items: arr(p, 'items').map((v, i) => {
      const t = obj(v, `items[${i}]`);
      return {
        subject: str(t, 'subject'),
        status: tolerantEnum(t, 'status', TASK_STATUSES),
        active_form: optStr(t, 'active_form'),
      };
    }),
  }),
  status: (p) => ({
    state: tolerantEnum(p, 'state', SESSION_STATES),
    detail: optStr(p, 'detail'),
    in_reply_to: optStr(p, 'in_reply_to'),
  }),
  system: (p) => ({
    text: str(p, 'text'),
    code: str(p, 'code'),
    level: optStr(p, 'level'),
    call_id: optStr(p, 'call_id'),
    status: optStr(p, 'status'),
    task_id: optStr(p, 'task_id'),
    trigger: optStr(p, 'trigger'),
    pre_tokens: optNum(p, 'pre_tokens'),
    post_tokens: optNum(p, 'post_tokens'),
    model: optStr(p, 'model'),
    usage: present(p, 'usage') ? parseTaskUsage(obj(p.usage, 'usage')) : undefined,
    workflow: present(p, 'workflow') ? parseWorkflow(obj(p.workflow, 'workflow')) : undefined,
    goal: present(p, 'goal') ? parseGoal(obj(p.goal, 'goal')) : undefined,
    shared_secret: present(p, 'shared_secret') ? parseSharedSecret(obj(p.shared_secret, 'shared_secret')) : undefined,
    mcp_servers: present(p, 'mcp_servers') ? arr(p, 'mcp_servers').map(parseMcpServerStatus) : undefined,
  }),
  retraction: (p) => ({ event_ids: strArr(p, 'event_ids') }),
  'side.question': (p) => ({ text: str(p, 'text'), during_text: optBool(p, 'during_text') }),
  'side.answer': (p) => ({ question: str(p, 'question'), text: optStr(p, 'text'), error: optStr(p, 'error') }),
  'agent.reaction': (p) => ({
    seq: num(p, 'seq'),
    at: num(p, 'at'),
    len: num(p, 'len'),
    quote: optStr(p, 'quote'),
    emoji: optStr(p, 'emoji'),
    meaning: optStr(p, 'meaning'),
    from_session_id: str(p, 'from_session_id'),
    from: optStr(p, 'from'),
  }),
  card: (p) => ({
    card_id: str(p, 'card_id'),
    request_id: str(p, 'request_id'),
    title: str(p, 'title'),
    command: str(p, 'command'),
    artifact_id: str(p, 'artifact_id'),
    boot_id: str(p, 'boot_id'),
  }),
  'card.ended': (p) => ({
    card_id: str(p, 'card_id'),
    state: tolerantEnum(p, 'state', CARD_STATES),
    code: optNum(p, 'code'),
    signal: optStr(p, 'signal'),
    error_tail: str(p, 'error_tail'),
    values: obj(p.values, 'values'),
    artifact_id: str(p, 'artifact_id'),
  }),
  'card.state': (p) => ({
    card_id: str(p, 'card_id'),
    values: obj(p.values, 'values'),
    full: bool(p, 'full'),
    error_tail: optStr(p, 'error_tail'),
  }),
};

function parseCardAsk(c: Obj): CardAsk {
  return {
    title: str(c, 'title'),
    command: str(c, 'command'),
    replaces: optStr(c, 'replaces'),
    replaces_title: optStr(c, 'replaces_title'),
  };
}

function parseLiveCard(v: unknown, i: number): LiveCard {
  const c = obj(v, `cards[${i}]`);
  return {
    card_id: str(c, 'card_id'),
    session_id: str(c, 'session_id'),
    title: str(c, 'title'),
    artifact_id: str(c, 'artifact_id'),
    values: obj(c.values, 'values'),
    started_at: str(c, 'started_at'),
  };
}

function parseApiRetry(o: Obj): ApiRetry {
  return {
    attempt: num(o, 'attempt'),
    max_retries: num(o, 'max_retries'),
    retry_delay_ms: num(o, 'retry_delay_ms'),
    error_status: optNum(o, 'error_status'),
    resets_at: optNum(o, 'resets_at'),
  };
}

/** `activity` of a session or its summary; absent, or a `kind` this build does not know: none. */
function optActivity(o: Obj): Activity | undefined {
  if (!present(o, 'activity')) return undefined;
  const a = obj(o.activity, 'activity');
  switch (str(a, 'kind')) {
    case 'retrying':
      return { kind: 'retrying', ...parseApiRetry(a) };
    case 'compacting':
      return { kind: 'compacting' };
    case 'thinking':
      return { kind: 'thinking', estimated_tokens: num(a, 'estimated_tokens') };
    case 'writing':
      return { kind: 'writing', tool: str(a, 'tool'), estimated_tokens: num(a, 'estimated_tokens') };
    default:
      return undefined;
  }
}

function parseSubagent(p: Obj): RequestSubagent | undefined {
  if (!present(p, 'subagent')) return undefined;
  const s = obj(p.subagent, 'subagent');
  return { task_id: str(s, 'task_id'), description: str(s, 'description') };
}

function requiredApproverRef(o: Obj, k: string): ApproverRef {
  const a = obj(o[k], k);
  return { session_id: str(a, 'session_id'), address: str(a, 'address') };
}

function parseApproverRef(o: Obj, k: string): ApproverRef | undefined {
  return present(o, k) ? requiredApproverRef(o, k) : undefined;
}

function parseRequestHandover(h: Obj): RequestHandover {
  return { why: tolerantEnum(h, 'why', HANDOVER_WHYS), approver: requiredApproverRef(h, 'approver') };
}

function parseInputApproval(a: Obj): { session_id: Uuid; request_id: string } {
  return { session_id: str(a, 'session_id'), request_id: str(a, 'request_id') };
}

function parseGoal(g: Obj): GoalNote {
  return {
    condition: str(g, 'condition'),
    state: tolerantEnum(g, 'state', GOAL_STATES),
    reason: optStr(g, 'reason'),
    checks: optNum(g, 'checks'),
    duration_ms: optNum(g, 'duration_ms'),
    tokens: optNum(g, 'tokens'),
  };
}

function parseMcpServerStatus(v: unknown): McpServerStatus {
  const s = obj(v, 'mcp_servers');
  return { name: str(s, 'name'), status: str(s, 'status') };
}

function parseSharedSecret(s: Obj): SharedSecretNote {
  return { secret_id: str(s, 'secret_id'), name: str(s, 'name'), purpose: str(s, 'purpose') };
}

function parseTaskUsage(u: Obj): TaskUsage {
  return { total_tokens: num(u, 'total_tokens'), tool_uses: num(u, 'tool_uses'), duration_ms: num(u, 'duration_ms') };
}

function parseWorkflow(w: Obj): WorkflowProgress {
  return {
    phases: strArr(w, 'phases'),
    agents: arr(w, 'agents').map((v, i) => {
      const a = obj(v, `agents[${i}]`);
      return {
        label: str(a, 'label'),
        phase: optNum(a, 'phase'),
        state: tolerantEnum(a, 'state', WORKFLOW_AGENT_STATES),
        activity: optStr(a, 'activity'),
        error: optStr(a, 'error'),
        total_tokens: optNum(a, 'total_tokens'),
        tool_uses: optNum(a, 'tool_uses'),
        start_ms: optNum(a, 'start_ms'),
        duration_ms: optNum(a, 'duration_ms'),
      };
    }),
  };
}

function parseAnswers(p: Obj): Record<string, ClarifyAnswer> {
  const a = obj(p.answers, 'answers');
  const out: Record<string, ClarifyAnswer> = {};
  for (const [k, v] of Object.entries(a)) {
    if (typeof v === 'string') out[k] = v;
    else if (Array.isArray(v) && v.every((x) => typeof x === 'string')) out[k] = v as string[];
    else throw new ProtoError(`answers.${k}: expected a string or an array of strings`);
  }
  return out;
}

export function isKnownType(t: string): t is EventType {
  return Object.prototype.hasOwnProperty.call(PAYLOAD_PARSERS, t);
}

function parseAuthor(v: unknown): Author {
  const a = obj(v, 'author');
  const kind = str(a, 'kind');
  if (kind === 'user' || kind === 'agent') return { kind, id: str(a, 'id') };
  if (kind === 'system') return { kind };
  throw new ProtoError(`author.kind: unknown value ${kind}`);
}

function parseChain(v: unknown): Chain {
  const c = obj(v, 'chain');
  return {
    chain_id: str(c, 'chain_id'),
    depth: num(c, 'depth'),
    hops: num(c, 'hops'),
  };
}

/** Parses a stored or streamed event (SPEC §3 Event). Throws `ProtoError` on a bad envelope
 *  or on a bad payload of a known type. */
export function parseEvent(json: unknown): HqcEvent {
  const e = obj(json, 'event');
  const base: EventBase = {
    session_id: str(e, 'session_id'),
    event_id: str(e, 'event_id'),
    seq: optNum(e, 'seq'),
    ts: str(e, 'ts'),
    author: parseAuthor(e.author),
    chain: present(e, 'chain') ? parseChain(e.chain) : undefined,
    client_op_id: optStr(e, 'client_op_id'),
    delivery: present(e, 'delivery') ? strictEnum(e, 'delivery', DELIVERIES) : undefined,
    delivered_at: optStr(e, 'delivered_at'),
    reply_delivered_at: optStr(e, 'reply_delivered_at'),
  };
  const type = str(e, 'type');
  if (!isKnownType(type)) return { ...base, type: 'unknown', wire_type: type, payload: e.payload };
  const payload = PAYLOAD_PARSERS[type](obj(e.payload, `${type} payload`));
  return { ...base, type, payload } as KnownEvent;
}

// ---- worker <-> hub frames (SPEC §5.3, §5.4) -------------------------------------------
// The client never speaks this protocol; the parser exists so the client and the Rust side
// share one checked contract (examples/wire).

export interface Frame<T extends string = string, P = Obj> {
  id: string;
  type: T;
  payload: P;
}

const SECRET_PUT_KINDS = ['secret', 'ssh_key', 'ssh_keygen', 'share'] as const;

const FRAME_PARSERS: Record<string, (p: Obj) => void> = {
  hello: (p) => {
    num(p, 'protocol_version');
    str(p, 'boot_id');
    obj(p.capabilities, 'capabilities');
    // Since SPEC 0.56 (T43) objects; a plain name from an older worker still reads.
    for (const e of arr(p, 'environments')) {
      if (typeof e === 'string') continue;
      const o = obj(e, 'environment');
      str(o, 'name');
      optBool(o, 'allow_local_mcp');
      if (present(o, 'permissions')) {
        const r = obj(o.permissions, 'permissions');
        for (const k of ['unblock', 'allow', 'deny']) optStrArr(r, k);
      }
    }
    for (const b of arr(p, 'env_bindings')) {
      const o = obj(b, 'env_binding');
      str(o, 'path');
      str(o, 'environment');
    }
    strArr(p, 'allowed_roots');
    arr(p, 'local_models');
    // SPEC 0.147: the worker takes secrets for its owner's sessions.
    optBool(p, 'session_secrets');
    // SPEC 0.148: a session of the owner may run with the user's Chrome there.
    optBool(p, 'browser');
  },
  'hello.ack': (p) => {
    num(p, 'protocol_version');
    str(p, 'worker_id');
    str(p, 'server_time');
    optStr(p, 'system_session_id');
  },
  event: (p) => {
    const ev = parseEvent(p.event);
    if (ev.seq !== undefined) throw new ProtoError('event frame: seq is assigned by the hub');
  },
  ack: (p) => {
    optStr(p, 'event_id');
    optNum(p, 'seq');
  },
  error: (p) => {
    str(p, 'code');
    str(p, 'message');
    bool(p, 'retryable');
  },
  result: (p) => void str(p, 'request_id'),
  'fs.stat': (p) => {
    str(p, 'request_id');
    str(p, 'path');
  },
  'fs.list_dirs': (p) => {
    str(p, 'request_id');
    // `null`: the worker's allowed_roots.
    optStr(p, 'path');
  },
  'workspace.list_candidates': (p) => void str(p, 'request_id'),
  // A session's conversation moving to another machine: what is there to carry, the read of the
  // file for the hub, the write of the file from the hub, the deletion of the old copy.
  'session.transcript_size': (p) => {
    str(p, 'request_id');
    str(p, 'runtime_session_id');
  },
  'session.export': (p) => {
    str(p, 'session_id');
    str(p, 'request_id');
    str(p, 'transfer_id');
    str(p, 'runtime_session_id');
    num(p, 'part_bytes');
  },
  'session.import': (p) => {
    str(p, 'session_id');
    str(p, 'request_id');
    str(p, 'transfer_id');
    str(p, 'runtime_session_id');
    str(p, 'workspace_path');
    num(p, 'bytes');
    str(p, 'sha256');
    num(p, 'part_bytes');
    optStr(p, 'title');
    optStr(p, 'custom_title');
    optStr(p, 'last_prompt');
  },
  'session.drop_transcript': (p) => {
    str(p, 'request_id');
    str(p, 'transfer_id');
    str(p, 'runtime_session_id');
  },
  'mirror.set': (p) => {
    str(p, 'workspace_path');
    bool(p, 'enabled');
  },
  // T21: the inbox folders (or the scratch folder) of an archived or deleted session.
  'session.cleanup': (p) => {
    str(p, 'session_id');
    optStr(p, 'workspace_path');
    str(p, 'cwd');
  },
  // T24: the worker titles a session on its Claude Code subscription.
  'title.request': (p) => {
    str(p, 'request_id');
    str(p, 'session_id');
    str(p, 'user_text');
    str(p, 'agent_text');
  },
  // T48: hqc's allow rules of a folder, and the rules screen's question to the worker.
  'workspace.rules': (p) => {
    str(p, 'workspace_path');
    strArr(p, 'allow_rules');
  },
  'permissions.inspect': (p) => {
    str(p, 'request_id');
    str(p, 'path');
    optStr(p, 'command');
    optStr(p, 'tool');
  },
  // T45: a clone into a new folder and its outcome; the check and the deletion of a folder hqc
  // created. T46: a worktree of an origin folder, and `force` of the deletion.
  'workspace.create': (p) => {
    str(p, 'request_id');
    str(p, 'path');
    if (str(p, 'kind') === 'worktree') {
      str(p, 'origin');
      str(p, 'branch');
      optBool(p, 'new_branch');
    } else {
      str(p, 'url');
      optStr(p, 'branch');
    }
  },
  'workspace.created': (p) => {
    str(p, 'request_id');
    if ((p.canonical === undefined) === (p.error === undefined)) {
      throw new ProtoError('workspace.created: canonical or error');
    }
    optStr(p, 'canonical');
    optStr(p, 'error');
  },
  'worker.limits': (p) => {
    for (const k of ['five_hour', 'seven_day']) {
      if (p[k] === undefined) continue;
      const w = obj(p[k], k);
      num(w, 'utilization');
      num(w, 'resets_at');
    }
    optStr(p, 'status');
    optStr(p, 'rate_limit_type');
    optNum(p, 'resets_at');
  },
  // SPEC 0.203: commands a subagent left running 30 minutes after it reported.
  'session.subagent_leftovers': (p) => {
    str(p, 'session_id');
    str(p, 'subagent');
    num(p, 'ended_s');
    for (const c of arr(p, 'commands')) {
      const o = obj(c, 'command');
      str(o, 'task_id');
      str(o, 'description');
      num(o, 'running_s');
    }
  },
  // SPEC 0.244: background commands and subagents that have run for another `long_run_note`.
  'session.long_runs': (p) => {
    str(p, 'session_id');
    for (const t of arr(p, 'tasks')) {
      const o = obj(t, 'task');
      str(o, 'task_id');
      str(o, 'kind');
      str(o, 'description');
      num(o, 'running_s');
    }
  },
  'workspace.inspect': (p) => {
    str(p, 'request_id');
    str(p, 'path');
  },
  'workspace.delete': (p) => {
    str(p, 'request_id');
    str(p, 'path');
    optBool(p, 'force');
  },
  // SPEC 0.147: a secret or an ssh key for a session's agent, and a workspace's remembered keys.
  'secret.put': (p) => {
    str(p, 'request_id');
    str(p, 'session_id');
    const kind = strictEnum(p, 'kind', SECRET_PUT_KINDS);
    str(p, 'name');
    if (kind === 'ssh_keygen' || kind === 'share') {
      if (present(p, 'value') || present(p, 'vault') || present(p, 'vault_field'))
        throw new ProtoError(`secret.put: ${kind} takes no value`);
    } else if (present(p, 'vault')) {
      if (present(p, 'value')) throw new ProtoError('secret.put: a value or a vault entry, not both');
      str(p, 'vault');
      optStr(p, 'vault_field');
    } else {
      if (present(p, 'vault_field')) throw new ProtoError('secret.put: vault_field needs a vault entry');
      str(p, 'value');
    }
    optStr(p, 'passphrase');
    optBool(p, 'remember');
    optStr(p, 'comment');
  },
  'workspace.keys': (p) => {
    str(p, 'request_id');
    str(p, 'path');
  },
  'workspace.key_delete': (p) => {
    str(p, 'request_id');
    str(p, 'path');
    str(p, 'name');
  },
  'vault.list': (p) => {
    str(p, 'request_id');
  },
  // T30: an agent's hqc MCP tool call and its answer (SPEC §5.2).
  'mcp.call': (p) => {
    str(p, 'request_id');
    str(p, 'session_token');
    str(p, 'tool');
    obj(p.args, 'args');
  },
  'mcp.cancel': (p) => {
    str(p, 'request_id');
    str(p, 'reason');
  },
  // SPEC 0.235: a request of the relay of the owner's remote MCP server.
  'mcp.upstream': (p) => {
    str(p, 'request_id');
    str(p, 'session_token');
    str(p, 'server');
    str(p, 'method');
    if (p.params !== undefined) obj(p.params, 'params');
  },
  // SPEC 0.236: the hub asks a worker for the models a provider endpoint lists.
  'provider.probe': (p) => {
    str(p, 'request_id');
    str(p, 'base_url');
  },
  'mcp.result': (p) => {
    str(p, 'request_id');
    if (p.error !== undefined) {
      const e = obj(p.error, 'error');
      str(e, 'code');
      str(e, 'message');
    } else if (p.result === undefined) {
      throw new ProtoError('mcp.result: result or error');
    }
  },
  'mirror.event': (p) => {
    str(p, 'workspace_path');
    str(p, 'runtime_session_id');
    str(p, 'cwd');
    parseEvent(p.event);
    optStr(p, 'title');
    bool(p, 'recent');
  },
  'session.start': (p) => {
    str(p, 'session_id');
    strictEnum(p, 'mode', START_MODES);
    str(p, 'runtime');
    optStr(p, 'acp_agent');
    optStr(p, 'model');
    optStr(p, 'workspace_path');
    str(p, 'cwd');
    optStr(p, 'runtime_session_id');
    optStr(p, 'system_prompt');
    strArr(p, 'disallowed_tools');
    // Always false and true since SPEC 0.337, for workers before it.
    bool(p, 'restricted');
    bool(p, 'auto_approve');
    str(p, 'session_token');
    bool(p, 'owner_is_worker_owner');
    num(p, 'ask_timeout_s');
    optPermissionMode(p, 'permission_mode');
  },
  'session.input': (p) => {
    str(p, 'session_id');
    str(p, 'event_id');
    str(p, 'text');
    strArr(p, 'artifact_ids');
    arr(p, 'peer_prefix').forEach((v, i) => {
      const x = obj(v, `peer_prefix[${i}]`);
      str(x, 'from');
      str(x, 'text');
      str(x, 'ts');
    });
    if (present(p, 'peer')) {
      const x = obj(p.peer, 'peer');
      str(x, 'from');
      tolerantEnum(x, 'mode', PEER_MODES);
      optStr(x, 'request_id');
    }
    optBool(p, 'human');
  },
  'session.stop': (p) => void str(p, 'session_id'),
  'session.background': (p) => {
    str(p, 'session_id');
    str(p, 'call_id');
  },
  'session.stop_task': (p) => {
    str(p, 'session_id');
    str(p, 'task_id');
  },
  'session.long_run_notes': (p) => {
    str(p, 'session_id');
    str(p, 'task_id');
    bool(p, 'on');
  },
  // SPEC 0.219: a message of the owner's taken back, or sent into the running turn at once.
  'session.withdraw': (p) => {
    str(p, 'request_id');
    str(p, 'session_id');
    str(p, 'event_id');
  },
  'session.input_now': (p) => {
    str(p, 'request_id');
    str(p, 'session_id');
    str(p, 'event_id');
  },
  'session.mcp_reconnect': (p) => {
    str(p, 'request_id');
    str(p, 'session_id');
    str(p, 'server');
  },
  'session.side_question': (p) => {
    str(p, 'session_id');
    str(p, 'event_id');
    str(p, 'question');
  },
  'session.subagent_history': (p) => {
    str(p, 'request_id');
    str(p, 'session_id');
    str(p, 'task_id');
    optStr(p, 'after');
    optStr(p, 'before');
  },
  // SPEC 0.185: the sign-in of the worker's own Claude Code.
  'claude.auth': (p) => void str(p, 'request_id'),
  'claude.login': (p) => void str(p, 'request_id'),
  'claude.login_code': (p) => {
    str(p, 'request_id');
    str(p, 'login_id');
    str(p, 'code');
  },
  'claude.login_cancel': (p) => {
    str(p, 'request_id');
    str(p, 'login_id');
  },
  // SPEC 0.313: a button pressed on a live card, and its ■.
  'card.press': (p) => {
    str(p, 'card_id');
    str(p, 'id');
  },
  'card.stop': (p) => void str(p, 'card_id'),
  'session.kill': (p) => {
    str(p, 'session_id');
    optBool(p, 'forget');
  },
  'session.permission_mode': (p) => {
    str(p, 'session_id');
    strictEnum(p, 'permission_mode', PERMISSION_MODES);
  },
  // `null`: the runtime's default; the field is there either way.
  'session.model': (p) => {
    str(p, 'session_id');
    if (p.model !== null) str(p, 'model');
  },
  // SPEC 0.281: the whole map, category -> value.
  'session.agent_config': (p) => {
    str(p, 'session_id');
    obj(p.agent_config, 'agent_config');
  },
  // SPEC 0.311: absent `agent_reactions`: the agent may not react.
  'session.agent_reactions': (p) => {
    str(p, 'session_id');
    if (present(p, 'agent_reactions')) arr(obj(p.agent_reactions, 'agent_reactions'), 'list');
  },
  'session.steer': (p) => {
    str(p, 'session_id');
    str(p, 'text');
  },
  'approval.response': (p) => {
    str(p, 'session_id');
    str(p, 'request_id');
    str(p, 'option_id');
    optStr(p, 'message');
  },
  'clarify.response': (p) => {
    str(p, 'session_id');
    str(p, 'request_id');
    parseAnswers(p);
    if (present(p, 'action')) strictEnum(p, 'action', CLARIFY_ACTIONS);
  },
  'worker.approval.request': (p) => {
    str(p, 'request_id');
    str(p, 'kind');
    str(p, 'description');
    str(p, 'expires_at');
  },
  'worker.approval.response': (p) => {
    str(p, 'request_id');
    str(p, 'option_id');
  },
  'session.state': (p) => {
    str(p, 'session_id');
    strictEnum(p, 'process_state', PROCESS_STATES);
    optStr(p, 'runtime_session_id');
    strictEnum(p, 'locked_by', LOCKED_BY);
    optStr(p, 'title');
    optStrArr(p, 'commands');
    optPermissionMode(p, 'permission_mode');
  },
};

/** A session's approver (SPEC 0.300): absent — unchanged (a summary that does not name it), `null`
 *  — none, `address` and `title` `null` — a deleted session. */
function parseApproverInfo(o: Obj): ApproverInfo | null | undefined {
  if (o.approver === undefined) return undefined;
  if (o.approver === null) return null;
  const a = obj(o.approver, 'approver');
  return { id: str(a, 'id'), address: optStr(a, 'address') ?? null, title: optStr(a, 'title') ?? null };
}

/** An optional permission mode; an unknown one reads as absent. */
function optPermissionMode(o: Obj, k: string): PermissionMode | undefined {
  if (!present(o, k)) return undefined;
  const v = tolerantEnum(o, k, PERMISSION_MODES);
  return v === 'unknown' ? undefined : v;
}

/** Parses a worker <-> hub frame strictly (SPEC §5.2). */
export function parseFrame(json: unknown): Frame {
  const f = obj(json, 'frame');
  const id = str(f, 'id');
  const type = str(f, 'type');
  const parse = FRAME_PARSERS[type];
  if (!parse) throw new ProtoError(`frame: unknown type ${type}`);
  const payload = obj(f.payload, `${type} payload`);
  parse(payload);
  return { id, type, payload };
}

// ---- client <-> hub WebSocket /api/ws (SPEC §6) ----------------------------------------
// Flat JSON objects `{type, ...}` without `id` or `payload`, typed in
// crates/hqc-proto/src/client_frame.rs; contract examples: examples/wire/client.*.json.

export type ClientFrame =
  | { type: 'subscribe'; session_id: Uuid; after_seq?: number }
  | { type: 'unsubscribe'; session_id: Uuid }
  | PrepareSession
  | { type: 'unprepare_session' }
  | { type: 'subscribe_summary' }
  | { type: 'ping' };

/** The New session window is open with these choices: the hub starts their agent ahead. */
export type PrepareSession = { type: 'prepare_session'; project_id: Uuid; session: CreateSessionRequest };

/** The body of `POST /api/projects/{id}/sessions` (SPEC §6), absent fields the defaults. */
export interface CreateSessionRequest {
  title?: string;
  workspace_id?: Uuid;
  worker_id?: Uuid;
  /** Relative to the workspace. */
  cwd?: string;
  model?: string;
  auto_approve?: boolean;
  permission_mode?: PermissionMode;
  provider_id?: Uuid;
  isolation?: 'worktree';
  branch?: string;
  base?: string;
  existing_branch?: boolean;
  runtime?: 'claude_code' | 'acp' | 'codex';
  acp_agent?: string;
  approver?: string;
}

/** A live Claude Code process outside hqc holding the session's transcript open
 *  (SPEC §9.3): `entrypoint` is `claude-vscode` for the VS Code extension, `cli`, `sdk-cli`
 *  and others; `status` is `idle` | `busy`. Both lists are open. */
export interface HeldBy {
  entrypoint: string;
  status: string;
}

/** Session line of `summary` / `session.summary` (SPEC §6, §17.1). */
export interface SessionSummary {
  session_id: Uuid;
  project_id: Uuid;
  title: string;
  state: SessionState;
  queue_len: number;
  unread: number;
  last_seq: number;
  last_read_seq: number;
  /** When the session last changed, as on the session object; absent from an older hub. */
  updated_at?: string;
  held_by?: HeldBy;
  permission_mode?: PermissionMode;
  effective_permission_mode?: PermissionMode;
  /** As on the session object; a summary names them only when the hub does. */
  approver?: ApproverInfo | null;
  approver_for?: number;
  /** Subagents the agent runs now; absent is 0. */
  subagents?: number;
  /** Background tasks the runtime lists for the agent now; absent is 0. */
  background_tasks?: number;
  /** Every subagent and background task has its long-run notes off; absent is false. */
  background_quiet?: boolean;
  /** Output tokens per second of the agent and its subagents; absent is 0. */
  output_per_s?: number;
  /** Calls the agent runs in the foreground now and can move to the background; absent: none. */
  foreground_calls?: string[];
  /** What the agent waits on now; absent: none. */
  activity?: Activity;
  /** The absolute folder the agent works in now when it is not the session's own (a `cd` or a
   *  worktree it entered, SPEC 0.267); absent: the session's folder. */
  agent_cwd?: string;
  /** What the agent offers for its model and thinking level while it runs (SPEC 0.281); absent:
   *  none. */
  agent_options?: AgentOption[];
  /** When the user made it a favorite; absent: not one. */
  favorite_at?: string;
  /** When the user muted it; absent: not muted. */
  muted_at?: string;
  /** When the user last wrote to it, else when it was made; absent: none. */
  input_at?: string;
  /** When it was paused, then when the hub stopped its agent for the pause; absent: not paused. */
  paused_at?: string;
  /** The move to another machine under way or failed; absent: none. */
  move?: SessionMove;
  /** The trigger the session is armed with; absent: none. */
  trigger?: SessionTrigger;
}

/** A session waiting on another through an open `hqc_ask`, directly or along a chain. */
export interface WaitingSession {
  session_id: Uuid;
  address: string;
  title: string;
}

/** An open request of the user (SPEC §6 `GET /api/requests`, the `requests` frame, T37). */
export interface OpenRequest {
  session_id: Uuid;
  request_id: string;
  /** `approval` | `clarify` | `worker_approval` | `move` (an agent's `hqc_move`, SPEC §7) |
   *  `follow` (a move after the transcript, SPEC §9.2) | `publish` (an agent's `hqc_publish`);
   *  open. */
  kind: string;
  address: string;
  title: string;
  worker_id?: Uuid;
  worker_name?: string;
  /** In a worker's service session (SPEC §10.2). */
  system: boolean;
  event: EventOf<'approval.request' | 'clarify.request'>;
  /** Who waits on it, the nearest first; the last is the top of the chain. */
  waiting: WaitingSession[];
}

/** `{requests[]}`; an item whose event is not a request event this build reads is left out. */
export function parseRequestList(v: unknown): OpenRequest[] {
  const out: OpenRequest[] = [];
  for (const x of arr(obj(v, 'requests'), 'requests')) {
    const o = obj(x, 'request');
    let event: HqcEvent;
    try {
      event = parseEvent(o.event);
    } catch {
      continue;
    }
    if (event.type !== 'approval.request' && event.type !== 'clarify.request') continue;
    out.push({
      session_id: str(o, 'session_id'),
      request_id: str(o, 'request_id'),
      kind: str(o, 'kind'),
      address: str(o, 'address'),
      title: str(o, 'title'),
      worker_id: optStr(o, 'worker_id'),
      worker_name: optStr(o, 'worker_name'),
      system: optBool(o, 'system') ?? false,
      event,
      waiting: (present(o, 'waiting') ? arr(o, 'waiting') : []).map((w) => {
        const ws = obj(w, 'waiting');
        return { session_id: str(ws, 'session_id'), address: str(ws, 'address'), title: str(ws, 'title') };
      }),
    });
  }
  return out;
}

/** A change of `delivery` of a stored input (SPEC §6); the event is not sent again. */
export interface DeliveryChange {
  session_id: Uuid;
  event_id: Uuid;
  seq: number;
  delivery: Delivery;
  delivered_at?: string;
  /** The input went into the turn already running (SPEC §17.2): `payload.joined` with it. */
  joined?: boolean;
  /** With `joined` or `quiet`: `payload.joined_after` (SPEC §6). */
  joined_after?: number;
  /** The input was written into the agent's history without a turn, at a Stop (SPEC 0.231):
   *  `payload.quiet` with it. */
  quiet?: boolean;
}

export type ServerFrame =
  | { type: 'event'; event: HqcEvent }
  | { type: 'event.invalid'; error: string; raw: unknown }
  | { type: 'subscribed'; session_id: Uuid; last_seq: number }
  | ({ type: 'delivery' } & DeliveryChange)
  | { type: 'summary'; sessions: SessionSummary[] }
  | { type: 'session.summary'; session: SessionSummary }
  | { type: 'requests'; requests: OpenRequest[] }
  /** Every live card of the sessions the user sees, whole each time (SPEC 0.313). */
  | { type: 'cards'; cards: LiveCard[] }
  /** The values of live card `card_id` that changed (`null` deletes a key), or with `full` all
   *  of them (SPEC 0.313). */
  | { type: 'card.state'; card_id: Uuid; values: CardValues; full: boolean }
  | { type: 'pong' }
  | { type: 'error'; code: string; message: string; session_id?: Uuid }
  | { type: 'other'; wire_type: string };

export function parseSummary(v: unknown): SessionSummary {
  const s = obj(v, 'summary');
  return {
    session_id: str(s, 'session_id'),
    project_id: str(s, 'project_id'),
    title: str(s, 'title'),
    state: tolerantEnum(s, 'state', SESSION_STATES),
    queue_len: num(s, 'queue_len'),
    unread: num(s, 'unread'),
    last_seq: num(s, 'last_seq'),
    last_read_seq: num(s, 'last_read_seq'),
    updated_at: optStr(s, 'updated_at'),
    held_by: optHeldBy(s),
    permission_mode: optPermissionMode(s, 'permission_mode'),
    effective_permission_mode: optPermissionMode(s, 'effective_permission_mode'),
    approver: parseApproverInfo(s),
    approver_for: optNum(s, 'approver_for'),
    subagents: optNum(s, 'subagents'),
    background_tasks: optNum(s, 'background_tasks'),
    background_quiet: optBool(s, 'background_quiet'),
    output_per_s: optNum(s, 'output_per_s'),
    foreground_calls: optStrArr(s, 'foreground_calls'),
    activity: optActivity(s),
    agent_cwd: optStr(s, 'agent_cwd'),
    agent_options: optAgentOptions(s, 'agent_options'),
    favorite_at: optStr(s, 'favorite_at'),
    muted_at: optStr(s, 'muted_at'),
    input_at: optStr(s, 'input_at'),
    paused_at: optStr(s, 'paused_at'),
    move: optMove(s),
    trigger: optTrigger(s),
  };
}

/** `trigger` of a session or its summary (SPEC §16, since 0.354). A kind this build does not
 *  know reads as a hook: every trigger has its URL. */
export function optTrigger(o: Obj): SessionTrigger | undefined {
  if (!present(o, 'trigger')) return undefined;
  const t = obj(o.trigger, 'trigger');
  return {
    kind: oneOf(t, 'kind', TRIGGER_KINDS) ?? 'hook',
    cron: optStr(t, 'cron'),
    timezone: optStr(t, 'timezone'),
    next_run: optStr(t, 'next_run'),
    running: bool(t, 'running'),
  };
}

/** `move` of a session or its summary. A step this build does not know reads as no move: the
 *  window then shows the session as it was before. */
export function optMove(o: Obj): SessionMove | undefined {
  if (!present(o, 'move')) return undefined;
  const m = obj(o.move, 'move');
  const step = str(m, 'step');
  if (!(MOVE_STEPS as readonly string[]).includes(step)) return undefined;
  const at = optStr(m, 'failed_at');
  return {
    to_worker_id: str(m, 'to_worker_id'),
    to_worker: str(m, 'to_worker'),
    path: str(m, 'path'),
    step: step as MoveStep,
    bytes_done: optNum(m, 'bytes_done'),
    bytes_total: optNum(m, 'bytes_total'),
    error: optStr(m, 'error'),
    failed_at: at !== undefined && (MOVE_STEPS as readonly string[]).includes(at) ? (at as MoveStep) : undefined,
  };
}

/** `held_by` of a session or its summary; absent or `null` is nobody. */
export function optHeldBy(o: Obj): HeldBy | undefined {
  if (!present(o, 'held_by')) return undefined;
  const h = obj(o.held_by, 'held_by');
  return { entrypoint: str(h, 'entrypoint'), status: str(h, 'status') };
}

export function parseDelivery(v: unknown): DeliveryChange {
  const d = obj(v, 'delivery');
  return {
    session_id: str(d, 'session_id'),
    event_id: str(d, 'event_id'),
    seq: num(d, 'seq'),
    delivery: strictEnum(d, 'delivery', DELIVERIES),
    delivered_at: optStr(d, 'delivered_at'),
    joined: optBool(d, 'joined'),
    joined_after: optNum(d, 'joined_after'),
    quiet: optBool(d, 'quiet'),
  };
}

/** Parses a hub -> client WebSocket message. Unknown `type` comes back as `other`; an
 *  event that fails validation comes back as `event.invalid` so the chat can show it.
 *  Throws `ProtoError` on a known frame with a wrong shape. */
export function parseServerFrame(json: unknown): ServerFrame {
  const f = obj(json, 'frame');
  const type = str(f, 'type');
  switch (type) {
    case 'event': {
      const raw = f.event;
      try {
        return { type, event: parseEvent(raw) };
      } catch (e) {
        return { type: 'event.invalid', error: String((e as Error).message), raw };
      }
    }
    case 'subscribed':
      return { type, session_id: str(f, 'session_id'), last_seq: num(f, 'last_seq') };
    case 'delivery':
      return { type, ...parseDelivery(f) };
    case 'summary':
      return { type, sessions: arr(f, 'sessions').map(parseSummary) };
    case 'session.summary':
      return { type, session: parseSummary(f.session) };
    case 'requests':
      return { type, requests: parseRequestList(f) };
    case 'cards':
      return { type, cards: arr(f, 'cards').map(parseLiveCard) };
    case 'card.state':
      return { type, card_id: str(f, 'card_id'), values: obj(f.values, 'values'), full: bool(f, 'full') };
    case 'pong':
      return { type };
    case 'error':
      return {
        type,
        code: str(f, 'code'),
        message: str(f, 'message'),
        session_id: optStr(f, 'session_id'),
      };
    default:
      return { type: 'other', wire_type: type };
  }
}

// ---- REST shapes (SPEC §3, §6) --------------------------------------------------------
// Typed in crates/hqc-proto/src/api.rs; contract examples: examples/wire/api.*.json.

export interface Me {
  id: Uuid;
  email: string;
  display_name?: string;
  personal_project_id: Uuid;
  /** IANA name; the default zone of the user's schedules (SPEC §16). */
  timezone?: string;
  /** The app's base palette (T49), the same on every device. */
  theme: Theme;
  /** The client's look, the same on every device. */
  look: LookName;
  /** How the feed draws the agent's thinking, the same on every device. */
  thinking: FeedThinking;
  /** The project bar's order, the same on every device. */
  project_sort: ProjectSort;
  /** The project a new session is quick-started in, the same on every device; null: not picked. */
  new_session_project_id: Uuid | null;
  /** The user's own quick messages, shown in every project before the project's own, the same on
   *  every device. */
  quick_messages: string[];
  /** The user's reactions to pieces of an agent's text, in the panel's order, the same on every
   *  device; empty from hubs before them (SPEC 0.306). */
  reactions: ReactionOption[];
  /** The emoji the user's agents may react with (`hqc_react`, SPEC 0.311); empty from hubs before
   *  it. */
  agent_reactions: AgentReactionOption[];
  /** The user lets agents react (SPEC 0.311); true from hubs before it. */
  agent_reactions_enabled: boolean;
  /** The user's Claude Code agents get the task tools (SPEC §3 User); off from hubs before it. */
  task_tools: boolean;
  /** The user gets notices of permission requests (SPEC §16); on from hubs before it, as the two
   *  below. */
  notify_requests: boolean;
  /** The user gets notices of the agent's questions. */
  notify_questions: boolean;
  /** The user gets notices that an agent finished. */
  notify_finished: boolean;
  /** The phrase that ends a dictation when it is said (SPEC §3 User); empty: off, and from hubs
   *  before it. */
  dictation_stop_phrase: string;
  /** The model names the user keeps, in his order: every Claude model menu lists them between the
   *  families and "Another model…" (SPEC §3 User); empty: none, and from hubs before it. */
  models: string[];
  /** The share of a usage window, in percent, from which the chat shows the limit bar above the
   *  input: the hub's `HQC_LIMIT_NOTICE_PERCENT`, 0 no bar; absent from hubs before it (70). */
  limit_notice_percent?: number;
  /** Voice input (SPEC 0.318): present only when the hub has a speech recognizer. */
  voice_input?: VoiceInput;
}

/** The hub's voice input: the rate, in Hz, of the PCM16 mono audio `/api/voice` takes. */
export interface VoiceInput {
  sample_rate: number;
}

export const MOVE_STEPS = ['waiting', 'copying', 'starting', 'failed'] as const;
export type MoveStep = (typeof MOVE_STEPS)[number];

/** A move of the session to another machine, as the session object says it (`move`): from the
 *  hub's start of the move until it ends. A move that went through leaves no `move`, and the
 *  session's `worker_id` is the machine it moved to. */
export interface SessionMove {
  to_worker_id: Uuid;
  /** The machine's name. */
  to_worker: string;
  path: string;
  step: MoveStep;
  bytes_done?: number;
  /** Twice the size of the conversation: it is copied to the hub and from the hub. */
  bytes_total?: number;
  /** Why it failed (`step: 'failed'`). */
  error?: string;
  /** The step that failed, with `step: 'failed'`; a failure at `starting` leaves the session on
   *  the new machine with its agent not started. */
  failed_at?: MoveStep;
}

export const TRIGGER_KINDS = ['hook'] as const;
export type TriggerKind = (typeof TRIGGER_KINDS)[number];

/** What wakes a session armed with a trigger (`hqc_trigger`, SPEC §16): a `POST` to its URL, and
 *  its `cron` when it has one. Never the URL itself. */
export interface SessionTrigger {
  kind: TriggerKind;
  /** The 5-field pattern that wakes it too; absent: none. */
  cron?: string;
  /** The IANA time zone of `cron`. */
  timezone?: string;
  /** The next run of `cron`. */
  next_run?: string;
  /** A run is under way. */
  running: boolean;
}

/** `{hook_url, note?}` of `POST /api/sessions/{id}/trigger/url`: the trigger's new URL. A hub
 *  that does not know its own address, because the worker is older, answers the path alone, with
 *  `note`. */
export interface TriggerUrl {
  hook_url: string;
  note?: string;
}

/** The fields of the hub's session object (SPEC §6) the client uses. */
export interface SessionInfo {
  id: Uuid;
  project_id: Uuid;
  workspace_id?: Uuid;
  worker_id?: Uuid;
  /** Relative to the workspace, `.` by default. */
  cwd: string;
  title: string;
  slug: string;
  state: SessionState;
  queue_len: number;
  unread: number;
  last_seq: number;
  last_read_seq: number;
  archived: boolean;
  /** When it was archived (T50); absent for a live session and one archived before the
   *  hub kept the time. */
  archived_at?: string;
  created_at: string;
  updated_at: string;
  /** The service session of worker `worker_id` (SPEC §10.2): no input, listed under
   *  "Workers", titled with the worker's name. */
  system: boolean;
  /** Open in VS Code (or another Claude Code outside hqc) right now (SPEC §9.3). */
  held_by?: HeldBy;
  /** The runtime's slash commands without `/`, for completing `/` in the composer (T27);
   *  absent until a process of the session reported them. */
  commands?: string[];
  /** The same commands with what the runtime says of each (since SPEC 0.162): only in the
   *  hub's answer about one session, not in its lists. */
  command_info?: SlashCommand[];
  /** The session whose agent started this one with `hqc_spawn` (SPEC §7), while it exists. */
  spawned_by?: SpawnedBy;
  /** The mode hqc asks the worker for (T38); absent: the worker's own default. */
  permission_mode?: PermissionMode;
  /** The mode the agent runs in, as the worker last reported it; absent until reported. */
  effective_permission_mode?: PermissionMode;
  /** The session that answers this session's permission requests instead of the owner (SPEC
   *  0.300; the mode is `ask` meanwhile); `null` when none, and its `address` and `title` `null`
   *  when that session was deleted. */
  approver?: ApproverInfo | null;
  /** How many sessions, not archived, give their permission requests to this one; absent is 0. */
  approver_for?: number;
  /** Subagents the agent runs now, as its worker last reported; absent is 0. */
  subagents?: number;
  /** Background tasks the runtime lists for the agent now (its own and its subagents'
   *  commands, monitors, background subagents), as its worker last reported; absent is 0. */
  background_tasks?: number;
  /** Every subagent and background task has its long-run notes off, as its worker last reported;
   *  absent is false. */
  background_quiet?: boolean;
  /** Output tokens per second of the agent and its subagents, as its worker last sent them;
   *  absent is 0. */
  output_per_s?: number;
  /** The calls (`call_id`) the agent runs in the foreground now and can move to the background
   *  ("Run in background"), as its worker last reported; absent: none. */
  foreground_calls?: string[];
  /** What the agent waits on now ("Retrying 3/10 (529), next in 8 s" in the activity line), as
   *  its worker last reported; absent: none. */
  activity?: Activity;
  /** Where the agent works now when it is not the session's folder (SPEC 0.267), as its worker
   *  last reported; absent: the session's folder. */
  agent_cwd?: string;
  /** What the agent offers for its model and thinking level, as its worker last reported while
   *  the agent runs (SPEC 0.281); absent: none. */
  agent_options?: AgentOption[];
  /** The agent's settings other than its model the user chose, category -> value
   *  (`agent.agent_config`, SPEC 0.281: an ACP agent's `thought_level`); absent: its defaults. */
  agent_config?: Record<string, string>;
  /** When the user made it a favorite (favorites are per user); absent: not one. */
  favorite_at?: string;
  /** When the user muted it (mutes are per user); absent: not muted. */
  muted_at?: string;
  /** When the user last wrote to it, else when it was made (per user); absent: none. */
  input_at?: string;
  /** When it was paused (SPEC §17.3), then, once the hub itself stopped its agent for the
   *  pause, when it did; absent: not paused. */
  paused_at?: string;
  /** The model hqc starts the agent with (`agent.model`); absent: the runtime's default. */
  model?: string;
  /** The model provider the agent runs on (`agent.provider`, SPEC 0.144); absent: the
   *  runtime's own endpoint and `model`. */
  provider?: ProviderRef;
  /** The owner gave the agent their Chrome (`agent.browser`, SPEC 0.148); absent: no browser. */
  browser?: boolean;
  /** The agent's runtime (`agent.runtime`, SPEC §3 Agent): `claude_code`, or `acp` with
   *  `acp_agent`, an agent of the worker's `worker.toml` (SPEC §8.2). */
  runtime?: string;
  acp_agent?: string;
  /** Only on a room (a session with no worker whose agents are member sessions): which of the
   *  owner's and the agents' messages wake the agents. */
  room_mode?: RoomMode;
  /** Only on a room's member session: the room. */
  room_id?: Uuid;
  /** The move to another machine under way or failed; absent: none. */
  move?: SessionMove;
  /** The trigger the session is armed with; absent: none. */
  trigger?: SessionTrigger;
}

/** A session's approver as the session object names it (SPEC 0.300). */
export interface ApproverInfo {
  id: Uuid;
  address: string | null;
  title: string | null;
}

/** A session's provider as the session object names it. */
export interface ProviderRef {
  id: Uuid;
  label: string;
}

/** A model provider of the owner (SPEC §3 Provider, since 0.144): `GET /api/providers`. Any
 *  worker runs it (SPEC 0.370). */
export interface ModelProvider {
  id: Uuid;
  name: string;
  label: string;
  base_url: string;
  model: string;
  context_tokens?: number;
}

export function parseModelProvider(v: unknown): ModelProvider {
  const o = obj(v, 'provider');
  return {
    id: str(o, 'id'),
    name: str(o, 'name'),
    label: str(o, 'label'),
    base_url: str(o, 'base_url'),
    model: str(o, 'model'),
    context_tokens: optNum(o, 'context_tokens'),
  };
}

/** A remote MCP server of the owner (SPEC 0.235, iteration 7): `GET /api/mcp/servers`. The
 *  hub relays its tools to the agents of `all_projects` or of `project_ids` as
 *  `mcp__<name>__<tool>`; header values are write-only, only their names come back. */
export interface McpServer {
  id: Uuid;
  name: string;
  url: string;
  header_names: string[];
  timeout_s: number;
  all_projects: boolean;
  project_ids: Uuid[];
  /** `unknown`: not reached yet (also a status this client does not know); `sign_in`: an OAuth
   *  server to sign in to (again). */
  status: 'ok' | 'failing' | 'sign_in' | 'unknown';
  last_error?: string;
  /** Its tools' names, as it last listed them. */
  tools: string[];
  instructions?: string;
  /** How the hub signs in to it (T65): headers it keeps, or OAuth. */
  auth: 'headers' | 'oauth';
  /** With OAuth: the hub holds a token for it. */
  signed_in: boolean;
  oauth_client_id?: string;
  oauth_scope?: string;
}

export const MCP_STATUSES = ['ok', 'failing', 'sign_in'] as const;

/** An MCP server a worker's `worker.toml` declares for one of its environments (SPEC 0.262,
 *  iteration 9): read-only here, as `GET /api/mcp/servers` `local[]` lists it. */
export interface LocalMcpServer {
  name: string;
  worker_id: Uuid;
  worker_name: string;
  environment: string;
}

export function parseLocalMcpServer(v: unknown): LocalMcpServer {
  const o = obj(v, 'local mcp server');
  return {
    name: str(o, 'name'),
    worker_id: str(o, 'worker_id'),
    worker_name: str(o, 'worker_name'),
    environment: str(o, 'environment'),
  };
}

/** `GET /api/mcp/servers`: the hub's servers and (SPEC 0.262) those of the owner's machines. */
export interface McpServerList {
  servers: McpServer[];
  local: LocalMcpServer[];
}

export function parseMcpServer(v: unknown): McpServer {
  const o = obj(v, 'mcp server');
  return {
    id: str(o, 'id'),
    name: str(o, 'name'),
    url: str(o, 'url'),
    header_names: optStrArr(o, 'header_names') ?? [],
    timeout_s: num(o, 'timeout_s'),
    all_projects: optBool(o, 'all_projects') ?? false,
    project_ids: optStrArr(o, 'project_ids') ?? [],
    status: tolerantEnum(o, 'status', MCP_STATUSES),
    last_error: optStr(o, 'last_error'),
    tools: optStrArr(o, 'tools') ?? [],
    instructions: optStr(o, 'instructions'),
    auth: optStr(o, 'auth') === 'oauth' ? 'oauth' : 'headers',
    signed_in: optBool(o, 'signed_in') ?? false,
    oauth_client_id: optStr(o, 'oauth_client_id'),
    oauth_scope: optStr(o, 'oauth_scope'),
  };
}

/** A skill of the owner (SPEC 0.245, iteration 8): `GET /api/skills`. The agents of
 *  `all_projects` or of `project_ids` get it as `hqc:<name>` on workers with `hub_skills`.
 *  The same list holds the owner's agents (`kind: 'agent'`): a Claude Code agent definition, one
 *  `.md` file with frontmatter, which the sessions of those projects get as `hqc:<name>` the
 *  same way; for it `files` is 1 and `allowed_tools` empty. A hub that sends no `kind` has
 *  skills only. */
export interface Skill {
  id: Uuid;
  kind: 'skill' | 'agent';
  name: string;
  description?: string;
  /** `allowed-tools` of its `SKILL.md`: these run without a permission card while it is active. */
  allowed_tools: string[];
  sha256: string;
  /** Bytes, unpacked. */
  size: number;
  /** How many files it has. */
  files: number;
  all_projects: boolean;
  project_ids: Uuid[];
  updated_at: string;
}

export function parseSkill(v: unknown): Skill {
  const o = obj(v, 'skill');
  return {
    id: str(o, 'id'),
    kind: optStr(o, 'kind') === 'agent' ? 'agent' : 'skill',
    name: str(o, 'name'),
    description: optStr(o, 'description'),
    allowed_tools: optStrArr(o, 'allowed_tools') ?? [],
    sha256: str(o, 'sha256'),
    size: optNum(o, 'size') ?? 0,
    files: optNum(o, 'files') ?? 0,
    all_projects: optBool(o, 'all_projects') ?? false,
    project_ids: optStrArr(o, 'project_ids') ?? [],
    updated_at: str(o, 'updated_at'),
  };
}

/** A file of a skill: `GET /api/skills/{id}/files`. */
export interface SkillFile {
  path: string;
  size: number;
  executable?: boolean;
}

/** A slash command of the runtime (`command_info`, SPEC 0.162). */
export interface SlashCommand {
  name: string;
  /** One line on what it does. */
  description?: string;
  /** What it takes after the name, e.g. `[--force]`. */
  argument_hint?: string;
}

export const ROOM_MODES = ['conversation', 'council'] as const;
/** A room's mode: in `conversation` an agent's post wakes the other agents too; in `council`
 *  only the owner's message wakes them, all at once. */
export type RoomMode = (typeof ROOM_MODES)[number];

/** `spawned_by` of a session: the spawning session and its address. */
export interface SpawnedBy {
  session_id: Uuid;
  address: string;
}

export function parseMe(v: unknown): Me {
  const o = obj(v, 'me');
  return {
    id: str(o, 'id'),
    email: str(o, 'email'),
    display_name: optStr(o, 'display_name'),
    personal_project_id: str(o, 'personal_project_id'),
    timezone: optStr(o, 'timezone'),
    theme: oneOf(o, 'theme', THEME_NAMES) ?? 'warm',
    look: oneOf(o, 'look', LOOK_NAMES) ?? 'spacious',
    thinking: oneOf(o, 'thinking', FEED_THINKING_NAMES) ?? 'separate',
    project_sort: oneOf(o, 'project_sort', PROJECT_SORT_NAMES) ?? 'custom',
    new_session_project_id: optStr(o, 'new_session_project_id') ?? null,
    quick_messages: optStrArr(o, 'quick_messages') ?? [],
    reactions: (present(o, 'reactions') ? arr(o, 'reactions') : []).flatMap((r) => (isObj(r) && typeof r.emoji === 'string' && typeof r.meaning === 'string' ? [{ emoji: r.emoji, meaning: r.meaning, quiet: r.quiet === true }] : [])),
    agent_reactions: (present(o, 'agent_reactions') ? arr(o, 'agent_reactions') : []).flatMap((r) => (isObj(r) && typeof r.emoji === 'string' && typeof r.meaning === 'string' ? [{ emoji: r.emoji, meaning: r.meaning }] : [])),
    agent_reactions_enabled: optBool(o, 'agent_reactions_enabled') ?? true,
    task_tools: optBool(o, 'task_tools') ?? false,
    notify_requests: optBool(o, 'notify_requests') ?? true,
    notify_questions: optBool(o, 'notify_questions') ?? true,
    notify_finished: optBool(o, 'notify_finished') ?? true,
    dictation_stop_phrase: optStr(o, 'dictation_stop_phrase') ?? '',
    models: optStrArr(o, 'models') ?? [],
    limit_notice_percent: optNum(o, 'limit_notice_percent'),
    voice_input: present(o, 'voice_input') ? { sample_rate: num(obj(o.voice_input, 'voice_input'), 'sample_rate') } : undefined,
  };
}

/** A value of `values`; absent or one this build does not know: undefined. */
function oneOf<T extends string>(o: Obj, k: string, values: readonly T[]): T | undefined {
  const v = optStr(o, k);
  return (values as readonly string[]).includes(v ?? '') ? (v as T) : undefined;
}

/** A scheduled message (SPEC §3 ScheduledMessage, §16): exactly one of `cron` and `at`. */
export interface Schedule {
  id: Uuid;
  session_id: Uuid;
  cron?: string;
  at?: string;
  timezone: string;
  message: string;
  enabled: boolean;
  catch_up: boolean;
  /** Absent when it will not run again (an `at` that ran). */
  next_run?: string;
  last_run?: string;
}

export function parseSchedule(v: unknown): Schedule {
  const o = obj(v, 'schedule');
  return {
    id: str(o, 'id'),
    session_id: str(o, 'session_id'),
    cron: optStr(o, 'cron'),
    at: optStr(o, 'at'),
    timezone: str(o, 'timezone'),
    message: str(o, 'message'),
    enabled: bool(o, 'enabled'),
    catch_up: bool(o, 'catch_up'),
    next_run: optStr(o, 'next_run'),
    last_run: optStr(o, 'last_run'),
  };
}

export function parseScheduleList(v: unknown): Schedule[] {
  return arr(obj(v, 'schedule list'), 'schedules').map(parseSchedule);
}

export function parseSessionInfo(v: unknown): SessionInfo {
  const o = obj(v, 'session');
  const agent: Obj = present(o, 'agent') ? obj(o.agent, 'agent') : {};
  return {
    id: str(o, 'id'),
    project_id: str(o, 'project_id'),
    workspace_id: optStr(o, 'workspace_id'),
    worker_id: optStr(o, 'worker_id'),
    cwd: optStr(o, 'cwd') ?? '.',
    title: str(o, 'title'),
    slug: str(o, 'slug'),
    state: tolerantEnum(o, 'state', SESSION_STATES),
    queue_len: num(o, 'queue_len'),
    unread: num(o, 'unread'),
    last_seq: num(o, 'last_seq'),
    last_read_seq: num(o, 'last_read_seq'),
    archived: bool(o, 'archived'),
    archived_at: optStr(o, 'archived_at'),
    created_at: str(o, 'created_at'),
    updated_at: str(o, 'updated_at'),
    system: optBool(o, 'system') ?? false,
    held_by: optHeldBy(o),
    commands: optStrArr(o, 'commands'),
    command_info: present(o, 'command_info')
      ? arr(o, 'command_info').map((c, i) => {
          const p = obj(c, `command_info[${i}]`);
          return { name: str(p, 'name'), description: optStr(p, 'description'), argument_hint: optStr(p, 'argument_hint') };
        })
      : undefined,
    spawned_by: optSpawnedBy(o),
    permission_mode: optPermissionMode(o, 'permission_mode'),
    effective_permission_mode: optPermissionMode(o, 'effective_permission_mode'),
    approver: parseApproverInfo(o),
    approver_for: optNum(o, 'approver_for'),
    subagents: optNum(o, 'subagents'),
    background_tasks: optNum(o, 'background_tasks'),
    background_quiet: optBool(o, 'background_quiet'),
    output_per_s: optNum(o, 'output_per_s'),
    foreground_calls: optStrArr(o, 'foreground_calls'),
    activity: optActivity(o),
    agent_cwd: optStr(o, 'agent_cwd'),
    agent_options: optAgentOptions(o, 'agent_options'),
    favorite_at: optStr(o, 'favorite_at'),
    muted_at: optStr(o, 'muted_at'),
    input_at: optStr(o, 'input_at'),
    paused_at: optStr(o, 'paused_at'),
    model: optStr(agent, 'model'),
    agent_config: optStrMap(agent, 'agent_config'),
    runtime: optStr(agent, 'runtime'),
    acp_agent: optStr(agent, 'acp_agent'),
    provider: optProviderRef(agent),
    browser: optBool(agent, 'browser') || undefined,
    room_mode: oneOf(o, 'room_mode', ROOM_MODES),
    room_id: optStr(o, 'room_id'),
    move: optMove(o),
    trigger: optTrigger(o),
  };
}

/** A choice an agent offers for a setting of its own (SPEC 0.281; an ACP agent's select config
 *  option): its model or its thinking level. */
export interface AgentOption {
  /** The agent's id of it. */
  id: string;
  /** `model` or `thought_level`. */
  category: string;
  name?: string;
  /** The value set now; absent: not told. */
  current?: string;
  values: { value: string; name?: string; description?: string }[];
}

/** `agent_options` (or an agent's `config`): an entry or a value that does not read is left out,
 *  so the rest still shows; absent or empty: none. */
export function optAgentOptions(o: Obj, k: string): AgentOption[] | undefined {
  if (!present(o, k) || !Array.isArray(o[k])) return undefined;
  const out: AgentOption[] = [];
  for (const e of o[k] as unknown[]) {
    if (!e || typeof e !== 'object') continue;
    const x = e as Obj;
    if (typeof x.id !== 'string' || typeof x.category !== 'string' || !Array.isArray(x.values)) continue;
    const values = (x.values as unknown[]).flatMap((v) => {
      if (!v || typeof v !== 'object') return [];
      const y = v as Obj;
      if (typeof y.value !== 'string') return [];
      return [{
        value: y.value,
        name: typeof y.name === 'string' ? y.name : undefined,
        description: typeof y.description === 'string' ? y.description : undefined,
      }];
    });
    if (!values.length) continue;
    out.push({
      id: x.id,
      category: x.category,
      name: typeof x.name === 'string' ? x.name : undefined,
      current: typeof x.current === 'string' ? x.current : undefined,
      values,
    });
  }
  return out.length ? out : undefined;
}

/** An object of strings; other values are left out; absent or empty: undefined. */
function optStrMap(o: Obj, k: string): Record<string, string> | undefined {
  if (!present(o, k)) return undefined;
  const m = obj(o[k], k);
  const out: Record<string, string> = {};
  for (const [key, v] of Object.entries(m)) if (typeof v === 'string') out[key] = v;
  return Object.keys(out).length ? out : undefined;
}

function optProviderRef(agent: Obj): ProviderRef | undefined {
  if (!present(agent, 'provider')) return undefined;
  const p = obj(agent.provider, 'provider');
  return { id: str(p, 'id'), label: str(p, 'label') };
}

/** `cost_tokens` of a usage; a malformed one is dropped, the line then weighs its own tokens. */
function optCostTokens(o: Obj): Usage['cost_tokens'] {
  const c = o.cost_tokens;
  if (!isObj(c)) return undefined;
  const { input, output, cache_read, cache_write } = c;
  const counts = [input, output, cache_read, cache_write];
  if (!counts.every((n) => typeof n === 'number' && Number.isFinite(n))) return undefined;
  return { input, output, cache_read, cache_write } as NonNullable<Usage['cost_tokens']>;
}

function optSpawnedBy(o: Obj): SpawnedBy | undefined {
  if (!present(o, 'spawned_by')) return undefined;
  const p = obj(o.spawned_by, 'spawned_by');
  return { session_id: str(p, 'session_id'), address: str(p, 'address') };
}

export type UsageStep = 'hour' | 'day' | 'week' | 'month';

/** `GET /api/usage` (SPEC §6 "Usage"): what the owner's sessions spent and how long their agents
 *  worked over a period. */
export interface UsageReport {
  /** How long one column is. */
  step: UsageStep;
  /** The start of each column, oldest first; the last one is the current one. */
  columns: string[];
  /** The projects of `sessions`, by name. */
  projects: { id: string; name: string }[];
  /** The sessions of `cells`; `project` is an index in `projects`, `title` the slug of a
   *  session without one. */
  sessions: { id: string; project: number; title: string }[];
  cells: UsageCell[];
  /** One per model of the whole period. */
  models: UsageModel[];
  /** What one model spent in one column: indexes in `models` and `columns`; `cost_usd` is 0 for a
   *  model whose price is not known. */
  model_cells: { model: number; column: number; cost_usd: number; tokens: number }[];
  /** The whole period by the hour of the day, 24 of them. */
  hours: { cost_usd: number; tokens: number; work_ms: number }[];
}

/** What one session spent and how long its agent worked in one column. */
export interface UsageCell {
  /** Index in `sessions`. */
  session: number;
  /** Index in `columns`. */
  column: number;
  /** At API prices, without what a model whose price is not known spent. */
  cost_usd: number;
  /** Of every kind, summed. */
  tokens: number;
  work_ms: number;
}

export interface UsageModel {
  /** Absent when the runtime did not name it. */
  model?: string;
  tokens: CostTokens;
  /** At API prices; absent for a model whose price is not known. */
  cost_usd?: number;
  /** `cost_usd` by what it was paid for, in dollars. A cost with no tokens or no price to split it
   *  by is left out, so the parts may sum up to less; absent when nothing could be split. */
  cost_parts?: CostTokens;
}

export function parseUsageReport(v: unknown): UsageReport {
  const o = obj(v, 'usage report');
  const kinds = (p: Obj): CostTokens => ({
    input: num(p, 'input'),
    output: num(p, 'output'),
    cache_read: num(p, 'cache_read'),
    cache_write: num(p, 'cache_write'),
  });
  return {
    step: oneOf(o, 'step', ['hour', 'day', 'week', 'month']) ?? 'day',
    columns: arr(o, 'columns').map(String),
    projects: arr(o, 'projects').map((x) => {
      const p = obj(x, 'usage project');
      return { id: str(p, 'id'), name: str(p, 'name') };
    }),
    sessions: arr(o, 'sessions').map((x) => {
      const p = obj(x, 'usage session');
      return { id: str(p, 'id'), project: num(p, 'project'), title: str(p, 'title') };
    }),
    cells: arr(o, 'cells').map((x) => {
      const p = obj(x, 'usage cell');
      return {
        session: num(p, 'session'),
        column: num(p, 'column'),
        cost_usd: num(p, 'cost_usd'),
        tokens: num(p, 'tokens'),
        work_ms: num(p, 'work_ms'),
      };
    }),
    models: arr(o, 'models').map((x) => {
      const p = obj(x, 'usage model');
      return {
        model: optStr(p, 'model'),
        tokens: kinds(obj(p.tokens, 'tokens')),
        cost_usd: optNum(p, 'cost_usd'),
        cost_parts: present(p, 'cost_parts') ? kinds(obj(p.cost_parts, 'cost_parts')) : undefined,
      };
    }),
    model_cells: arr(o, 'model_cells').map((x) => {
      const p = obj(x, 'usage model cell');
      return { model: num(p, 'model'), column: num(p, 'column'), cost_usd: num(p, 'cost_usd'), tokens: num(p, 'tokens') };
    }),
    hours: arr(o, 'hours').map((x) => {
      const p = obj(x, 'usage hour');
      return { cost_usd: num(p, 'cost_usd'), tokens: num(p, 'tokens'), work_ms: num(p, 'work_ms') };
    }),
  };
}

/** `{sessions: [...]}` of `GET /api/projects/{id}/sessions`. */
export function parseSessionList(v: unknown): SessionInfo[] {
  return arr(obj(v, 'session list'), 'sessions').map(parseSessionInfo);
}

export const LIST_MODE_NAMES = ['state', 'recent', 'custom'] as const;
/** How a project's session list is ordered (T50): by state, by recency, or the user's own. */
export type ListMode = (typeof LIST_MODE_NAMES)[number];

/** `GET/PUT /api/projects/{id}/session_order` (T50): the user's order of a project's list,
 *  every unarchived session in it, the ones not placed yet first. */
export interface SessionOrder {
  mode: ListMode;
  session_ids: Uuid[];
  /** The user's sections of the list (SPEC 0.280), in their order; absent in an older reply. */
  sections: SessionSection[];
}

/** A section of a project's session list (SPEC §6, since 0.280): a named folder of the user's,
 *  one level deep; `session_ids` its unarchived sessions in the list's order. */
export interface SessionSection {
  id: Uuid;
  name: string;
  session_ids: Uuid[];
}

/** The longest name of a section, in characters, and the most sections in one project's list
 *  (SPEC §6). */
export const MAX_SECTION_NAME = 64;
export const MAX_SECTIONS = 50;

function idList(o: Obj, what: string): Uuid[] {
  return arr(o, 'session_ids').map((x, i) => {
    if (typeof x !== 'string') throw new ProtoError(`${what}: session_ids[${i}] is not a string`);
    return x;
  });
}

export function parseSessionOrder(v: unknown): SessionOrder {
  const o = obj(v, 'session order');
  return {
    mode: oneOf(o, 'mode', LIST_MODE_NAMES) ?? 'state',
    session_ids: idList(o, 'session order'),
    sections: present(o, 'sections')
      ? arr(o, 'sections').map((x) => {
          const sec = obj(x, 'section');
          return { id: str(sec, 'id'), name: str(sec, 'name'), session_ids: idList(sec, 'section') };
        })
      : [],
  };
}

/** A project (SPEC §3 Project, §6). */
export interface Project {
  id: Uuid;
  name: string;
  slug: string;
  description: string;
  default_workspace_id?: Uuid;
  /** The user's implicit project: neither renamed nor deleted. */
  is_personal: boolean;
  /** Stored, or picked by the hub by a hash of the id (T49). */
  color: ProjectColor;
  /** Absent: the first letters of the name. */
  icon?: ProjectIcon;
  created_at: string;
  /** When the user made it a favorite; absent: not one. */
  favorite_at?: string;
  /** Since when it is archived: off the project bar, found by its search. */
  archived_at?: string;
  /** The texts the chat's quick-message button sends to the agent, in the user's order. */
  quick_messages: string[];
}

/** A project's icon (T49); `url` of an image changes with the image. */
export type ProjectIcon = { kind: 'emoji' | 'letters'; value: string } | { kind: 'image'; url: string };

function optProjectIcon(o: Obj): ProjectIcon | undefined {
  if (!present(o, 'icon')) return undefined;
  const i = obj(o.icon, 'icon');
  const kind = optStr(i, 'kind');
  if (kind === 'emoji' || kind === 'letters') return { kind, value: str(i, 'value') };
  if (kind === 'image') return { kind, url: str(i, 'url') };
  // A kind this build does not know: the letters.
  return undefined;
}

export function parseProject(v: unknown): Project {
  const o = obj(v, 'project');
  return {
    id: str(o, 'id'),
    name: str(o, 'name'),
    slug: str(o, 'slug'),
    description: optStr(o, 'description') ?? '',
    default_workspace_id: optStr(o, 'default_workspace_id'),
    is_personal: bool(o, 'is_personal'),
    color: oneOf(o, 'color', PROJECT_COLOR_NAMES) ?? 'teal',
    icon: optProjectIcon(o),
    created_at: str(o, 'created_at'),
    favorite_at: optStr(o, 'favorite_at'),
    archived_at: optStr(o, 'archived_at'),
    quick_messages: optStrArr(o, 'quick_messages') ?? [],
  };
}

/** `{favorite_at}` of `PUT /api/sessions/{id}/favorite` and `PUT /api/projects/{id}/favorite`. */
export function parseFavorite(v: unknown): string {
  return str(obj(v, 'favorite'), 'favorite_at');
}

/** `{muted_at}` of `PUT /api/sessions/{id}/mute`. */
export function parseMuted(v: unknown): string {
  return str(obj(v, 'mute'), 'muted_at');
}

/** `{last_read_seq, unread}` of `PUT /api/sessions/{id}/unread`. */
export function parseMarkedUnread(v: unknown): { last_read_seq: number; unread: number } {
  const o = obj(v, 'unread');
  return { last_read_seq: num(o, 'last_read_seq'), unread: num(o, 'unread') };
}

/** `{hook_url, note?}` of `POST /api/sessions/{id}/trigger/url`. */
export function parseTriggerUrl(v: unknown): TriggerUrl {
  const o = obj(v, 'trigger url');
  return { hook_url: str(o, 'hook_url'), note: optStr(o, 'note') };
}

/** `{projects: [...]}` of `GET /api/projects` (`?archived=1`: the archived ones). */
export function parseProjectList(v: unknown): Project[] {
  return arr(obj(v, 'project list'), 'projects').map(parseProject);
}

/** A workspace (SPEC §3 Workspace): a folder on a worker, in one project. */
export interface Workspace {
  id: Uuid;
  project_id: Uuid;
  worker_id: Uuid;
  /** Canonical, as the worker reported it. */
  path: string;
  label: string;
  /** The environment the worker's bindings give the folder (T43; a display, the worker decides). */
  environment: string;
  /** `dir` | `clone` (T45) | `worktree` (T46). */
  kind: string;
  /** A worktree's origin, a workspace of the same project and worker (T46). */
  origin_workspace_id?: Uuid;
  /** The branch a clone was asked for, or the worktree's (T46). */
  branch?: string;
  /** A worktree hqc_spawn made for the session it started (T47). */
  ephemeral: boolean;
  /** Ephemeral, ready and without a session that is not archived: shown for deletion, which
   *  the user confirms (T47, SPEC §13.2). */
  marked_for_deletion: boolean;
  /** hqc made the folder (T45): deleting the workspace can delete it. */
  created_by_hqc: boolean;
  /** Its Claude Code sessions are mirrored (imported from VS Code, SPEC §9). */
  mirror_enabled: boolean;
  /** How many hqc allow rules the folder has (T48). */
  hqc_rules: number;
  /** `creating` while the worker clones, `failed` with `error` when it could not (T45). */
  state: WorkspaceState | Unknown;
  error?: string;
  /** The worker reported the folder gone from its disk (SPEC 0.282): no session starts in it,
   *  and removing it deletes only the record. */
  missing: boolean;
  /** The web page of the repository the folder is a clone of, as its worker last reported it. */
  repository?: string;
  created_at: string;
}

export const WORKSPACE_STATES = ['creating', 'ready', 'failed'] as const;
export type WorkspaceState = (typeof WORKSPACE_STATES)[number];

export function parseWorkspace(v: unknown): Workspace {
  const o = obj(v, 'workspace');
  return {
    id: str(o, 'id'),
    project_id: str(o, 'project_id'),
    worker_id: str(o, 'worker_id'),
    path: str(o, 'path'),
    label: optStr(o, 'label') ?? '',
    environment: optStr(o, 'environment') ?? 'default',
    kind: str(o, 'kind'),
    origin_workspace_id: optStr(o, 'origin_workspace_id'),
    branch: optStr(o, 'branch'),
    ephemeral: o.ephemeral === true,
    marked_for_deletion: o.marked_for_deletion === true,
    created_by_hqc: o.created_by_hqc === true,
    mirror_enabled: o.mirror_enabled === true,
    hqc_rules: optNum(o, 'hqc_rules') ?? 0,
    // A hub before T45 sends none: every folder it knows exists.
    state: present(o, 'state') ? tolerantEnum(o, 'state', WORKSPACE_STATES) : 'ready',
    error: optStr(o, 'error'),
    missing: o.missing === true,
    repository: optStr(o, 'repository'),
    created_at: str(o, 'created_at'),
  };
}

/** `GET /api/workspaces/{id}/inspect` (T45): what deleting a folder hqc created would lose. */
export interface WorkspaceInspection {
  /** Not a git folder: nothing to warn about but the folder itself. */
  git: boolean;
  /** Paths with uncommitted changes (at most 200 of `dirty_count`). */
  dirty: string[];
  dirty_count: number;
  /** Local branches with commits on no remote branch; of a worktree only its own (T46). */
  unpushed: { branch: string; commits: number }[];
}

export function parseWorkspaceInspection(v: unknown): WorkspaceInspection {
  const o = obj(v, 'inspection');
  const dirty = arr(o, 'dirty').filter((s): s is string => typeof s === 'string');
  return {
    git: o.git === true,
    dirty,
    dirty_count: optNum(o, 'dirty_count') ?? dirty.length,
    unpushed: arr(o, 'unpushed').map((e, i) => {
      const u = obj(e, `unpushed[${i}]`);
      return { branch: str(u, 'branch'), commits: num(u, 'commits') };
    }),
  };
}

/** One of hqc's allow rules of a workspace (T48). */
export interface WorkspaceRule {
  id: Uuid;
  rule: string;
  created_at: string;
}

/** `{rules: [...]}` of `GET`/`POST /api/workspaces/{id}/rules`, newest first. */
export function parseWorkspaceRuleList(v: unknown): WorkspaceRule[] {
  return arr(obj(v, 'rule list'), 'rules').map((e, i) => {
    const o = obj(e, `rules[${i}]`);
    return { id: str(o, 'id'), rule: str(o, 'rule'), created_at: str(o, 'created_at') };
  });
}

function parseSecretAsked(o: Obj): SecretAsked {
  return {
    name: str(o, 'name'),
    kind: strictEnum(o, 'kind', ['secret', 'ssh_key'] as const),
    vault: optStr(o, 'vault'),
    vault_field: optStr(o, 'vault_field'),
    reads_vault: optBool(o, 'reads_vault'),
  };
}

function parseSuggestions(o: Obj, key: string): RuleSuggestion[] {
  return arr(o, key).map((e, i) => {
    const s = obj(e, `${key}[${i}]`);
    return { part: str(s, 'part'), rule: optStr(s, 'rule') };
  });
}

/** The rules of one file the worker read (T48): `worker.toml`, `worker.toml
 *  [environments.<name>]`, `~/.claude/settings.json`, `.claude/settings.json` (an environment
 *  with `project_settings`), `.claude/settings.local.json`. */
export interface RuleSource {
  source: string;
  allow: string[];
  deny: string[];
  ask: string[];
  error?: string;
}

export const VERDICTS = ['deny', 'allow', 'ask'] as const;
export type Verdict = (typeof VERDICTS)[number] | Unknown;

/** How the worker's matcher decides a command or tool in the folder. */
export interface CheckResult {
  verdict: Verdict;
  rule?: string;
  source?: string;
  parts: number;
  uncovered: number;
  suggestions: RuleSuggestion[];
}

/** `GET /api/workspaces/{id}/permissions` (the worker's `permissions.inspect`, T48). */
export interface WorkspacePermissions {
  mode: PermissionMode;
  allow_auto: boolean;
  sources: RuleSource[];
  hqc: string[];
  check?: CheckResult;
}

export function parseWorkspacePermissions(v: unknown): WorkspacePermissions {
  const o = obj(v, 'permissions');
  const strs = (x: Obj, k: string) =>
    present(x, k) ? arr(x, k).filter((s): s is string => typeof s === 'string') : [];
  const c = present(o, 'check') ? obj(o.check, 'check') : undefined;
  return {
    mode: optPermissionMode(o, 'mode') ?? 'ask',
    allow_auto: o.allow_auto !== false,
    sources: arr(o, 'sources').map((e, i) => {
      const s = obj(e, `sources[${i}]`);
      return { source: str(s, 'source'), allow: strs(s, 'allow'), deny: strs(s, 'deny'), ask: strs(s, 'ask'), error: optStr(s, 'error') };
    }),
    hqc: strs(o, 'hqc'),
    check: c && {
      verdict: tolerantEnum(c, 'verdict', VERDICTS),
      rule: optStr(c, 'rule'),
      source: optStr(c, 'source'),
      parts: num(c, 'parts'),
      uncovered: optNum(c, 'uncovered') ?? 0,
      suggestions: present(c, 'suggestions') ? parseSuggestions(c, 'suggestions') : [],
    },
  };
}

/** `{workspaces: [...]}` of `GET /api/workspaces?project_id=`. */
export function parseWorkspaceList(v: unknown): Workspace[] {
  return arr(obj(v, 'workspace list'), 'workspaces').map(parseWorkspace);
}

/** A folder of `GET /api/workers/{id}/dirs` (the worker's `fs.list_dirs`, SPEC §5.3). */
export interface DirEntry {
  name: string;
  path: string;
}

/** What a move of the session to another machine carries and what it leaves (`GET
 *  /api/sessions/{id}/move/size`): the conversation moves, the folder of the subagents' histories
 *  and saved outputs is deleted on the old machine. */
export interface MoveSize {
  transcript_bytes: number;
  folder_bytes: number;
}

export function parseMoveSize(v: unknown): MoveSize {
  const o = obj(v, 'move size');
  return { transcript_bytes: num(o, 'transcript_bytes'), folder_bytes: num(o, 'folder_bytes') };
}

export function parseDirList(v: unknown): DirEntry[] {
  return arr(obj(v, 'dir list'), 'entries').map((e, i) => {
    const o = obj(e, `entries[${i}]`);
    return { name: str(o, 'name'), path: str(o, 'path') };
  });
}

/** A folder with Claude Code sessions (`GET /api/workers/{id}/candidates`, SPEC §9.1). */
export interface Candidate {
  path: string;
  sessions_count: number;
  last_active: string;
}

export function parseCandidateList(v: unknown): Candidate[] {
  return arr(obj(v, 'candidate list'), 'candidates').map((e, i) => {
    const o = obj(e, `candidates[${i}]`);
    return { path: str(o, 'path'), sessions_count: num(o, 'sessions_count'), last_active: str(o, 'last_active') };
  });
}

/** The extra fields of `409 workspace_conflict`: the workspace that holds the folder. */
export interface WorkspaceConflict {
  existing_workspace_id: Uuid;
  existing_project_id: Uuid;
  existing_path: string;
}

/** `null` unless `v` is a `workspace_conflict` body. */
export function parseWorkspaceConflict(v: unknown): WorkspaceConflict | null {
  if (typeof v !== 'object' || v === null || (v as Obj).error !== 'workspace_conflict') return null;
  const o = v as Obj;
  return {
    existing_workspace_id: str(o, 'existing_workspace_id'),
    existing_project_id: str(o, 'existing_project_id'),
    existing_path: str(o, 'existing_path'),
  };
}

/** `GET /api/sessions/{id}/subagents/{task_id}/history` (since 0.181): what a subagent has
 *  done, from its transcript on the worker: its last 200 events, oldest first, without `seq`;
 *  `truncated` when it did more. `continues`: asked with `?after=`, the events are only the
 *  ones after that event, to append to the page shown; absent, the whole page. */
export interface SubagentHistory {
  events: HqcEvent[];
  truncated: boolean;
  continues?: boolean;
  /** The subagent's task, its prompt: on a whole page only (`continues` has none). */
  task?: string;
}

export function parseSubagentHistory(v: unknown): SubagentHistory {
  const o = obj(v, 'subagent history');
  return {
    events: arr(o, 'events').map(parseEvent),
    truncated: bool(o, 'truncated'),
    continues: optBool(o, 'continues'),
    task: optStr(o, 'task'),
  };
}

/** `{events: [...], last_seq}` of `GET /api/sessions/{id}/events`; events stay raw so that
 *  one bad event does not hide the page. */
export function parseEventPage(v: unknown): { events: unknown[]; last_seq: number } {
  const o = obj(v, 'event page');
  return { events: arr(o, 'events'), last_seq: num(o, 'last_seq') };
}

/** A message the owner wrote (`GET /api/sessions/{id}/own_messages`, SPEC §6); `cut`: `text` is
 *  only its start, the event at `seq` has all of it. */
export interface OwnMessage {
  seq: number;
  ts: string;
  text: string;
  cut?: boolean;
}

export function parseOwnMessages(v: unknown): OwnMessage[] {
  return arr(obj(v, 'own messages'), 'messages').map((x, i) => {
    const m = obj(x, `messages[${i}]`);
    return { seq: num(m, 'seq'), ts: str(m, 'ts'), text: str(m, 'text'), cut: optBool(m, 'cut') };
  });
}

/** One hit of `GET /api/search` (SPEC §15): an event's text, or the session's title (no
 *  `seq`). */
export interface SearchHit {
  session_id: Uuid;
  address: string;
  title: string;
  archived: boolean;
  seq?: number;
  type?: string;
  ts: string;
  snippet: string;
  /** The hits of the query (with the same filters) in this hit's session. */
  session_hits: number;
  /** The worker the session runs on, as `GET /api/workers` names it. */
  worker_name?: string;
  /** The id of the session's transcript in its runtime. */
  runtime_session_id?: string;
}

/** What a hit is, by the type of its event (`kind=` of the search). */
export const SEARCH_KINDS = ['message', 'command', 'output', 'answer'] as const;
export type SearchKind = (typeof SEARCH_KINDS)[number];

export interface SearchCount {
  hits: number;
  sessions: number;
}

/** The hits and sessions of a whole query: all (title hits too) and of each kind. */
export type SearchCounts = Record<'all' | SearchKind, SearchCount>;

export interface SearchPage {
  results: SearchHit[];
  next_cursor?: string;
  /** The words of the page's hits the query found besides the words typed: other forms, the
   *  similar words of a fuzzy query. */
  also: string[];
  /** On the first page only. */
  counts?: SearchCounts;
}

export function parseSearchPage(v: unknown): SearchPage {
  const o = obj(v, 'search page');
  const results = arr(o, 'results').map((r) => {
    const h = obj(r, 'search hit');
    return {
      session_id: str(h, 'session_id'),
      address: str(h, 'address'),
      title: str(h, 'title'),
      archived: bool(h, 'archived'),
      seq: optNum(h, 'seq'),
      type: optStr(h, 'type'),
      ts: str(h, 'ts'),
      snippet: str(h, 'snippet'),
      session_hits: num(h, 'session_hits'),
      worker_name: optStr(h, 'worker_name'),
      runtime_session_id: optStr(h, 'runtime_session_id'),
    };
  });
  let counts: SearchCounts | undefined;
  if (present(o, 'counts')) {
    const c = obj(o.counts, 'counts');
    const one = (k: string): SearchCount => {
      const n = obj(c[k], k);
      return { hits: num(n, 'hits'), sessions: num(n, 'sessions') };
    };
    counts = { all: one('all'), message: one('message'), command: one('command'), output: one('output'), answer: one('answer') };
  }
  return { results, next_cursor: optStr(o, 'next_cursor'), also: optStrArr(o, 'also') ?? [], counts };
}

/** The types of `type=` of `GET /api/files` (SPEC 0.392). */
export const FILE_TYPES = ['image', 'video', 'audio', 'other'] as const;
export type FileType = (typeof FILE_TYPES)[number];

/** One file of a session (SPEC 0.392, §15 "Files"): an artifact an event of it carries, and the
 *  event to open the session at. */
export interface FileHit {
  artifact_id: string;
  name: string;
  kind: ArtifactKind;
  mime: string;
  size: number;
  session_id: string;
  address: string;
  title: string;
  archived: boolean;
  seq: number;
  ts: string;
  /** `user`: the owner's message; `agent`: an `hqc_attach`, a message of another session. */
  from: string;
  /** The `attachment`'s caption, or the start of the message the file came with. */
  caption?: string;
}

/** `GET /api/files`: newest first. */
export interface FilePage {
  results: FileHit[];
  next_cursor?: string;
}

export function parseFilePage(v: unknown): FilePage {
  const o = obj(v, 'file page');
  const results = arr(o, 'results').map((r) => {
    const h = obj(r, 'file hit');
    return {
      artifact_id: str(h, 'artifact_id'),
      name: str(h, 'name'),
      kind: tolerantEnum(h, 'kind', ARTIFACT_KINDS),
      mime: optStr(h, 'mime') ?? '',
      size: num(h, 'size'),
      session_id: str(h, 'session_id'),
      address: str(h, 'address'),
      title: str(h, 'title'),
      archived: bool(h, 'archived'),
      seq: num(h, 'seq'),
      ts: str(h, 'ts'),
      from: str(h, 'from'),
      caption: optStr(h, 'caption'),
    };
  });
  return { results, next_cursor: optStr(o, 'next_cursor') };
}

/** `{event}` of `POST /api/sessions/{id}/input`: the stored `user.message`. */
export function parseInputResponse(v: unknown): HqcEvent {
  return parseEvent(obj(v, 'input response').event);
}

/** `{error, message}` of a failed REST call. */
export function parseApiError(v: unknown): { error: string; message: string } {
  const o = obj(v, 'error');
  return { error: str(o, 'error'), message: str(o, 'message') };
}

/** `{public_key}` of `GET /api/push/vapid`; `null` when the hub has no push. */
/** `GET /api/workers/enroll/{code}` (SPEC §5.1, §6): who asks to be enrolled. */
export interface EnrollInfo {
  name: string;
  os: string;
  created_at: string;
  /** Cloudflare's CF-IPCountry of the enrolling request. */
  country?: string;
  /** The user's offline or revoked workers this one may replace (SPEC §5.1). */
  replaceable: ReplaceableWorker[];
}

export interface ReplaceableWorker {
  id: Uuid;
  name: string;
  os: string;
  /** `offline` | `revoked`. */
  status: string;
  last_seen?: string;
  /** Sessions on it that are neither archived nor its service session. */
  sessions_count: number;
  /** It last reported the same machine fingerprint as the enrolling worker (T21). */
  same_machine?: boolean;
}

export function parseEnrollInfo(v: unknown): EnrollInfo {
  const o = obj(v, 'enroll info');
  return {
    name: str(o, 'name'),
    os: str(o, 'os'),
    created_at: str(o, 'created_at'),
    country: optStr(o, 'country'),
    replaceable: o.replaceable == null
      ? []
      : arr(o, 'replaceable').map((x) => {
          const w = obj(x, 'replaceable worker');
          return {
            id: str(w, 'id'),
            name: str(w, 'name'),
            os: str(w, 'os'),
            status: str(w, 'status'),
            last_seen: optStr(w, 'last_seen'),
            sessions_count: num(w, 'sessions_count'),
            same_machine: w.same_machine === true,
          };
        }),
  };
}

/** Reply to `POST /api/workers/enroll/confirm`; `replaced` — the former name of the worker
 *  that was replaced (SPEC §5.1). */
export interface EnrollConfirmed {
  worker_id: Uuid;
  name: string;
  replaced?: string;
}

export function parseEnrollConfirmed(v: unknown): EnrollConfirmed {
  const o = obj(v, 'enroll confirmed');
  return { worker_id: str(o, 'worker_id'), name: str(o, 'name'), replaced: optStr(o, 'replaced') };
}

export function parseVapidKey(v: unknown): string | null {
  const o = obj(v, 'vapid');
  return o.public_key === null ? null : str(o, 'public_key');
}

/** Web Push body (SPEC §16), read by public/sw.js; `payload` is the event of SPEC §4. */
export interface PushMessage {
  session_id: Uuid;
  type: string;
  title?: string;
  body?: string;
  tag?: string;
  payload?: HqcEvent;
  /** The session a click opens instead of `session_id`: the top of a chain of asks (T37). */
  open_session_id?: Uuid;
}

export function parsePushMessage(v: unknown): PushMessage {
  const o = obj(v, 'push');
  return {
    session_id: str(o, 'session_id'),
    type: str(o, 'type'),
    title: optStr(o, 'title'),
    body: optStr(o, 'body'),
    tag: optStr(o, 'tag'),
    payload: present(o, 'payload') ? parseEvent(o.payload) : undefined,
    open_session_id: optStr(o, 'open_session_id'),
  };
}

/** An artifact of `POST /api/artifacts` and `GET /api/artifacts/{id}` (SPEC §3, §12). */
export interface Artifact {
  id: Uuid;
  kind: ArtifactKind;
  name: string;
  mime: string;
  size: number;
  sha256: string;
  created_at: string;
  /** The public link of a published `site` (SPEC 0.209); absent while it is not published. */
  public_url?: string;
}

export function parseArtifact(v: unknown): Artifact {
  const o = obj(v, 'artifact');
  return {
    id: str(o, 'id'),
    kind: tolerantEnum(o, 'kind', ARTIFACT_KINDS),
    name: str(o, 'name'),
    mime: optStr(o, 'mime') ?? '',
    size: num(o, 'size'),
    sha256: optStr(o, 'sha256') ?? '',
    created_at: optStr(o, 'created_at') ?? '',
    public_url: optStr(o, 'public_url'),
  };
}

/** `GET /api/artifacts/{id}/url`: a signed link (SPEC §12); `url` may be relative to the hub. */
export interface ArtifactUrl {
  url: string;
  expires_at: string;
}

export function parseArtifactUrl(v: unknown): ArtifactUrl {
  const o = obj(v, 'artifact url');
  return { url: str(o, 'url'), expires_at: str(o, 'expires_at') };
}
