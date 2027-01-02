// Generated from crates/hqc-proto by its `generated_ts` test; do not edit.
// Regenerate: `npm run gen:wire` (or `HQC_WRITE_TS=1 cargo test -p hqc-proto generated_ts`).
// The wire form of each type; the client's own types in proto.ts are checked against
// these in wire-check.ts.

export type Ack = {
  event_id?: string | null,
  seq?: number | null,
  joined?: boolean,
  quiet?: boolean,
  turn_cut?: boolean,
  repository?: string | null,
};

export type Activity = {
  "kind": "retrying",
} & ApiRetry | {
  "kind": "compacting",
} | {
  "kind": "thinking",
  estimated_tokens: number,
} | {
  "kind": "writing",
  tool: string,
  estimated_tokens: number,
} | {
  "kind": "unknown",
};

export type AddWorkspaceRules = {
  rules: Array<string>,
};

export type Agent = {
  runtime: Runtime,
  acp_agent?: string | null,
  model?: string | null,
  agent_config?: { [key in string]: string },
  runtime_session_id?: string | null,
  process_state: ProcessState,
  system_prompt?: string | null,
  disallowed_tools: Array<string>,
  start_failures: number,
  provider?: ProviderRef | null,
  browser?: boolean,
};

export type AgentMcpReconnectRequest = {
  server: string,
};

export type AgentOption = {
  id: string,
  category: string,
  name?: string | null,
  current?: string | null,
  values: Array<AgentOptionValue>,
};

export type AgentOptionValue = {
  value: string,
  name?: string | null,
  description?: string | null,
};

export type AgentReactionOption = {
  emoji: string,
  meaning: string,
};

export type AgentReactions = {
  list: Array<AgentReactionOption>,
};

export type AgentTask = {
  subject: string,
  status: TaskStatus,
  active_form?: string | null,
};

export type AnswerInput = "integer" | "number" | "unknown";

export type ApiCall = {
  method: string,
  path: string,
  body?: JsonValue | null,
};

export type ApiError = {
  error: string,
  message: string,
};

export type ApiRetry = {
  attempt: number,
  max_retries: number,
  retry_delay_ms: number,
  error_status?: number | null,
  resets_at?: number | null,
};

export type ApprovalCanonical = "once" | "session" | "always" | "deny" | "deny_always" | "unknown";

export type ApprovalOption = {
  id: string,
  label: string,
  canonical: ApprovalCanonical,
  grant?: OptionGrant | null,
};

export type ApproverInfo = {
  id: string,
  address: string | null,
  title: string | null,
};

export type ApproverRef = {
  session_id: string,
  address: string,
};

export type Artifact = {
  id: string,
  kind: ArtifactKind,
  name: string,
  mime: string,
  size: number,
  sha256: string,
  created_at: string,
  public_url?: string | null,
};

export type ArtifactKind = "file" | "image" | "diff" | "html" | "text" | "site" | "unknown";

export type ArtifactUrl = {
  url: string,
  expires_at: string,
};

export type AttachCall = {
  artifact_id: string,
  caption?: string | null,
};

export type Author = {
  "kind": "user",
  id: string,
} | {
  "kind": "agent",
  id: string,
} | {
  "kind": "system",
};

export type CancelReason = "timeout" | "stopped" | "worker_restart" | "archived" | "withdrawn" | "message" | "unknown";

export type Candidate = {
  path: string,
  sessions_count: number,
  last_active: string,
};

export type CandidatesResult = {
  candidates: Array<Candidate>,
};

export type CardCall = {
  artifact_id: string,
  title: string,
  command: string,
  page_file: string,
  replaces?: string | null,
};

export type CardPressRequest = {
  id: string,
};

export type CardState = "live" | "done" | "stopped" | "failed" | "lost" | "unknown";

export type Chain = {
  chain_id: string,
  depth: number,
  hops: number,
};

export type CheckResult = {
  verdict: Verdict,
  rule?: string | null,
  source?: string | null,
  parts: number,
  uncovered: number,
  suggestions?: Array<RuleSuggestion>,
};

export type ClarifyAction = "accept" | "decline" | "unknown";

export type ClarifyAnswer = string | Array<string>;

export type ClarifyQuestion = {
  id: string,
  text: string,
  header?: string | null,
  options?: Array<string> | null,
  option_descriptions?: Array<string> | null,
  option_previews?: Array<string> | null,
  multi?: boolean | null,
  required?: boolean,
  input?: AnswerInput | null,
};

export type ClaudeAuthRequest = {
  request_id: string,
};

export type ClaudeAuthResult = {
  claude_auth: ClaudeAuthStatus,
};

export type ClaudeAuthStatus = {
  logged_in: boolean,
  auth_method?: string | null,
  email?: string | null,
  org_name?: string | null,
  subscription_type?: string | null,
  expires_at?: string | null,
  error?: string | null,
};

export type ClaudeLogin = {
  login_id: string,
  url: string,
};

export type ClaudeLoginCancel = {
  request_id: string,
  login_id: string,
};

export type ClaudeLoginCode = {
  request_id: string,
  login_id: string,
  code: SecretValue,
};

export type ClaudeLoginDone = {
  ok: boolean,
  message?: string | null,
  status: ClaudeAuthStatus,
};

export type ClaudeLoginDoneResult = {
  login_done: ClaudeLoginDone,
};

export type ClaudeLoginResult = {
  login: ClaudeLogin,
};

export type ClientFrame = {
  "type": "subscribe",
  session_id: string,
  after_seq?: number | null,
} | {
  "type": "unsubscribe",
  session_id: string,
} | {
  "type": "prepare_session",
  project_id: string,
  session: CreateSessionRequest,
} | {
  "type": "unprepare_session",
} | {
  "type": "subscribe_summary",
} | {
  "type": "ping",
};

export type ContextCompacted = {
  trigger: string,
  pre_tokens: number,
  post_tokens?: number | null,
};

export type CostParts = {
  input: number,
  output: number,
  cache_read: number,
  cache_write: number,
};

export type CostTokens = {
  input: number,
  output: number,
  cache_read: number,
  cache_write: number,
};

export type CreateProject = {
  name: string,
  description?: string | null,
};

export type CreateRoomRequest = {
  title?: string | null,
  mode: RoomMode,
  workspace_id?: string | null,
  cwd?: string | null,
  permission_mode?: PermissionMode | null,
  agents: Array<RoomAgent>,
};

export type CreateSchedule = {
  session_id: string,
  cron?: string | null,
  at?: string | null,
  timezone?: string | null,
  message: string,
  catch_up: boolean,
};

export type CreateSessionRequest = {
  title?: string | null,
  workspace_id?: string | null,
  worker_id?: string | null,
  cwd?: string | null,
  model?: string | null,
  auto_approve: boolean,
  permission_mode?: PermissionMode | null,
  provider_id?: string | null,
  isolation?: string | null,
  branch?: string | null,
  base?: string | null,
  existing_branch?: boolean,
  runtime?: Runtime | null,
  acp_agent?: string | null,
  approver?: string | null,
};

export type CreateWorkspace = {
  kind?: string | null,
  project_id: string,
  worker_id: string,
  path?: string,
  origin_workspace_id?: string | null,
  new_branch?: boolean,
  label?: string | null,
  create?: boolean,
  url?: string | null,
  branch?: string | null,
  base?: string | null,
};

export type CreateWorkspaceImport = {
  mirror_enabled: boolean,
  kind?: string | null,
  project_id: string,
  worker_id: string,
  path?: string,
  origin_workspace_id?: string | null,
  new_branch?: boolean,
  label?: string | null,
  create?: boolean,
  url?: string | null,
  branch?: string | null,
  base?: string | null,
};

