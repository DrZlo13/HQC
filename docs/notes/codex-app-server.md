# Codex App Server: the protocol hqc speaks (SPEC §8.6)

The worker's Codex adapter (`crates/hqc-worker/src/adapter/codex.rs`) speaks the JSON-RPC
protocol of `codex app-server` of **Codex 0.177.x** (`SUPPORTED` in the adapter). The protocol is
experimental and changes between releases, so the worker refuses another version at its start
(`hqc-worker` logs it, and `hello` names no `codex`).

The schema of that version is `codex_app_server_protocol.v2.schemas.json` as Codex 0.177.3
generates it (sha256 `07815987d36dbce253fcbc4d09a1cc1e375c724be0ebd4a7eb42df714cd2d890`); the
Codex repository publishes the same file at the tag `rust-v0.177.3`,
`codex-rs/app-server-protocol/schema/json/` **[verify that the published file has this hash]**.
The pinned 0.172.0's was `0acee8c04a62c5f78c81d89afae41384833043a1908dee07efb22e4de69df46c`.
Generate it from the installed binary:

```sh
codex app-server generate-json-schema --out /tmp/codex-schema
shasum -a 256 /tmp/codex-schema/codex_app_server_protocol.v2.schemas.json
```

To move to a new Codex version: generate the schema of it, diff it against the one of the
pinned version for the methods and fields below, adjust the adapter and its fake App Server in
`adapter/codex/tests.rs`, run the live check (T83), then move `SUPPORTED` and the hash here.

0.172 → 0.177 (SPEC 0.350): nothing the adapter uses changed. New and ignored: `Turn.clientTurnId`, the
`thread/sample/textDelta` notification, `threadId?` on `account/rateLimits/read`,
`imageGeneration.imageMetadata`, `promptWellbeingResults` in an agent message's moderation, new
`PlanType` values; `Model.serviceTiers` (`priority` on the installed models) stays unread. `model/list`
efforts are free strings (`ReasoningEffort`, as before): the new `persistent` (gpt-6.3-astra) is
passed through to `hello` like the others. `ApprovalsReviewer`'s default became `auto_review` for
eligible sessions, which the adapter's explicit `user` overrides. `-c` of `codex app-server` is
deprecated (the adapter passes `config` in `thread/start`). Checked live on 0.177.3 with a bare
client: `initialize`, `account/read`, `model/list`, `account/rateLimits/read`, `thread/start`
(read-only), `turn/start`, a declined `item/commandExecution/requestApproval`,
`serverRequest/resolved`, `thread/tokenUsage/updated`, `account/rateLimits/updated`,
`turn/completed`.

## What the adapter uses

Messages carry no `"jsonrpc"` field.