export type Delivery = "pending" | "delivered" | "failed" | "withdrawn";

export type DirEntry = {
  name: string,
  path: string,
};

export type Dropped = Record<symbol, never>;

export type DroppedResult = {
  dropped: Dropped,
};

export type EnrollConfirmRequest = {
  code: string,
  name?: string | null,
  replace_worker_id?: string | null,
};

export type EnrollConfirmed = {
  worker_id: string,
  name: string,
  replaced?: string | null,
};

export type EnrollInfo = {
  name: string,
  os: string,
  created_at: string,
  country?: string | null,
  replaceable?: Array<ReplaceableWorker>,
};

export type EnrollPoll = {
  "status": "pending",
} | {
  "status": "confirmed",
  worker_id: string,
  token: string,
  replaced?: string | null,
} | {
  "status": "expired",
};

export type EnrollPollRequest = {
  poll_token: string,
};

export type EnrollRequest = {
  name: string,
  os: string,
  protocol_version?: number | null,
  machine_id?: string | null,
};

export type EnrollStarted = {
  code: string,
  poll_token: string,
  expires_at: string,
  poll_interval_s: number,
};

export type EnvBinding = {
  path: string,
  environment: string,
};

export type EnvPermissions = {
  unblock?: Array<string>,
  allow?: Array<string>,
  deny?: Array<string>,
  remote_unblock?: { [key in string]: Array<string> },
};

export type Envelope<T> = {
  id: string,
} & T;

export type EnvironmentInfo = {
  name: string,
  allow_local_mcp?: boolean,
  mcp_servers?: Array<string>,
  permissions: EnvPermissions,
};

export type Event = {
  session_id: string,
  event_id: string,
  seq?: number | null,
  ts: string,
  author: Author,
  chain?: Chain | null,
  client_op_id?: string | null,
  delivery?: Delivery | null,
  delivered_at?: string | null,
  reply_delivered_at?: string | null,
} & ({
  "type": "user.message",
  "payload": {
    text: string,
    artifact_ids: Array<string>,
    schedule_id?: string | null,
    trigger_id?: string | null,
    during_text?: boolean,
    joined?: boolean,
    quiet?: boolean,
    joined_after?: number | null,
    human?: boolean,
    reaction?: Reaction | null,
    after_turn?: boolean,
  },
} | {
  "type": "agent.delta",
  "payload": {
    text: string,
    reset?: boolean,
    thinking?: boolean,
  },
} | {
  "type": "subagents.live",
  "payload": {
    agents: Array<LiveSubagent>,
  },
} | {
  "type": "tokens.rate",
  "payload": {
    output_per_s: number,
  },
} | {
  "type": "schedules.live",
  "payload": {
    schedules: Array<LiveSchedule>,
  },
} | {
  "type": "agent.message",
  "payload": {
    text: string,
    final: boolean,
    in_reply_to?: string | null,
    runtime?: boolean,
    interrupted?: boolean,
    refusal?: boolean,
    approval_turn?: boolean,
  },
} | {
  "type": "agent.thinking",
  "payload": {
    text: string,
    duration_ms?: number | null,
  },
} | {
  "type": "tool.call",
  "payload": {
    call_id: string,
    tool: string,
    args_preview: string,
  },
} | {
  "type": "tool.result",
  "payload": {
    call_id: string,
    result_preview: string,
    error: boolean,
    error_text?: string | null,
    duration_ms?: number | null,
    artifact_id?: string | null,
    artifact_ids?: Array<string>,
    patch?: Patch | null,
  },
} | {
  "type": "approval.request",
  "payload": {
    request_id: string,
    call_id?: string | null,
    tool: string,
    description: string,
    args_preview?: string | null,
    options: Array<ApprovalOption>,
    expires_at?: string | null,
    policy_hint?: PolicyHint | null,
    rule_suggestions?: Array<RuleSuggestion> | null,
    secret?: SecretAsk | null,
    reason?: string | null,
    display_name?: string | null,
    human_only?: boolean,
    subagent?: RequestSubagent | null,
    approver_mode?: boolean,
    ask_rule?: boolean,
    safety_check?: boolean,
    approver?: ApproverRef | null,
    handover?: RequestHandover | null,
  },
} | {
  "type": "approval.response",
  "payload": {
    request_id: string,
    option_id: string,
    by: string,
    message?: string | null,
    approver?: ApproverRef | null,
    stopped?: boolean,
  },
} | {
  "type": "approval.handover",
  "payload": {
    request_id: string,
    why: HandoverWhy,
    note?: string | null,
    approver: ApproverRef,
    request: JsonValue,
  },
} | {
  "type": "approval.cancel",
  "payload": {
    request_id: string,
    reason: CancelReason,
  },
} | {
  "type": "clarify.request",
  "payload": {
    request_id: string,
    questions: Array<ClarifyQuestion>,
    server?: string | null,
    message?: string | null,
    url?: string | null,
    subagent?: RequestSubagent | null,
  },
} | {
  "type": "clarify.response",
  "payload": {
    request_id: string,
    answers: { [key in string]: ClarifyAnswer },
    action?: ClarifyAction | null,
  },
} | {
  "type": "clarify.cancel",
  "payload": {
    request_id: string,
    reason: CancelReason,
  },
} | {
  "type": "attachment",
  "payload": {
    artifact_id: string,
    kind: ArtifactKind,
    name: string,
    caption?: string | null,
  },
} | {
  "type": "peer.message",
  "payload": {
    from_session_id: string,
    from?: string | null,
    text: string,
    mode: PeerMode,
    request_id?: string | null,
    artifact_ids?: Array<string>,
    during_text?: boolean,
    joined?: boolean,
    quiet?: boolean,
    joined_after?: number | null,
    approval?: PeerApproval | null,
    reply_to_ask?: string | null,
    reaction?: PeerReaction | null,
  },
} | {
  "type": "usage",
  "payload": {
    input_tokens: number,
    output_tokens: number,
    cache_read?: number | null,
    cache_write?: number | null,
    cost_usd?: number | null,
    cost_tokens?: CostTokens | null,
    cost_models?: Array<ModelCost>,
    session_cost_usd?: number | null,
    session_tokens?: number | null,
    model?: string | null,
    context_tokens?: number | null,
    context_limit?: number | null,
    cache_ttl_s?: number | null,
  },
} | {
  "type": "tasks",
  "payload": {
    items: Array<AgentTask>,
  },
} | {
  "type": "status",
  "payload": {
    state: SessionState,
    detail?: string | null,
    in_reply_to?: string | null,
  },
} | {
  "type": "system",
  "payload": {
    text: string,
    code: string,
    level?: string | null,
    call_id?: string | null,
    status?: string | null,
    task_id?: string | null,
    from_session_id?: string | null,
    usage?: TaskUsage | null,
    workflow?: WorkflowProgress | null,
    model?: string | null,
    goal?: GoalStatus | null,
    shared_secret?: SharedSecret | null,
    mcp_servers?: Array<McpServerStatus> | null,
  },
} | {
  "type": "retraction",
  "payload": {
    event_ids: Array<string>,
  },
} | {
  "type": "side.question",
  "payload": {
    text: string,
    during_text?: boolean,
  },
} | {
  "type": "side.answer",
  "payload": {
    question: string,
    text?: string | null,
    error?: string | null,
  },
} | {
  "type": "agent.reaction",
  "payload": {
    seq: number,
    at: number,
    len: number,
    quote?: string | null,
    emoji?: string | null,
    meaning?: string | null,
    from_session_id: string,
    from?: string | null,
  },
} | {
  "type": "card",
  "payload": {
    card_id: string,
    request_id: string,
    title: string,
    command: string,
    artifact_id: string,
    boot_id: string,
  },
} | {
  "type": "card.ended",
  "payload": {
    card_id: string,
    state: CardState,
    code?: number | null,
    signal?: string | null,
    error_tail: string,
    values: { [key in string]: JsonValue },
    artifact_id: string,
  },
} | {
  "type": "card.state",
  "payload": {
    card_id: string,
    values: { [key in string]: JsonValue },
    full: boolean,
    error_tail?: string | null,
  },
} | {
  type: string,
  payload: JsonValue,
});

export type EventKind = {
  "type": "user.message",
  "payload": {
    text: string,
    artifact_ids: Array<string>,
    schedule_id?: string | null,
    trigger_id?: string | null,
    during_text?: boolean,
    joined?: boolean,
    quiet?: boolean,
    joined_after?: number | null,
    human?: boolean,
    reaction?: Reaction | null,
    after_turn?: boolean,
  },
} | {
  "type": "agent.delta",
  "payload": {
    text: string,
    reset?: boolean,
    thinking?: boolean,
  },
} | {
  "type": "subagents.live",
  "payload": {
    agents: Array<LiveSubagent>,
  },
} | {
  "type": "tokens.rate",
  "payload": {
    output_per_s: number,
  },
} | {
  "type": "schedules.live",
  "payload": {
    schedules: Array<LiveSchedule>,
  },
} | {
  "type": "agent.message",
  "payload": {
    text: string,
    final: boolean,
    in_reply_to?: string | null,
    runtime?: boolean,
    interrupted?: boolean,
    refusal?: boolean,
    approval_turn?: boolean,
  },
} | {
  "type": "agent.thinking",
  "payload": {
    text: string,
    duration_ms?: number | null,
  },
} | {
  "type": "tool.call",
  "payload": {
    call_id: string,
    tool: string,
    args_preview: string,
  },
} | {
  "type": "tool.result",
  "payload": {
    call_id: string,
    result_preview: string,
    error: boolean,
    error_text?: string | null,
    duration_ms?: number | null,
    artifact_id?: string | null,
    artifact_ids?: Array<string>,
    patch?: Patch | null,
  },
} | {
  "type": "approval.request",
  "payload": {
    request_id: string,
    call_id?: string | null,
    tool: string,
    description: string,
    args_preview?: string | null,
    options: Array<ApprovalOption>,
    expires_at?: string | null,
    policy_hint?: PolicyHint | null,
    rule_suggestions?: Array<RuleSuggestion> | null,
    secret?: SecretAsk | null,
    reason?: string | null,
    display_name?: string | null,
    human_only?: boolean,
    subagent?: RequestSubagent | null,
    approver_mode?: boolean,
    ask_rule?: boolean,
    safety_check?: boolean,
    approver?: ApproverRef | null,
    handover?: RequestHandover | null,
  },
} | {
  "type": "approval.response",
  "payload": {
    request_id: string,
    option_id: string,
    by: string,
    message?: string | null,
    approver?: ApproverRef | null,
    stopped?: boolean,
  },
} | {
  "type": "approval.handover",
  "payload": {
    request_id: string,
    why: HandoverWhy,
    note?: string | null,
    approver: ApproverRef,
    request: JsonValue,
  },
} | {
  "type": "approval.cancel",
  "payload": {
    request_id: string,
    reason: CancelReason,
  },
} | {
  "type": "clarify.request",
  "payload": {
    request_id: string,
    questions: Array<ClarifyQuestion>,
    server?: string | null,
    message?: string | null,
    url?: string | null,
    subagent?: RequestSubagent | null,
  },
} | {
  "type": "clarify.response",
  "payload": {
    request_id: string,
    answers: { [key in string]: ClarifyAnswer },
    action?: ClarifyAction | null,
  },
} | {
  "type": "clarify.cancel",
  "payload": {
    request_id: string,
    reason: CancelReason,
  },
} | {
  "type": "attachment",
  "payload": {
    artifact_id: string,
    kind: ArtifactKind,
    name: string,
    caption?: string | null,
  },
} | {
  "type": "peer.message",
  "payload": {
    from_session_id: string,
    from?: string | null,
    text: string,
    mode: PeerMode,
    request_id?: string | null,
    artifact_ids?: Array<string>,
    during_text?: boolean,
    joined?: boolean,
    quiet?: boolean,
    joined_after?: number | null,
    approval?: PeerApproval | null,
    reply_to_ask?: string | null,
    reaction?: PeerReaction | null,
  },
} | {
  "type": "usage",
  "payload": {
    input_tokens: number,
    output_tokens: number,
    cache_read?: number | null,
    cache_write?: number | null,
    cost_usd?: number | null,
    cost_tokens?: CostTokens | null,
    cost_models?: Array<ModelCost>,
    session_cost_usd?: number | null,
    session_tokens?: number | null,
    model?: string | null,
    context_tokens?: number | null,
    context_limit?: number | null,
    cache_ttl_s?: number | null,
  },
} | {
  "type": "tasks",
  "payload": {
    items: Array<AgentTask>,
  },
} | {
  "type": "status",
  "payload": {
    state: SessionState,
    detail?: string | null,
    in_reply_to?: string | null,
  },
} | {
  "type": "system",
  "payload": {
    text: string,
    code: string,
    level?: string | null,
    call_id?: string | null,
    status?: string | null,
    task_id?: string | null,
    from_session_id?: string | null,
    usage?: TaskUsage | null,
    workflow?: WorkflowProgress | null,
    model?: string | null,
    goal?: GoalStatus | null,
    shared_secret?: SharedSecret | null,
    mcp_servers?: Array<McpServerStatus> | null,
  },
} | {
  "type": "retraction",
  "payload": {
    event_ids: Array<string>,
  },
} | {
  "type": "side.question",
  "payload": {
    text: string,
    during_text?: boolean,
  },
} | {
  "type": "side.answer",
  "payload": {
    question: string,
    text?: string | null,
    error?: string | null,
  },
} | {
  "type": "agent.reaction",
  "payload": {
    seq: number,
    at: number,
    len: number,
    quote?: string | null,
    emoji?: string | null,
    meaning?: string | null,
    from_session_id: string,
    from?: string | null,
  },
} | {
  "type": "card",
  "payload": {
    card_id: string,
    request_id: string,
    title: string,
    command: string,
    artifact_id: string,
    boot_id: string,
  },
} | {
  "type": "card.ended",
  "payload": {
    card_id: string,
    state: CardState,
    code?: number | null,
    signal?: string | null,
    error_tail: string,
    values: { [key in string]: JsonValue },
    artifact_id: string,
  },
} | {
  "type": "card.state",
  "payload": {
    card_id: string,
    values: { [key in string]: JsonValue },
    full: boolean,
    error_tail?: string | null,
  },
} | {
  type: string,
  payload: JsonValue,
};

export type EventPage = {
  events: Array<JsonValue>,
  last_seq: number,
};

export type Exported = {
  bytes: number,
  sha256: string,
  title?: string | null,
  custom_title?: string | null,
  last_prompt?: string | null,
  task_list?: boolean,
};

export type ExportedResult = {
  exported: Exported,
};

export type FeedThinking = "separate" | "folded" | "hidden";

export type FileHit = {
  artifact_id: string,
  name: string,
  kind: ArtifactKind,
  mime: string,
  size: number,
  session_id: string,
  address: string,
  title: string,
  archived: boolean,
  seq: number,
  ts: string,
  from: string,
  caption?: string | null,
};