- Client requests: `initialize {clientInfo}` then the `initialized` notification;
  `account/read` (`requiresOpenaiAuth`, `account`); `model/list` (`data[].model`, `displayName`,
  `isDefault`, `hidden`, `supportedReasoningEfforts[].reasoningEffort`); `thread/start {cwd,
  approvalPolicy, approvalsReviewer, sandbox, model?, config, developerInstructions?}`;
  `thread/resume {threadId, cwd, approvalPolicy, approvalsReviewer, sandbox, model?, config,
  developerInstructions?, excludeTurns: true}` (`developerInstructions`: the session's system
  prompt, an agent's role in a room); `turn/start
  {threadId, input: [{type: "text", text, text_elements: []}], approvalPolicy?,
  approvalsReviewer?, sandboxPolicy?, model?}`; `turn/steer {threadId,
  expectedTurnId, input}`; `turn/interrupt {threadId, turnId}`; `account/rateLimits/read` (no
  params; `{rateLimits, rateLimitsByLimitId?}`, the whole state) while a reached limit is known
  and an update no longer names it.
- `approvalPolicy`: `on-request` (Ask, Auto) or `never` (Allow all); `sandbox`: `read-only`,
  `workspace-write`, `danger-full-access`; `sandboxPolicy` on a turn: `{type: "readOnly"}`,
  `{type: "workspaceWrite"}`, `{type: "dangerFullAccess"}`, sent only when the mode changed.
- `approvalsReviewer` (`ApprovalsReviewer`): always `user`. `auto_review` would send a request
  the sandbox raises to Codex's reviewer subagent (`request_reviewer_approval` in
  `codex-rs/core/src/tools/approvals.rs` of the tag), and it would reach the client only when
  Codex wants a person for it (`NeedsHumanApproval`: its own `prompt` rules), so the worker's
  `deny` would not see the rest; hqc's Auto answers the requests itself instead (SPEC §8.6).
- `config.mcp_servers.<name> = {command, args, env_vars: ["HQC_SESSION_TOKEN"]}`: hqc's servers,
  the token taken by name from the App Server's environment (`env_vars`, `RawMcpServerConfig` in
  `codex-rs/config/src/mcp_types.rs` of the tag), so no config Codex may keep holds it; and
  `config.shell_environment_policy.exclude = ["HQC_*"]` **[verify that `thread/start`'s `config`
  takes both as `-c` would, and that the partial policy keeps the user's own]**. The worker's
  rules on a server's tools as its config (same `RawMcpServerConfig`): `disabled_tools: [tool]`
  for a deny rule naming the tool (a server denied as a whole is left out),
  `default_tools_approval_mode: "approve"` for `hqc` and a server allowed as a whole,
  `tools.<tool>.approval_mode: "approve"` for an allowed tool (`AppToolApproval`: `auto`, the
  default, asks unless the tool's annotations say read-only or neither destructive nor
  open-world; `prompt`; `writes`; `approve` never asks; `requires_mcp_tool_approval_for_mode` in
  `codex-rs/core/src/mcp_tool_call.rs`).
- Notifications read: `turn/started`, `turn/completed` (`turn.status`: `completed`,
  `interrupted`, `failed` with `error.message` and `error.codexErrorInfo`, `unauthorized` read
  as signed out), `item/started` and `item/completed` (`commandExecution`, `fileChange`,
  `mcpToolCall`, `reasoning`; `webSearch`, which `item/started` sends empty and `item/completed`
  with `query`, `action {type: search {query, queries} | openPage {url} | findInPage {url,
  pattern} | other}` and `results[{title, url, …}]`; `contextCompaction {id}`;
  `subAgentActivity {id, kind: started | interacted | interrupted | completed, agentThreadId,
  agentPath, model?}`), `item/agentMessage/delta`, `item/reasoning/summaryTextDelta`,
  `turn/plan/updated`, `thread/tokenUsage/updated` (`last`, `total`, `modelContextWindow`),
  `thread/name/updated`, `serverRequest/resolved`; `error {error {message, codexErrorInfo},
  willRetry}` (a retry's message is "Reconnecting... n/m", `codexErrorInfo.
  responseStreamDisconnected.httpStatusCode`), `warning {threadId?, message}`, `guardianWarning
  {threadId, message}`, `configWarning` and `deprecationNotice {summary, details}` (logged),
  `model/rerouted {fromModel, toModel, reason}`; `account/rateLimits/updated {rateLimits
  {limitId, primary, secondary: {usedPercent, windowDurationMins, resetsAt}, rateLimitReachedType}}`
  (no `threadId`; values an update leaves out keep what an earlier one said).
- A subagent's thread (`agentThreadId` of `subAgentActivity started`; App Server 0.172 sends no
  `thread/started` for it) sends its `turn/started`, `item/*`, `thread/tokenUsage/updated`,
  `turn/completed` (with its `items` and its last `agentMessage`) and its server requests on the
  same connection with its `threadId`; `turn/interrupt {threadId, turnId}` with its thread and
  turn stops it alone (answered `{}`, its `turn/completed` `interrupted` at once; a command it ran
  goes on to its end). A notification of any other `threadId` is not the session's.
- Server requests answered: `item/commandExecution/requestApproval` and
  `item/fileChange/requestApproval` (`decision`: `accept`, `acceptForSession`, `decline`,
  `cancel`), `item/tool/requestUserInput` (`answers.<id>.answers[]`),
  `mcpServer/elicitation/request` (`McpServerElicitationRequestParams`: `serverName`, `threadId`,
  `turnId?`, `mode` `form` / `url` / `openai/form` / `openaiForm`, `message`, `requestedSchema`
  or `url`, `_meta`). Codex's own approval of an MCP tool call is a `form` with an empty schema
  and `_meta {codex_approval_kind: "mcp_tool_call", tool_name, tool_params?, tool_title?,
  tool_description?, tool_annotations?, persist?: "session" | "always" | [both]}`
  (`codex-rs/protocol/src/mcp_approval_meta.rs`); other kinds (`browser_auth`,
  `tool_suggestion`) are declined. The answer (`McpServerElicitationRequestResponse`):
  `{action: accept | decline | cancel, content?, _meta?}`; for a tool call `accept` approves once,
  `accept` with `_meta.persist: "session"` for the session (`"always"` would write Codex's config:
  not offered), `decline` rejects ("user rejected MCP tool call"), `cancel` aborts. A server's own
  `form` is answered with its typed `content`, a `url` without. Others get "method not found".

## Not used yet

`thread/fork`, `review/start`, `account/login/start` with
`chatgptDeviceCode` (signing in from hqc), `collabAgentToolCall` (`wait` on a subagent), a
subagent's task (encrypted in `subAgentActivity`) and its history (`thread/read`).