export type FilePage = {
  results: Array<FileHit>,
  next_cursor?: string | null,
};

export type ForkFrom = {
  runtime_session_id: string,
  at_event_ids: Array<string>,
};

export type FsListDirs = {
  request_id: string,
  path: string | null,
};

export type FsListDirsResult = {
  entries: Array<DirEntry>,
};

export type FsStat = {
  request_id: string,
  path: string,
  create?: boolean,
};

export type FsStatResult = {
  exists: boolean,
  is_dir: boolean,
  canonical?: string | null,
  inside_allowed_roots: boolean,
  environment?: string | null,
};

export type GoalStatus = {
  condition: string,
  state: string,
  reason?: string | null,
  checks?: number | null,
  duration_ms?: number | null,
  tokens?: number | null,
};

export type GrantPlace = "session" | "local_settings" | "unknown";

export type HandoverWhy = "declined" | "timeout" | "unavailable" | "mode_changed";

export type HeldBy = {
  entrypoint: string,
  status: string,
};

export type Hello = {
  protocol_version: number,
  boot_id: string,
  capabilities: JsonValue,
  environments: Array<EnvironmentInfo>,
  env_bindings: Array<EnvBinding>,
  allowed_roots: Array<string>,
  local_models: Array<JsonValue>,
  session_secrets?: boolean,
  browser?: boolean,
  machine_id?: string | null,
  worktrees?: Array<WorktreeOrigin>,
  hub_url?: string | null,
};

export type HubFrame = {
  "type": "hello.ack",
  "payload": {
    protocol_version: number,
    worker_id: string,
    server_time: string,
    system_session_id?: string | null,
  },
} | {
  "type": "session.start",
  "payload": SessionStart,
} | {
  "type": "session.input",
  "payload": SessionInput,
} | {
  "type": "session.agent_reactions",
  "payload": {
    session_id: string,
    agent_reactions?: AgentReactions | null,
  },
} | {
  "type": "session.stop",
  "payload": {
    session_id: string,
    quiet?: boolean,
  },
} | {
  "type": "session.background",
  "payload": {
    session_id: string,
    call_id: string,
  },
} | {
  "type": "session.stop_task",
  "payload": {
    session_id: string,
    task_id: string,
  },
} | {
  "type": "session.long_run_notes",
  "payload": {
    session_id: string,
    task_id: string,
    on: boolean,
  },
} | {
  "type": "session.mcp_reconnect",
  "payload": McpReconnect,
} | {
  "type": "session.side_question",
  "payload": {
    session_id: string,
    event_id: string,
    question: string,
    history?: Array<SideExchange>,
  },
} | {
  "type": "session.subagent_history",
  "payload": SubagentHistory,
} | {
  "type": "session.input_now",
  "payload": InputRef,
} | {
  "type": "session.withdraw",
  "payload": InputRef,
} | {
  "type": "card.press",
  "payload": {
    card_id: string,
    id: string,
  },
} | {
  "type": "card.stop",
  "payload": {
    card_id: string,
  },
} | {
  "type": "session.kill",
  "payload": {
    session_id: string,
    forget?: boolean,
  },
} | {
  "type": "session.permission_mode",
  "payload": {
    session_id: string,
    permission_mode: PermissionMode,
    approver?: boolean,
    decider?: boolean,
    restart_turn?: boolean,
  },
} | {
  "type": "session.model",
  "payload": {
    session_id: string,
    model: string | null,
  },
} | {
  "type": "session.agent_config",
  "payload": {
    session_id: string,
    agent_config: { [key in string]: string },
  },
} | {
  "type": "approval.response",
  "payload": {
    session_id: string,
    request_id: string,
    option_id: string,
    message?: string | null,
    approver?: string | null,
  },
} | {
  "type": "clarify.response",
  "payload": {
    session_id: string,
    request_id: string,
    answers: { [key in string]: ClarifyAnswer },
    action?: ClarifyAction | null,
  },
} | {
  "type": "fs.stat",
  "payload": FsStat,
} | {
  "type": "fs.list_dirs",
  "payload": FsListDirs,
} | {
  "type": "worker.approval.response",
  "payload": {
    request_id: string,
    option_id: string,
  },
} | {
  "type": "workspace.list_candidates",
  "payload": ListCandidates,
} | {
  "type": "mirror.set",
  "payload": MirrorSet,
} | {
  "type": "session.cleanup",
  "payload": SessionCleanup,
} | {
  "type": "title.request",
  "payload": TitleRequest,
} | {
  "type": "workspace.rules",
  "payload": WorkspaceRules,
} | {
  "type": "permissions.inspect",
  "payload": PermissionsInspect,
} | {
  "type": "mcp.result",
  "payload": McpResult,
} | {
  "type": "workspace.create",
  "payload": WorkspaceCreate,
} | {
  "type": "workspace.inspect",
  "payload": WorkspacePath,
} | {
  "type": "workspace.delete",
  "payload": WorkspaceDelete,
} | {
  "type": "secret.put",
  "payload": SecretPut,
} | {
  "type": "workspace.keys",
  "payload": WorkspaceKeysRequest,
} | {
  "type": "workspace.key_delete",
  "payload": WorkspaceKeyDelete,
} | {
  "type": "vault.list",
  "payload": VaultListRequest,
} | {
  "type": "claude.auth",
  "payload": ClaudeAuthRequest,
} | {
  "type": "claude.login",
  "payload": ClaudeAuthRequest,
} | {
  "type": "claude.login_code",
  "payload": ClaudeLoginCode,
} | {
  "type": "claude.login_cancel",
  "payload": ClaudeLoginCancel,
} | {
  "type": "provider.probe",
  "payload": ProviderProbeRequest,
} | {
  "type": "session.transcript_size",
  "payload": TranscriptSizeRequest,
} | {
  "type": "session.export",
  "payload": TranscriptExport,
} | {
  "type": "session.import",
  "payload": TranscriptImport,
} | {
  "type": "session.drop_transcript",
  "payload": TranscriptDrop,
} | {
  "type": "ack",
  "payload": Ack,
} | {
  "type": "error",
  "payload": WireError,
};

export type Imported = {
  path: string,
};

export type ImportedResult = {
  imported: Imported,
};

export type InputApproval = {
  request_id: string,
};

export type InputNowResult = {
  sent_now: boolean,
};

export type InputRef = {
  request_id: string,
  session_id: string,
  event_id: string,
};

export type InputRequest = {
  text: string,
  artifact_ids: Array<string>,
  client_op_id?: string | null,
  reaction?: Reaction | null,
  after_turn?: boolean,
};

export type InputResponse = {
  event: JsonValue,
};

export type InputWithdrawnResult = {
  withdrawn: boolean,
};

export type InspectResult = {
  mode: PermissionMode,
  allow_auto: boolean,
  sources: Array<RuleSource>,
  hqc: Array<string>,
  check?: CheckResult | null,
};

export type JsonValue = number | string | boolean | Array<JsonValue> | { [key in string]: JsonValue } | null;

export type LeftoverCommand = {
  task_id: string,
  description: string,
  running_s: number,
};

export type LimitWindow = {
  utilization: number,
  resets_at: number,
};

export type Limits = {
  runtime?: Runtime | null,
  five_hour?: LimitWindow | null,
  seven_day?: LimitWindow | null,
  status?: string | null,
  rate_limit_type?: string | null,
  resets_at?: number | null,
};

export type ListCandidates = {
  request_id: string,
};

export type LiveCard = {
  card_id: string,
  session_id: string,
  title: string,
  artifact_id: string,
  values: { [key in string]: JsonValue },
  started_at: string,
};

export type LiveKind = "agent" | "command" | "monitor" | "wakeup" | "cron" | "workflow" | "unknown";

export type LiveSchedule = {
  schedule_id: string,
  message: string,
  due_in_ms: number,
  cron?: string | null,
  at?: string | null,
  timezone: string,
};

export type LiveSubagent = {
  task_id: string,
  description: string,
  activity?: string | null,
  total_tokens?: number | null,
  tool_uses?: number | null,
  duration_ms: number,
  call_id?: string | null,
  kind?: LiveKind | null,
  stoppable?: boolean,
  long_run_notes?: boolean | null,
  due_in_ms?: number | null,
  retry?: ApiRetry | null,
  workflow?: WorkflowProgress | null,
};

export type LocalMcpServer = {
  name: string,
  worker_id: string,
  worker_name: string,
  environment: string,
};

export type LockedBy = "none" | "hqc" | "vscode";

export type LongRun = {
  task_id: string,
  kind: LiveKind,
  description: string,
  running_s: number,
};

export type LongRuns = {
  session_id: string,
  tasks: Array<LongRun>,
};

export type Look = "compact" | "spacious";

export type McpCall = {
  request_id: string,
  session_token: string,
  tool: string,
  args: JsonValue,
  turn_input?: string | null,
};

export type McpCancel = {
  request_id: string,
  reason: string,
};

export type McpError = {
  code: string,
  message: string,
};

export type McpHeader = {
  name: string,
  value: string,
};

export type McpReconnect = {
  request_id: string,
  session_id: string,
  server: string,
};

export type McpReconnectResult = {
  mcp_status: string,
};

export type McpResult = {
  request_id: string,
  result?: JsonValue | null,
  error?: McpError | null,
};

export type McpServer = {
  id: string,
  name: string,
  url: string,
  header_names: Array<string>,
  timeout_s: number,
  all_projects: boolean,
  project_ids: Array<string>,
  status: string,
  last_error?: string | null,
  tools: Array<string>,
  instructions?: string | null,
  auth: string,
  signed_in: boolean,
  oauth_client_id?: string | null,
  oauth_scope?: string | null,
};

export type McpServerList = {
  servers: Array<McpServer>,
  local: Array<LocalMcpServer>,
};

export type McpServerRequest = {
  name?: string | null,
  url?: string | null,
  headers?: Array<McpHeader> | null,
  timeout_s?: number | null,
  all_projects?: boolean | null,
  project_ids?: Array<string> | null,
  auth?: string | null,
  oauth_client_id?: string | null,
  oauth_client_secret?: string | null,
  oauth_scope?: string | null,
};

export type McpServerStatus = {
  name: string,
  status: string,
};

export type McpSignIn = {
  url: string,
};

export type McpUpstream = {
  request_id: string,
  session_token: string,
  server: string,
  method: string,
  params: JsonValue,
  script_call?: string | null,
};

export type Me = {
  id: string,
  email: string,
  display_name: string,
  timezone: string,
  personal_project_id: string,
  theme: Theme,
  look: Look,
  thinking: FeedThinking,
  project_sort: ProjectSort,
  new_session_project_id: string | null,
  quick_messages: Array<string>,
  reactions: Array<ReactionOption>,
  agent_reactions: Array<AgentReactionOption>,
  agent_reactions_enabled: boolean,
  task_tools: boolean,
  notify_requests: boolean,
  notify_questions: boolean,
  notify_finished: boolean,
  dictation_stop_phrase: string,
  models: Array<string>,
  limit_notice_percent: number,
  voice_input?: VoiceInput | null,
};

export type MirrorEvent = {
  workspace_path: string,
  runtime_session_id: string,
  cwd: string,
  event: Event,
  title?: string | null,
  recent: boolean,
  held_by?: HeldBy,
};

export type MirrorSet = {
  workspace_path: string,
  enabled: boolean,
  sessions?: Array<MirrorSince>,
};

export type MirrorSince = {
  runtime_session_id: string,
  since_ts: string,
};

export type ModelCost = {
  model: string,
  tokens: CostTokens,
  cost_usd?: number | null,
};

export type ModelProvider = {
  id: string,
  name: string,
  label: string,
  base_url: string,
  model: string,
  context_tokens?: number | null,
  created_at: string,
  updated_at: string,
};

export type MoveStep = "waiting" | "copying" | "starting" | "failed";

export type OpenRequest = {
  session_id: string,
  request_id: string,
  kind: string,
  address: string,
  title: string,
  worker_id?: string | null,
  worker_name?: string | null,
  system?: boolean,
  event: JsonValue,
  waiting?: Array<WaitingSession>,
};

export type OptionGrant = {
  place: GrantPlace,
  rules?: Array<string>,
  exact?: boolean,
};

export type OwnMessage = {
  seq: number,
  ts: string,
  text: string,
  cut?: boolean,
};

export type OwnMessages = {
  messages: Array<OwnMessage>,
};

export type Patch = {
  added: number,
  removed: number,
  hunks: Array<PatchHunk>,
  cut?: boolean,
};

export type PatchHunk = {
  old_start: number,
  new_start: number,
  lines: Array<string>,
};

export type PatchMe = {
  timezone?: string | null,
  theme?: Theme | null,
  look?: Look | null,
  thinking?: FeedThinking | null,
  project_sort?: ProjectSort | null,
  new_session_project_id?: string | null,
  quick_messages?: Array<string> | null,
  reactions?: Array<ReactionOption> | null,
  agent_reactions?: Array<AgentReactionOption> | null,
  agent_reactions_enabled?: boolean | null,
  task_tools?: boolean | null,
  notify_requests?: boolean | null,
  notify_questions?: boolean | null,
  notify_finished?: boolean | null,
  dictation_stop_phrase?: string | null,
  models?: Array<string> | null,
};

export type PatchProject = {
  name?: string | null,
  description?: string | null,
  default_workspace_id?: string | null,
  color?: ProjectColor | null,
  icon?: ProjectIcon | null,
  quick_messages?: Array<string> | null,
};

export type PatchSchedule = {
  enabled?: boolean | null,
  message?: string | null,
  cron?: string | null,
  at?: string | null,
  timezone?: string | null,
};

export type PatchWorkspace = {
  label?: string | null,
  mirror_enabled?: boolean | null,
};

export type PeerApproval = {
  session_id: string,
  request_id: string,
};

export type PeerHeader = {
  from: string,
  mode: PeerMode,
  request_id?: string | null,
};

export type PeerMode = "send" | "ask" | "reaction" | "unknown";

export type PeerPrefix = {
  from: string,
  text: string,
  ts: string,
  event_id?: string | null,
  artifact_ids?: Array<string>,
  reaction?: boolean,
};

export type PeerReaction = {
  emoji?: string | null,
  meaning?: string | null,
  quote: string,
};

export type PermissionMode = "ask" | "auto" | "allow_all";

export type PermissionsInspect = {
  request_id: string,
  path: string,
  command?: string | null,
  tool?: string | null,
};

export type PolicyHint = "allow" | "deny" | "unknown";

export type ProbedModel = {
  id: string,
  context_tokens?: number | null,
};

export type ProcessState = "stopped" | "starting" | "running" | "stopping";

export type Project = {
  id: string,
  owner_id: string,
  name: string,
  slug: string,
  description: string,
  default_workspace_id?: string | null,
  is_personal: boolean,
  color: ProjectColor,
  icon?: ProjectIcon | null,
  created_at: string,
  updated_at: string,
  favorite_at?: string | null,
  archived_at?: string | null,
  quick_messages: Array<string>,
};

export type ProjectColor = "teal" | "plum" | "blue" | "rose" | "moss" | "coral" | "cyan" | "slate";

export type ProjectIcon = {
  "kind": "emoji",
  value: string,
} | {
  "kind": "letters",
  value: string,
} | {
  "kind": "image",
  url: string,
};

export type ProjectList = {
  projects: Array<Project>,
};

export type ProjectSort = "custom" | "name" | "recent";

export type Provider = {
  name: string,
  base_url: string,
  model: string,
  context_tokens?: number | null,
};

export type ProviderList = {
  providers: Array<ModelProvider>,
};

export type ProviderProbe = {
  models: Array<ProbedModel>,
  error?: string | null,
};

export type ProviderProbeRequest = {
  request_id: string,
  base_url: string,
};

export type ProviderProbeResult = {
  provider_probe: ProviderProbe,
};

export type ProviderRef = {
  id: string,
  label: string,
};

export type ProviderRequest = {
  name: string,
  label: string,
  base_url: string,
  model: string,
  context_tokens?: number | null,
};

export type PublishCall = {
  artifact_id: string,
  path: string,
  caption?: string | null,
};

export type PushKeys = {
  p256dh: string,
  auth: string,
};

export type PushMessage = {
  session_id: string,
  type: string,
  title?: string | null,
  body?: string | null,
  tag?: string | null,
  payload?: JsonValue | null,
  open_session_id?: string | null,
};

export type PushSubscription = {
  endpoint: string,
  expirationTime?: number | null,
  keys: PushKeys,
};

export type PutProjectOrder = {
  project_ids: Array<string>,
};

export type PutSessionOrder = {
  mode?: SessionOrderMode | null,
  session_ids?: Array<string> | null,
  sections?: Array<PutSessionSection> | null,
};

export type PutSessionSection = {
  id?: string | null,
  name: string,
  session_ids: Array<string>,
};

export type Reaction = {
  emoji: string,
  meaning: string,
  quiet: boolean,
  seq: number,
  artifact_id?: string | null,
  quote: string,
  at: number,
  len: number,
};

export type ReactionOption = {
  emoji: string,
  meaning: string,
  quiet: boolean,
};

export type ReplaceableWorker = {
  id: string,
  name: string,
  os: string,
  status: string,
  last_seen?: string | null,
  sessions_count: number,
  same_machine?: boolean,
};

export type ReplyArtifact = {
  artifact_id: string,
  name: string,
  kind: ArtifactKind,
};

export type ReplyFile = {
  artifact_id: string,
  name: string,
  kind: ArtifactKind,
  path?: string | null,
  size?: number | null,
  error?: string | null,
};

export type RequestHandover = {
  why: HandoverWhy,
  approver: ApproverRef,
};

export type RequestList = {
  requests: Array<OpenRequest>,
};

export type RequestResult = {
  request_id: string,
} & (FsStatResult | FsListDirsResult | CandidatesResult | TitleResult | InspectResult | WorkspaceInspectResult | WorkspaceDeleteResult | SecretPutResult | WorkspaceKeysResult | WorkspaceKeyDeleteResult | VaultListResult | SubagentHistoryResult | InputNowResult | InputWithdrawnResult | ClaudeAuthResult | ClaudeLoginResult | ClaudeLoginDoneResult | ProviderProbeResult | TranscriptSizeResult | ExportedResult | ImportedResult | DroppedResult | McpReconnectResult);

export type RequestSubagent = {
  task_id: string,
  description: string,
};

export type ResultBody = FsStatResult | FsListDirsResult | CandidatesResult | TitleResult | InspectResult | WorkspaceInspectResult | WorkspaceDeleteResult | SecretPutResult | WorkspaceKeysResult | WorkspaceKeyDeleteResult | VaultListResult | SubagentHistoryResult | InputNowResult | InputWithdrawnResult | ClaudeAuthResult | ClaudeLoginResult | ClaudeLoginDoneResult | ProviderProbeResult | TranscriptSizeResult | ExportedResult | ImportedResult | DroppedResult | McpReconnectResult;

export type RoomAgent = {
  name?: string | null,
  model?: string | null,
  provider_id?: string | null,
  system_prompt?: string | null,
  runtime?: Runtime | null,
  acp_agent?: string | null,
};

export type RoomMode = "conversation" | "council";

export type RuleSource = {
  source: string,
  allow: Array<string>,
  deny: Array<string>,
  ask: Array<string>,
  error?: string | null,
};

export type RuleSuggestion = {
  part: string,
  rule?: string | null,
};

export type Runtime = "claude_code" | "acp" | "codex" | "bare" | "none";

export type Schedule = {
  id: string,
  owner_id: string,
  session_id: string,
  cron?: string | null,
  at?: string | null,
  timezone: string,
  message: string,
  enabled: boolean,
  catch_up: boolean,
  next_run?: string | null,
  last_run?: string | null,
  created_at: string,
  updated_at: string,
};

export type ScheduleList = {
  schedules: Array<Schedule>,
};

export type SearchCount = {
  hits: number,
  sessions: number,
};

export type SearchCounts = {
  all: SearchCount,
  message: SearchCount,
  command: SearchCount,
  output: SearchCount,
  answer: SearchCount,
};

export type SearchHit = {
  session_id: string,
  address: string,
  title: string,
  archived: boolean,
  seq?: number | null,
  type?: string | null,
  ts: string,
  snippet: string,
  session_hits: number,
  worker_name?: string | null,
  runtime_session_id?: string | null,
};

export type SearchPage = {
  results: Array<SearchHit>,
  next_cursor?: string | null,
  also?: Array<string>,
  counts?: SearchCounts | null,
};

export type SecretAsk = {
  name: string,
  kind: SecretKind,
  vault?: string | null,
  vault_field?: string | null,
  reads_vault?: boolean,
};

export type SecretKind = "secret" | "ssh_key" | "ssh_keygen" | "share";

export type SecretOutcome = {
  note: string,
  path?: string | null,
  fingerprint?: string | null,
  public_key?: string | null,
  remembered?: boolean,
  value?: SecretValue | null,
};

export type SecretPut = {
  request_id: string,
  session_id: string,
  kind: SecretKind,
  name: string,
  value?: SecretValue | null,
  vault?: string | null,
  vault_field?: string | null,
  passphrase?: SecretValue | null,
  remember?: boolean,
  comment?: string | null,
};

export type SecretPutResult = {
  secret: SecretOutcome,
};

export type SecretRequest = {
  kind: SecretKind,
  name: string,
  value?: SecretValue | null,
  vault?: string | null,
  vault_field?: string | null,
  passphrase?: SecretValue | null,
  remember?: boolean,
  request_id?: string | null,
};

export type SecretValue = string;

export type ServerFrame = {
  "type": "event",
  event: JsonValue,
} | {
  "type": "subscribed",
  session_id: string,
  last_seq: number,
} | {
  "type": "delivery",
  session_id: string,
  event_id: string,
  seq: number,
  delivery: Delivery,
  delivered_at?: string | null,
  joined?: boolean,
  joined_after?: number | null,
  quiet?: boolean,
} | {
  "type": "summary",
  sessions: Array<SessionSummary>,
} | {
  "type": "session.summary",
  session: SessionSummary,
} | {
  "type": "requests",
  requests: Array<OpenRequest>,
} | {
  "type": "cards",
  cards: Array<LiveCard>,
} | {
  "type": "card.state",
  card_id: string,
  values: { [key in string]: JsonValue },
  full: boolean,
} | {
  "type": "pong",
} | {
  "type": "error",
  code: string,
  message: string,
  session_id?: string | null,
};

export type Session = {
  id: string,
  project_id: string,
  owner_id: string,
  workspace_id?: string | null,
  worker_id?: string | null,
  cwd: string,
  title: string,
  title_source: TitleSource,
  slug: string,
  agent: Agent,
  auto_approve: boolean,
  wake_on_send: boolean,
  locked_by: LockedBy,
  last_seq: number,
  archived: boolean,
  archived_at?: string | null,
  state: SessionState,
  queue_len: number,
  last_read_seq: number,
  unread: number,
  created_at: string,
  updated_at: string,
  system?: boolean,
  held_by?: HeldBy | null,
  commands?: Array<string> | null,
  command_info?: Array<SlashCommand> | null,
  spawned_by?: SpawnedBy | null,
  permission_mode?: PermissionMode | null,
  effective_permission_mode?: PermissionMode | null,
  subagents?: number,
  background_tasks?: number,
  background_quiet?: boolean,
  output_per_s?: number,
  foreground_calls?: Array<string>,
  activity?: Activity | null,
  agent_cwd?: string | null,
  agent_options?: Array<AgentOption>,
  favorite_at?: string | null,
  muted_at?: string | null,
  input_at?: string | null,
  paused_at?: string | null,
  room_mode?: RoomMode | null,
  room_id?: string | null,
  approver?: ApproverInfo | null,
  approver_for?: number,
  move?: SessionMove | null,
  trigger?: SessionTrigger | null,
};

export type SessionCleanup = {
  session_id: string,
  workspace_path: string | null,
  cwd: string,
  event_ids: Array<string>,
};

export type SessionForked = {
  at_uuid: string,
  branch_from: string,
  orphaned_turns: number,
};

export type SessionInput = {
  session_id: string,
  event_id: string,
  text: string,
  artifact_ids: Array<string>,
  peer_prefix: Array<PeerPrefix>,
  peer?: PeerHeader | null,
  schedule_id?: string | null,
  trigger_id?: string | null,
  human?: boolean,
  approval?: InputApproval | null,
  quiet?: boolean,
  moved?: boolean,
  answers_question?: boolean,
  after_turn?: boolean,
};

export type SessionList = {
  sessions: Array<Session>,
};

export type SessionMove = {
  to_worker_id: string,
  to_worker: string,
  path: string,
  step: MoveStep,
  bytes_done?: number | null,
  bytes_total?: number | null,
  error?: string | null,
  failed_at?: MoveStep | null,
};

export type SessionOrder = {
  mode: SessionOrderMode,
  session_ids: Array<string>,
  sections: Array<SessionSection>,
};

export type SessionOrderMode = "state" | "recent" | "custom";

export type SessionSection = {
  id: string,
  name: string,
  session_ids: Array<string>,
};

export type SessionStart = {
  session_id: string,
  mode: StartMode,
  runtime: Runtime,
  acp_agent?: string | null,
  model?: string | null,
  agent_config?: { [key in string]: string },
  workspace_path: string | null,
  cwd: string,
  runtime_session_id?: string | null,
  system_prompt?: string | null,
  disallowed_tools: Array<string>,
  restricted: boolean,
  auto_approve: boolean,
  session_token: string,
  owner_is_worker_owner: boolean,
  ask_timeout_s: number,
  permission_mode?: PermissionMode | null,
  approver?: boolean,
  decider?: boolean,
  allow_rules?: Array<string>,
  fork?: ForkFrom | null,
  has_history?: boolean,
  provider?: Provider | null,
  browser?: boolean,
  no_wait?: boolean,
  mcp_servers?: Array<string>,
  skills?: Array<SkillRef>,
  agent_reactions?: AgentReactions | null,
  agent_api?: boolean,
  trigger?: boolean,
  task_tools?: boolean,
  agents?: Array<SkillRef>,
  max_artifact_bytes?: number | null,
  max_input_bytes?: number | null,
  publish_max_files?: number | null,
  publish_max_unpacked_bytes?: number | null,
};

export type SessionState = "archived" | "locked_vscode" | "worker_offline" | "waiting" | "error" | "running" | "paused" | "queued" | "idle" | "unknown";

export type SessionSummary = {
  session_id: string,
  project_id: string,
  title: string,
  state: SessionState,
  queue_len: number,
  unread: number,
  last_seq: number,
  last_read_seq: number,
  updated_at?: string | null,
  held_by?: HeldBy | null,
  permission_mode?: PermissionMode | null,
  effective_permission_mode?: PermissionMode | null,
  subagents?: number,
  background_tasks?: number,
  background_quiet?: boolean,
  output_per_s?: number,
  foreground_calls?: Array<string>,
  activity?: Activity | null,
  agent_cwd?: string | null,
  agent_options?: Array<AgentOption>,
  favorite_at?: string | null,
  muted_at?: string | null,
  input_at?: string | null,
  paused_at?: string | null,
  approver?: ApproverInfo,
  approver_for?: number | null,
  move?: SessionMove | null,
  trigger?: SessionTrigger | null,
};

export type SessionTrigger = {
  kind: TriggerKind,
  cron?: string | null,
  timezone?: string | null,
  next_run?: string | null,
  running: boolean,
};

export type SharedSecret = {
  secret_id: string,
  name: string,
  purpose: string,
};

export type SharedSecretValue = {
  value: SecretValue,
};

export type SideExchange = {
  question: string,
  response: string,
};

export type SideQuestionRequest = {
  text: string,
};

export type Skill = {
  id: string,
  kind: SkillKind,
  name: string,
  description?: string | null,
  allowed_tools: Array<string>,
  sha256: string,
  size: number,
  files: number,
  all_projects: boolean,
  project_ids: Array<string>,
  updated_at: string,
};

export type SkillFile = {
  path: string,
  size: number,
  executable?: boolean,
};

export type SkillFiles = {
  files: Array<SkillFile>,
};

export type SkillFromArtifact = {
  artifact_id: string,
  name: string,
  kind: SkillKind,
};

export type SkillKind = "skill" | "agent";

export type SkillList = {
  skills: Array<Skill>,
};

export type SkillRef = {
  name: string,
  sha256: string,
};

export type SkillRequest = {
  all_projects?: boolean | null,
  project_ids?: Array<string> | null,
};

export type SlashCommand = {
  name: string,
  description?: string | null,
  argument_hint?: string | null,
};

export type SpawnedBy = {
  session_id: string,
  address: string,
};

export type StartMode = "new" | "resume";

export type SubagentHistory = {
  request_id: string,
  session_id: string,
  task_id: string,
  after?: string | null,
  before?: string | null,
};

export type SubagentHistoryResult = {
  events: Array<Event>,
  truncated: boolean,
  continues?: boolean,
  task?: string | null,
};

export type SubagentLeftovers = {
  session_id: string,
  subagent: string,
  ended_s: number,
  commands: Array<LeftoverCommand>,
};

export type TaskStatus = "pending" | "in_progress" | "completed" | "unknown";

export type TaskUsage = {
  total_tokens: number,
  tool_uses: number,
  duration_ms: number,
};

export type Theme = "warm" | "graphite" | "contrast" | "warm_light" | "graphite_light" | "contrast_light";

export type TitleRequest = {
  request_id: string,
  session_id: string,
  user_text: string,
  agent_text: string,
};

export type TitleResult = {
  title: string,
};

export type TitleSource = "default" | "runtime" | "user";

export type TranscriptDrop = {
  request_id: string,
  transfer_id: string,
  runtime_session_id: string,
};

export type TranscriptExport = {
  session_id: string,
  request_id: string,
  transfer_id: string,
  runtime_session_id: string,
  part_bytes: number,
};

export type TranscriptImport = {
  session_id: string,
  request_id: string,
  transfer_id: string,
  runtime_session_id: string,
  workspace_path: string,
  bytes: number,
  sha256: string,
  part_bytes: number,
  title?: string | null,
  custom_title?: string | null,
  last_prompt?: string | null,
};

export type TranscriptSize = {
  path?: string | null,
  transcript_bytes: number,
  folder_bytes: number,
  held: boolean,
  free_bytes: number,
};

export type TranscriptSizeRequest = {
  request_id: string,
  runtime_session_id: string,
};

export type TranscriptSizeResult = {
  transcript_size: TranscriptSize,
};

export type TriggerKind = "hook";

export type Unpushed = {
  branch: string,
  commits: number,
};

export type UpstreamAnswer = {
  "upstream": JsonValue,
} | {
  "upstream_artifact": UpstreamArtifact,
};

export type UpstreamArtifact = {
  id: string,
  size: number,
  sha256: string,
};

export type UsageCell = {
  session: number,
  column: number,
  cost_usd: number,
  tokens: number,
  work_ms: number,
};

export type UsageHour = {
  cost_usd: number,
  tokens: number,
  work_ms: number,
};

export type UsageModel = {
  model?: string | null,
  tokens: CostTokens,
  cost_usd?: number | null,
  cost_parts?: CostParts | null,
};

export type UsageModelCell = {
  model: number,
  column: number,
  cost_usd: number,
  tokens: number,
};

export type UsageProject = {
  id: string,
  name: string,
};

export type UsageReport = {
  step: UsageStep,
  columns: Array<string>,
  projects: Array<UsageProject>,
  sessions: Array<UsageSession>,
  cells: Array<UsageCell>,
  models: Array<UsageModel>,
  model_cells: Array<UsageModelCell>,
  hours: Array<UsageHour>,
};

export type UsageSession = {
  id: string,
  project: number,
  title: string,
};

export type UsageStep = "hour" | "day" | "week" | "month";

export type VapidKey = {
  public_key: string | null,
};

export type VaultEntry = {
  id: string,
  name: string,
  user?: string | null,
  folder?: string | null,
  kind: VaultEntryKind,
};

export type VaultEntryKind = "secret" | "ssh_key";

export type VaultListRequest = {
  request_id: string,
};

export type VaultListResult = {
  vault_entries: Array<VaultEntry>,
};

export type Verdict = "deny" | "allow" | "ask";

export type VoiceInput = {
  sample_rate: number,
};

export type WaitingSession = {
  session_id: string,
  address: string,
  title: string,
};

export type WireError = {
  code: string,
  message: string,
  retryable: boolean,
  details?: JsonValue | null,
};

export type WorkerApprovalRequest = {
  request_id: string,
  kind: string,
  description: string,
  expires_at: string,
};

export type WorkerFrame = {
  "type": "hello",
  "payload": Hello,
} | {
  "type": "event",
  "payload": {
    event: Event,
  },
} | {
  "type": "session.state",
  "payload": {
    session_id: string,
    process_state: ProcessState,
    runtime_session_id?: string | null,
    locked_by: LockedBy,
    title?: string | null,
    held_by?: HeldBy,
    commands?: Array<string> | null,
    command_info?: Array<SlashCommand> | null,
    permission_mode?: PermissionMode | null,
    subagents?: number,
    background_tasks?: number,
    background_quiet?: boolean,
    foreground_calls?: Array<string>,
    activity?: Activity | null,
    agent_cwd?: string | null,
    agent_options?: Array<AgentOption>,
  },
} | {
  "type": "result",
  "payload": RequestResult,
} | {
  "type": "worker.approval.request",
  "payload": WorkerApprovalRequest,
} | {
  "type": "mirror.event",
  "payload": MirrorEvent,
} | {
  "type": "mcp.call",
  "payload": McpCall,
} | {
  "type": "mcp.cancel",
  "payload": McpCancel,
} | {
  "type": "mcp.upstream",
  "payload": McpUpstream,
} | {
  "type": "workspace.created",
  "payload": WorkspaceCreated,
} | {
  "type": "worker.limits",
  "payload": Limits,
} | {
  "type": "session.subagent_leftovers",
  "payload": SubagentLeftovers,
} | {
  "type": "session.long_runs",
  "payload": LongRuns,
} | {
  "type": "ack",
  "payload": Ack,
} | {
  "type": "error",
  "payload": WireError,
};

export type WorkflowAgent = {
  label: string,
  phase?: number | null,
  state: WorkflowAgentState,
  activity?: string | null,
  error?: string | null,
  total_tokens?: number | null,
  tool_uses?: number | null,
  start_ms?: number | null,
  duration_ms?: number | null,
};

export type WorkflowAgentState = "queued" | "running" | "done" | "failed" | "stopped" | "unknown";

export type WorkflowProgress = {
  phases: Array<string>,
  agents: Array<WorkflowAgent>,
};

export type Workspace = {
  id: string,
  project_id: string,
  worker_id: string,
  path: string,
  label: string,
  environment: string,
  kind: string,
  origin_workspace_id?: string | null,
  branch?: string | null,
  ephemeral: boolean,
  marked_for_deletion: boolean,
  created_by_hqc: boolean,
  mirror_enabled: boolean,
  hqc_rules: number,
  state: WorkspaceState,
  error?: string | null,
  missing?: boolean,
  repository?: string | null,
  created_at: string,
  updated_at: string,
};

export type WorkspaceConflict = {
  error: string,
  message: string,
  existing_workspace_id: string,
  existing_project_id: string,
  existing_path: string,
};

export type WorkspaceCreate = {
  request_id: string,
  path: string,
} & ({
  "kind": "clone",
  url: string,
  branch?: string | null,
} | {
  "kind": "worktree",
  origin: string,
  branch: string,
  new_branch?: boolean,
  base?: string | null,
});

export type WorkspaceCreated = {
  request_id: string,
  canonical?: string | null,
  error?: string | null,
};

export type WorkspaceDelete = {
  request_id: string,
  path: string,
  force?: boolean,
};

export type WorkspaceDeleteResult = {
  removed: boolean,
};

export type WorkspaceInspectResult = {
  git: boolean,
  dirty: Array<string>,
  dirty_count: number,
  unpushed: Array<Unpushed>,
};

export type WorkspaceKey = {
  name: string,
  fingerprint: string,
};

export type WorkspaceKeyDelete = {
  request_id: string,
  path: string,
  name: string,
};

export type WorkspaceKeyDeleteResult = {
  key_deleted: boolean,
};

export type WorkspaceKeysRequest = {
  request_id: string,
  path: string,
};

export type WorkspaceKeysResult = {
  keys: Array<WorkspaceKey>,
};

export type WorkspaceList = {
  workspaces: Array<Workspace>,
};

export type WorkspacePath = {
  request_id: string,
  path: string,
};

export type WorkspaceRule = {
  id: string,
  rule: string,
  created_at: string,
};

export type WorkspaceRuleList = {
  rules: Array<WorkspaceRule>,
};

export type WorkspaceRules = {
  workspace_path: string,
  allow_rules: Array<string>,
};

export type WorkspaceSource = {
  "kind": "clone",
  url: string,
  branch?: string | null,
} | {
  "kind": "worktree",
  origin: string,
  branch: string,
  new_branch?: boolean,
  base?: string | null,
};

export type WorkspaceState = "creating" | "ready" | "failed";

export type WorktreeOrigin = {
  path: string,
  origin: string,
};
