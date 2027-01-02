//! Worker <-> hub frames, SPEC §5. Every frame is `{id, type, payload}`; a reply
//! (`ack`, `hello.ack`, `error`) reuses the `id` of the frame it answers.
//!
//! Frames are strict (SPEC §5.2): the protocol version is agreed in `hello`, and a frame
//! that does not parse is answered with `error` [`error_code::INVALID_FRAME`].
//!
//! Typed here: the frames of iteration 1 (docs/ITERATION-1.md, T1) and the folder requests
//! `fs.stat` / `fs.list_dirs` with their `result` (T14), confirmations outside a session
//! `worker.approval.request` / `worker.approval.response` (T17), `title.request` with its
//! `result` (T24), the MCP calls `mcp.call` / `mcp.cancel` and `mcp.result` (T30), the
//! workspaces hqc creates and deletes `workspace.create` / `workspace.created`,
//! `workspace.inspect`, `workspace.delete` (T45). Later iterations: hub -> worker
//! `session.steer`, `model.proxy`.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::event::{ClarifyAction, ClarifyAnswer, Event, LiveKind};

/// `{id, type, payload}`; `body` supplies `type` and `payload`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Envelope<T> {
    pub id: String,
    #[serde(flatten)]
    pub body: T,
}

impl<T> Envelope<T> {
    pub fn new(id: impl Into<String>, body: T) -> Self {
        Self {
            id: id.into(),
            body,
        }
    }

    /// A reply to this frame: same `id`, new body.
    pub fn reply<U>(&self, body: U) -> Envelope<U> {
        Envelope {
            id: self.id.clone(),
            body,
        }
    }
}

/// `ack {event_id?, seq?}` (SPEC §5, §5.2).
/// - to `event`: `{event_id, seq}`; `seq` of the stored event for a duplicate, absent when
///   the event was dropped for an unknown session;
/// - to `session.input`: `{event_id}` of the delivered input, with `joined: true` when the
///   runtime took it into the turn already running (SPEC §17.2), or `quiet: true` when it
///   wrote it into the agent's history without a turn (a Stop, SPEC §8.1);
/// - to `session.permission_mode` with `restart_turn`: `{turn_cut: true}` when the worker
///   stopped the running turn for the switch (SPEC 0.363);
/// - otherwise `{}`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Ack {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seq: Option<u64>,
    /// To `session.input` (since SPEC 0.68): the input went into the turn already running
    /// (Claude Code takes what the user writes meanwhile at its next step, as the VS Code tab
    /// does). It is delivered but opens no turn. Sent only when true. An `hqc_ask` the runtime
    /// carried into its next turn (SPEC 0.302) is acked so after the worker's `status running`,
    /// which opens that turn on the hub.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub joined: bool,
    /// To `session.input` (since SPEC 0.231): the input waited when the owner pressed Stop, and
    /// the runtime wrote it into the agent's history without starting a turn: the agent knows
    /// it next time and does not act on it now. It is delivered but opens no turn. Sent only
    /// when true.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub quiet: bool,
    /// To `session.permission_mode` with `restart_turn` (since SPEC 0.363): the worker stopped
    /// the running turn for the switch, so the hub sends the note that starts the next one. Sent
    /// only when true.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub turn_cut: bool,
    /// To `workspace.rules`: the web page of the repository the folder is a clone of, made from
    /// its `origin` remote, e.g. `https://github.com/DrZlo13/hqc`, at most [`MAX_REPOSITORY`]
    /// bytes. Absent when the folder has no `origin` or its address has no web page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository: Option<String>,
}

/// The longest `Ack.repository`.
pub const MAX_REPOSITORY: usize = 2048;

/// `skip_serializing_if` of a count whose absence means 0.
pub(crate) fn is_zero(n: &u32) -> bool {
    *n == 0
}

/// `session.state.activity` (since SPEC 0.179): what the agent waits on now, shown in the
/// chat's activity line instead of "Agent is working" (SPEC §5.4, §17.1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Activity {
    /// A request to the model API failed and will be retried.
    Retrying(crate::event::ApiRetry),
    /// The runtime compacts the conversation.
    Compacting,
    /// The model thinks, `estimated_tokens` so far by the runtime's estimate; 0 before the
    /// first one, from the request on.
    Thinking { estimated_tokens: u64 },
    /// The model writes a call of `tool`, `estimated_tokens` of its input so far by the
    /// worker's estimate.
    Writing { tool: String, estimated_tokens: u64 },
    /// A kind this hub does not know (a newer worker's): the rest of `session.state` still
    /// reads, and clients show none.
    #[serde(other)]
    Unknown,
}

/// One choice an agent offers for a setting of its own (since SPEC 0.281; ACP: a select config
/// option, SPEC §8.2): `session.state.agent_options`, and per agent in the worker's
/// `capabilities.acp_agents[].config`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct AgentOption {
    /// The agent's id of the option, as `session/set_config_option` takes it.
    pub id: String,
    /// What it sets: `model` or `thought_level` (the agent's own category).
    pub category: String,
    /// The agent's name of the option.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The value set now. Absent — not told.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current: Option<String>,
    /// The values it takes, in the agent's order (groups flattened).
    pub values: Vec<AgentOptionValue>,
}

/// A value of an [`AgentOption`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct AgentOptionValue {
    pub value: String,
    /// The agent's name of it. Absent — `value`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// The categories of an agent's options hqc offers as menus (SPEC §8.2): the mode stays hqc's.
pub const AGENT_OPTION_CATEGORIES: [&str; 2] = ["model", "thought_level"];

/// `error {code, message, retryable, details?}` (SPEC §5).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct WireError {
    /// One of [`error_code`]; the list is open, an unknown code is treated as `internal`.
    pub code: String,
    pub message: String,
    pub retryable: bool,
    /// `{min_version}` for `protocol_version_unsupported`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<serde_json::Value>,
}

/// Initial error codes (SPEC §5).
pub mod error_code {
    pub const PROTOCOL_VERSION_UNSUPPORTED: &str = "protocol_version_unsupported";
    pub const UNAUTHORIZED: &str = "unauthorized";
    pub const UNKNOWN_SESSION: &str = "unknown_session";
    pub const INVALID_FRAME: &str = "invalid_frame";
    pub const AGENT_START_FAILED: &str = "agent_start_failed";
    pub const INTERNAL: &str = "internal";
    /// `session.input_now` of an input the runtime cannot take into the running turn now (no
    /// turn runs, a request waits for an answer): the owner's press of Send now is refused.
    pub const NOT_NOW: &str = "not_now";
    /// `session.mcp_reconnect` of a session whose agent's process does not run.
    pub const NOT_RUNNING: &str = "not_running";
    /// `session.mcp_reconnect` refused by the runtime, with its own text, or by the worker while
    /// another server's reconnect runs.
    pub const MCP_RECONNECT_FAILED: &str = "mcp_reconnect_failed";
    /// `mirror.event` of a new transcript over the worker's daily limit of imported sessions
    /// (SPEC §9.1, §20); retryable: the worker reads the transcript again later.
    pub const MIRROR_QUOTA: &str = "mirror_quota";
    /// `workspace.rules` of a folder inside `allowed_roots` that is gone from the disk or is
    /// no longer a directory (SPEC 0.282): the hub marks the workspace `missing` and sends it
    /// no rules until the worker acknowledges them again.
    pub const WORKSPACE_MISSING: &str = "workspace_missing";
    /// `session.export` of a session whose agent runs, has input queued or waits for a slot.
    pub const STILL_RUNNING: &str = "still_running";
    /// `session.export` while the worker's queue to the hub still holds entries of the session
    /// or of its transcript after the wait.
    pub const OUTBOX_BUSY: &str = "outbox_busy";
    /// The worker has no conversation file of that session, or no record of that transfer.
    pub const NOT_FOUND: &str = "not_found";
    /// The folder of the conversation, or the one it goes to, is outside `allowed_roots`.
    pub const OUTSIDE_ROOTS: &str = "outside_roots";
    /// A live process outside the worker has the conversation file open.
    pub const HELD: &str = "held";
    /// The conversation file is over [`MAX_TRANSFER_BYTES`](crate::frame::MAX_TRANSFER_BYTES).
    pub const TOO_LARGE: &str = "too_large";
    /// A copy of the conversation lies on this worker already; `details.path` is where.
    pub const COPY_EXISTS: &str = "copy_exists";
    /// Less free space for the conversation file than its size.
    pub const NO_SPACE: &str = "no_space";
    /// The file is not what the frame says (size or sha256 of what came down), or it changed
    /// since this worker handed it out.
    pub const TRANSFER_MISMATCH: &str = "transfer_mismatch";
}

/// Frames sent by the worker (SPEC §5.4).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(tag = "type", content = "payload")]
pub enum WorkerFrame {
    #[serde(rename = "hello")]
    Hello(Hello),
    /// `event.session_id` identifies the session; it is not repeated in the frame (SPEC §5.4).
    #[serde(rename = "event")]
    Event { event: Event },
    #[serde(rename = "session.state")]
    SessionState {
        session_id: Uuid,
        process_state: ProcessState,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        runtime_session_id: Option<String>,
        locked_by: LockedBy,
        /// A title the runtime gave the session (Claude Code: the `ai-title` record of the
        /// transcript, SPEC §8.1). The hub applies it only while the user has not renamed
        /// the session (`title_source`, SPEC §3 Session).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        /// Who outside hqc holds the transcript open (SPEC §9.3): absent — the worker has
        /// no registry data, `null` — nobody, an object — a live process. With the nil
        /// `session_id` the frame is only a holder report: the hub finds the session by
        /// `runtime_session_id` and ignores `process_state` and `locked_by`.
        #[serde(default, skip_serializing_if = "Option::is_none", with = "maybe_null")]
        #[cfg_attr(test, ts(optional, as = "Option<HeldBy>"))]
        held_by: Option<Option<HeldBy>>,
        /// Slash commands the runtime offers, without the `/` (Claude Code: the answer to
        /// `initialize`, `system/commands_changed`, `system/init`, SPEC §8.1). Absent — not
        /// known yet; the worker repeats the last list in every following `session.state`,
        /// like `title`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        commands: Option<Vec<String>>,
        /// The commands of `commands`, in the same order, with what the runtime says of each
        /// (since SPEC 0.162); a hub that knows the field takes it instead of `commands`.
        /// Sent with `commands`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        command_info: Option<Vec<SlashCommand>>,
        /// The permission mode the session's agent runs in (T38), as the worker decided it
        /// and the runtime confirmed it; repeated in every following `session.state`.
        /// Absent — not known yet.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        permission_mode: Option<PermissionMode>,
        /// How many subagents the session's agent runs now (since SPEC 0.68; Claude Code:
        /// from `system/task_started` with `task_type: local_agent` to the task's end, in
        /// the background or not, SPEC §8.1). Repeated in every following `session.state`,
        /// 0 when the agent is stopped. Absent — 0.
        #[serde(default, skip_serializing_if = "is_zero")]
        subagents: u32,
        /// How many background tasks the runtime lists for the session's agent now (since
        /// SPEC 0.104; Claude Code: the `tasks` of `system/background_tasks_changed`, its own
        /// background commands and subagents and theirs, since SPEC 0.166 without those marked
        /// `ambient: true`, SPEC §8.1). Repeated in every following `session.state`, 0 when
        /// the agent is stopped. Absent — 0.
        #[serde(default, skip_serializing_if = "is_zero")]
        background_tasks: u32,
        /// Every subagent and background task counted in `subagents` and `background_tasks`
        /// has its long-run notes off (`session.long_run_notes`), so the session is not at
        /// work for the owner's purposes (since SPEC 0.374). False when none is counted.
        /// Repeated in every following `session.state`, false when the agent is stopped.
        /// Absent — false.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        background_quiet: bool,
        /// The calls of the agent itself the runtime runs in the foreground now and can move to
        /// the background (`session.background`), by `call_id` (since SPEC 0.125; Claude Code:
        /// the Bash calls and subagents of its `task_started` with `is_backgrounded: false`,
        /// SPEC §8.1). Repeated in every following `session.state`, empty when the agent is
        /// stopped. Absent — none.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        foreground_calls: Vec<String>,
        /// What the agent waits on now that its output does not show (since SPEC 0.179,
        /// Claude Code: SPEC §8.1). Repeated in every following `session.state`, none when
        /// the agent is stopped. Absent — none.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        activity: Option<Activity>,
        /// The absolute directory the session's agent works in now, when it is not the
        /// session's work directory (since SPEC 0.267; Claude Code: the `cwd` of the
        /// transcript's last record at the end of a turn, after a `cd` or `EnterWorktree`,
        /// SPEC §8.1). Repeated in every following `session.state`; absent — the work
        /// directory, or not known, and always when the agent is stopped.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent_cwd: Option<String>,
        /// The choices the session's agent offers for its model and its thinking level, as it
        /// last told them (since SPEC 0.281; ACP: its select config options of category `model`
        /// and `thought_level`, SPEC §8.2). Repeated in every following `session.state`, none
        /// when the agent is stopped. Absent — none.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        agent_options: Vec<AgentOption>,
    },
    /// Reply to a hub request (`fs.stat`, `fs.list_dirs`, `title.request`, ...): same `id` as
    /// the request.
    #[serde(rename = "result")]
    Result(RequestResult),
    /// A confirmation the worker needs from its owner outside any session (SPEC §10.2); the
    /// hub acks it and answers later with `worker.approval.response`.
    #[serde(rename = "worker.approval.request")]
    WorkerApprovalRequest(WorkerApprovalRequest),
    /// An event read from a Claude Code transcript by the mirror (SPEC §9.1, §9.2); goes
    /// through the outbox and is answered like `event`.
    #[serde(rename = "mirror.event")]
    MirrorEvent(MirrorEvent),
    /// A tool call of an agent's hqc MCP server (SPEC §5.2, §7); answered with `mcp.result`.
    #[serde(rename = "mcp.call")]
    McpCall(McpCall),
    /// The runtime gave up a call (`notifications/cancelled`) or the MCP process exited with
    /// it open (SPEC §5.2, §7.2); answered with `ack {}`.
    #[serde(rename = "mcp.cancel")]
    McpCancel(McpCancel),
    /// A request of the stdio relay of a remote MCP server the hub keeps (SPEC 0.235, iteration
    /// 7); answered with `mcp.result` under its `request_id`, cancelled with `mcp.cancel`. Sent
    /// directly, never through the outbox: a call to a remote service is not made late.
    #[serde(rename = "mcp.upstream")]
    McpUpstream(McpUpstream),
    /// The outcome of `workspace.create` (T45, SPEC §5.4); answered with `ack {}`. Sent when
    /// the clone ends and again whenever the hub repeats the `workspace.create`.
    #[serde(rename = "workspace.created")]
    WorkspaceCreated(WorkspaceCreated),
    /// The usage limits of the account the worker's agents run on, as the runtime last
    /// reported them (since SPEC 0.81, §5.4); answered with `ack {}`.
    #[serde(rename = "worker.limits")]
    WorkerLimits(Limits),
    /// Background commands a subagent left running are still running a while after it
    /// reported (since SPEC 0.203, §5.4, §8.1); answered with `ack {}`.
    #[serde(rename = "session.subagent_leftovers")]
    SubagentLeftovers(SubagentLeftovers),
    /// Background commands or subagents of the session's agent that have run for a long time
    /// (since SPEC 0.244, §5.4, §8.1); answered with `ack {}`.
    #[serde(rename = "session.long_runs")]
    LongRuns(LongRuns),
    #[serde(rename = "ack")]
    Ack(Ack),
    #[serde(rename = "error")]
    Error(WireError),
}

/// `session.subagent_leftovers {session_id, subagent, ended_s, commands}` (since SPEC 0.203,
/// §5.4): a subagent of the session's agent that reported a while ago, and the background
/// commands it started that the runtime still lists (Claude Code, §8.1). The hub tells the agent
/// with a note.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct SubagentLeftovers {
    pub session_id: Uuid,
    /// The subagent's task (Claude Code: the `description` of its `task_started`).
    pub subagent: String,
    /// Seconds since the subagent reported.
    pub ended_s: u64,
    pub commands: Vec<LeftoverCommand>,
}

/// One command of [`SubagentLeftovers`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct LeftoverCommand {
    /// The runtime's id of the task, which its own tool for stopping a task takes.
    pub task_id: String,
    /// The command's `description` in the runtime's list.
    pub description: String,
    /// Seconds since the command started.
    pub running_s: u64,
}

/// `session.long_runs {session_id, tasks}` (since SPEC 0.244, §5.4): the background commands and
/// subagents of the session's agent that have just run through another `long_run_note` of the
/// worker (55 minutes unless written). The hub tells the agent with a note.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct LongRuns {
    pub session_id: Uuid,
    pub tasks: Vec<LongRun>,
}

/// One task of [`LongRuns`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct LongRun {
    /// The runtime's id of the task, which its own tool for stopping a task takes.
    pub task_id: String,
    /// [`LiveKind::Agent`] (a subagent) or [`LiveKind::Command`]; no other is sent.
    pub kind: LiveKind,
    /// The task's description in the runtime's list.
    pub description: String,
    /// Seconds since the task started.
    pub running_s: u64,
}

/// `mcp.call {request_id, session_token, tool, args}` (SPEC §5.2, §7). `request_id` is a
/// uuid the worker makes up per call; `session_token` is the one of the session's latest
/// `session.start`, which the hub checks together with the worker that runs the session. A
/// fast tool is answered at once with `mcp.result` under the same frame `id`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct McpCall {
    pub request_id: String,
    pub session_token: String,
    /// One of [`crate::mcp::TOOLS`].
    pub tool: String,
    /// The tool's arguments as the agent gave them, at most [`crate::mcp::MAX_ARGS`] bytes.
    pub args: serde_json::Value,
    /// The `event_id` of the input whose turn made the call, as the worker handed it to the
    /// runtime (since SPEC 0.39). The hub takes the call's chain from it when it is the
    /// session's input not older than its last delivered one (an `ack` lost in a reconnect
    /// leaves the hub a turn behind, SPEC §7.1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_input: Option<Uuid>,
}

/// `mcp.upstream {request_id, session_token, server, method, params}` (SPEC 0.235): a JSON-RPC
/// request of the agent's CLI to the remote MCP server `server`, which the hub makes with the
/// token or sign-in it keeps. `method` is `initialize`, `tools/list` or `tools/call`. The
/// answer is `mcp.result` whose `result` is [`UpstreamAnswer`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct McpUpstream {
    pub request_id: String,
    pub session_token: String,
    pub server: String,
    pub method: String,
    #[serde(default)]
    pub params: serde_json::Value,
    /// Only on a script's `tools/call` the worker let run (SPEC 0.321): the finished text of the
    /// `system script_call` line (who called, what, why, with which arguments), which the hub
    /// stores in the caller's session when it dispatches the call, after its checks and limits.
    /// Absent on the agent's own relay calls and on `initialize` and `tools/list`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script_call: Option<String>,
}

/// The `result` of the `mcp.result` that answers [`McpUpstream`]: the server's JSON-RPC result
/// itself, or (a result over [`crate::mcp::UPSTREAM_INLINE`]) the artifact the hub stored it as.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum UpstreamAnswer {
    Upstream(serde_json::Value),
    UpstreamArtifact(UpstreamArtifact),
}

/// A large upstream result, stored by the hub as a short-lived artifact of the owner.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct UpstreamArtifact {
    pub id: Uuid,
    pub size: u64,
    pub sha256: String,
}

/// `mcp.cancel {request_id, reason}` (SPEC §5.2, §7.2): one of [`crate::mcp::cancel_reason`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct McpCancel {
    pub request_id: String,
    pub reason: String,
}

/// `mcp.result {request_id, result | error}` (SPEC §5.2, §5.3): exactly one of the two.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct McpResult {
    pub request_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<McpError>,
}

impl McpResult {
    pub fn ok(request_id: impl Into<String>, result: serde_json::Value) -> Self {
        Self {
            request_id: request_id.into(),
            result: Some(result),
            error: None,
        }
    }

    pub fn err(request_id: impl Into<String>, code: &str, message: impl Into<String>) -> Self {
        Self {
            request_id: request_id.into(),
            result: None,
            error: Some(McpError::new(code, message)),
        }
    }

    /// The result, or the error (also for a frame that carries neither).
    pub fn outcome(self) -> Result<serde_json::Value, McpError> {
        match (self.result, self.error) {
            (_, Some(e)) => Err(e),
            (Some(r), None) => Ok(r),
            (None, None) => Err(McpError::new(
                crate::mcp::error_code::INTERNAL,
                "mcp.result without result or error",
            )),
        }
    }
}

/// The one shape of every tool error (SPEC §7): `code` is one of
/// [`crate::mcp::error_code`], the list is open.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct McpError {
    pub code: String,
    pub message: String,
}

impl McpError {
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }
}

/// `worker.approval.request {request_id, kind, description, expires_at}` (SPEC §5.4, §10.2).
/// The hub writes it into the worker's service session as `approval.request` with the
/// options [`worker_approval::ONCE`] / [`worker_approval::DENY`]. Sent again with the same
/// `request_id` after a reconnect while the worker still waits; the hub stores it once.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct WorkerApprovalRequest {
    pub request_id: String,
    /// One of [`worker_approval`]'s kinds; the list is open.
    pub kind: String,
    pub description: String,
    pub expires_at: DateTime<Utc>,
}

/// Kinds and options of `worker.approval.*` (SPEC §10.2).
pub mod worker_approval {
    /// `session.start` in a folder the worker has not run sessions in yet, for a session
    /// the worker owner did not start (SPEC §10.2).
    pub const WORKSPACE_USE: &str = "workspace.use";
    /// Iteration 4 (SPEC §13.1, §13.2).
    pub const WORKSPACE_CREATE: &str = "workspace.create";
    pub const WORKSPACE_DELETE: &str = "workspace.delete";
    /// Option ids of the `approval.request` the hub writes, and of the answer.
    pub const ONCE: &str = "once";
    pub const DENY: &str = "deny";
}

/// `mirror.event {workspace_path, runtime_session_id, cwd, event, title?, recent}` (SPEC
/// §5.4, §9.2). The hub finds the session by the worker and `runtime_session_id` (the
/// transcript's uuid) and creates it in the workspace's project when there is none; the
/// worker does not know hqc session ids, so `event.session_id` is ignored (the worker sends
/// the nil uuid). `author` is replaced by the hub too: the workspace owner for
/// `user.message`, the session's agent otherwise.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct MirrorEvent {
    /// The mirrored workspace (`mirror.set`) the transcript's `cwd` lies in.
    pub workspace_path: String,
    pub runtime_session_id: String,
    /// Absolute working directory from the transcript's records.
    pub cwd: String,
    pub event: Event,
    /// The transcript's last `ai-title`, if any (SPEC §8.1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// The transcript was modified less than [`MIRROR_RECENT_S`] seconds before the worker
    /// read this record: someone writes it now (SPEC §9.1, §9.3). Old history (an import)
    /// comes with `false`.
    #[serde(default)]
    pub recent: bool,
    /// As in `session.state`: absent without registry data, `null` when no process
    /// outside hqc holds the transcript.
    #[serde(default, skip_serializing_if = "Option::is_none", with = "maybe_null")]
    #[cfg_attr(test, ts(optional, as = "Option<HeldBy>"))]
    pub held_by: Option<Option<HeldBy>>,
}

/// The quiet period of SPEC §9.1/§9.3: a transcript written within it is live in VS Code.
pub const MIRROR_RECENT_S: u64 = 30;

/// A slash command of the runtime (since SPEC 0.162; Claude Code: the `commands` of its
/// answer to `initialize` and of `system/commands_changed`, SPEC §8.1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct SlashCommand {
    /// Without the `/`.
    pub name: String,
    /// One line on what it does. Absent — the runtime said nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// What it takes after the name, e.g. `[--force]`. Absent — nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub argument_hint: Option<String>,
}

/// A live Claude Code process outside hqc that holds a transcript open (SPEC §9.3): an entry
/// of `<claude config>/sessions/<pid>.json` whose process exists and is not the worker's.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct HeldBy {
    /// `entrypoint` of the entry: `claude-vscode` for the VS Code extension, `cli`,
    /// `sdk-cli` and others; the list is open.
    pub entrypoint: String,
    /// `idle` | `busy`; the list is open.
    pub status: String,
}

/// `Option<Option<T>>` for a field that may be absent (`None`), `null` (`Some(None)`) or a
/// value: serde alone reads `null` as absent.
pub mod maybe_null {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S: Serializer, T: Serialize>(
        v: &Option<Option<T>>,
        s: S,
    ) -> Result<S::Ok, S::Error> {
        match v {
            Some(inner) => inner.serialize(s),
            None => s.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
        d: D,
    ) -> Result<Option<Option<T>>, D::Error> {
        Option::<T>::deserialize(d).map(Some)
    }
}

/// `workspace.list_candidates {request_id}` -> `result` [`CandidatesResult`] (SPEC §5.3,
/// §9.1). `request_id` equals the frame `id`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct ListCandidates {
    pub request_id: String,
}

/// `mirror.set {workspace_path, enabled}` -> `ack` (SPEC §5.3, §9.2). The hub sends it for
/// every workspace with `mirror_enabled` after `hello` and when one is created; the worker
/// mirrors only paths inside its `allowed_roots`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct MirrorSet {
    pub workspace_path: String,
    pub enabled: bool,
    /// The hub's sessions of this workspace with a transcript (T21, SPEC §9.1): the worker's
    /// first pass over such a transcript skips records not newer than `since_ts`, the last
    /// event the hub has, so enabling the mirror on a workspace with hqc sessions brings no
    /// duplicates. Absent when empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sessions: Vec<MirrorSince>,
}

/// One element of [`MirrorSet::sessions`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct MirrorSince {
    pub runtime_session_id: String,
    pub since_ts: DateTime<Utc>,
}

/// `session.cleanup {session_id, workspace_path | null, cwd, event_ids[]}` -> `ack` (T21, SPEC
/// §5.3, §17.4): the session was archived or deleted. The worker removes
/// `<workspace>/<cwd>/.hqc/inbox/<event_id>` of the listed inputs (only inside `allowed_roots`
/// and the workspace); for a session without workspace (`null`) it removes nothing (since SPEC
/// 0.337: the scratch folders of restricted sessions are gone). Nothing else is deleted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct SessionCleanup {
    pub session_id: Uuid,
    pub workspace_path: Option<String>,
    pub cwd: String,
    /// Inputs of the session that carried artifacts (their inbox folders).
    #[serde(default)]
    pub event_ids: Vec<Uuid>,
}

/// Result of `workspace.list_candidates`: working directories (from the records' `cwd`)
/// that have Claude Code transcripts, inside the worker's `allowed_roots`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct CandidatesResult {
    pub candidates: Vec<Candidate>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Candidate {
    pub path: String,
    pub sessions_count: u32,
    /// Modification time of the newest transcript.
    pub last_active: DateTime<Utc>,
}

/// Frames sent by the hub (SPEC §5.3).
///
/// There is no `approval.cancel` frame: when the hub closes a request itself (timeout,
/// answer from another device, archiving) it writes the `approval.cancel` event and sends
/// `approval.response` with the option whose `canonical` is `deny` (SPEC §5.3, §10.1).
/// A clarify request is closed the same way: `clarify.cancel` event plus `clarify.response`
/// with empty `answers`.
// `session.start` is the largest by far; a frame lives only while it is sent or handled, so its
// size is not worth a box at every construction and match.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(tag = "type", content = "payload")]
pub enum HubFrame {
    /// Reply to `hello`; a rejected `hello` gets `error` `protocol_version_unsupported`.
    #[serde(rename = "hello.ack")]
    HelloAck {
        protocol_version: u32,
        worker_id: Uuid,
        server_time: DateTime<Utc>,
        /// The worker's service session (SPEC §10.2): its log lines go there as `system`
        /// events. Absent from hubs before T17.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        system_session_id: Option<Uuid>,
    },
    #[serde(rename = "session.start")]
    SessionStart(SessionStart),
    #[serde(rename = "session.input")]
    SessionInput(SessionInput),
    /// Abort the current turn. With `quiet` (since SPEC 0.231, sent only by the owner's own Stop
    /// of a session or room, never by a pause) what waited at the Stop (inputs held by the
    /// worker, and those the runtime dropped from the turn) is written into the agent's history
    /// without a turn and acked `quiet` ([`Ack::quiet`]); a slash command among them fails with
    /// "cancelled by Stop". Without it, and with `quiet` but no turn running, nothing is marked.
    /// Without it (a pause, a move to another worker) the worker forgets the inputs it holds for
    /// after the turn: they are `pending` in the hub, which sends them again.
    /// A worker older than 0.231 ignores the field and stops as before.
    /// Since SPEC 0.311: the owner changed the agent reactions or turned them on or off; the
    /// session's hqc MCP server lists `hqc_react` anew (`notifications/tools/list_changed`).
    /// `agent_reactions` absent: no `hqc_react`. No answer; a worker that does not run the
    /// session ignores it.
    #[serde(rename = "session.agent_reactions")]
    SessionAgentReactions {
        session_id: Uuid,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent_reactions: Option<AgentReactions>,
    },
    #[serde(rename = "session.stop")]
    SessionStop {
        session_id: Uuid,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        quiet: bool,
    },
    /// Move the agent's running call `call_id` (the client sends one of
    /// `session.state.foreground_calls`) to the background; the agent goes on (since SPEC
    /// 0.125). Answered with `ack`, also when no agent runs or `call_id` is empty; what the
    /// runtime answers is the worker's log.
    #[serde(rename = "session.background")]
    SessionBackground { session_id: Uuid, call_id: String },
    /// Stop the agent's task `task_id` alone, one of `subagents.live` (the client sends a row
    /// with `stoppable`); the turn and the other tasks go on (since SPEC 0.161). Answered with
    /// `ack`, also when no agent runs; what the runtime answers is the worker's log.
    #[serde(rename = "session.stop_task")]
    SessionStopTask { session_id: Uuid, task_id: String },
    /// Turn the long-run notes about the agent's task `task_id` on or off (`on`), one of
    /// `subagents.live` (the client sends a row with `long_run_notes`); the task and the turn
    /// go on (since SPEC 0.362). Answered with `ack`, also when no agent runs; the runtime
    /// keeps the choice for the task's lifetime, and the row's `long_run_notes` shows it.
    #[serde(rename = "session.long_run_notes")]
    SessionLongRunNotes {
        session_id: Uuid,
        task_id: String,
        on: bool,
    },
    /// Reconnect MCP server `server` of the session's running agent, mid-turn too (since SPEC
    /// 0.416; Claude Code: `mcp_reconnect`): answered with `result` [`McpReconnectResult`] once
    /// it is connected, or `error` [`error_code::MCP_RECONNECT_FAILED`] with the runtime's
    /// text, or [`error_code::NOT_RUNNING`] when no agent runs.
    #[serde(rename = "session.mcp_reconnect")]
    SessionMcpReconnect(McpReconnect),
    /// A side question for the session's agent (since SPEC 0.232): the runtime answers it
    /// outside the conversation, with no turn of its own and no trace in the agent's context
    /// (Claude Code: `side_question`), a running turn left untouched; an agent not running is
    /// started first. `event_id` is the hub's `side.question`, named by the worker's
    /// `side.answer`; `history` the earlier side questions that got an answer, oldest first.
    /// Answered with `ack`; the answer, or why there is none, comes as `side.answer`.
    #[serde(rename = "session.side_question")]
    SessionSideQuestion {
        session_id: Uuid,
        event_id: Uuid,
        question: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        history: Vec<SideExchange>,
    },
    /// What subagent `task_id` of the session has done, read from its transcript on demand
    /// (since SPEC 0.181): answered with `result` [`SubagentHistoryResult`].
    #[serde(rename = "session.subagent_history")]
    SessionSubagentHistory(SubagentHistory),
    /// Send the input `event_id`, which the worker holds and the agent has not taken, into the
    /// running turn at once (since SPEC 0.219; Claude Code: `priority: "now"`, which moves the
    /// running call to the background): answered with `result` [`InputNowResult`], or `error`
    /// [`error_code::NOT_NOW`].
    #[serde(rename = "session.input_now")]
    SessionInputNow(InputRef),
    /// Take the input `event_id` back before the agent takes it (since SPEC 0.219): answered
    /// with `result` [`InputWithdrawnResult`]; one withdrawn is never acked and never failed.
    #[serde(rename = "session.withdraw")]
    SessionWithdraw(InputRef),
    /// The owner pressed button `id` of the live card `card_id` (since SPEC 0.313): the worker
    /// writes `id` and a newline to the card's script on its file descriptor 4. Answered with
    /// `ack`, which does not wait for the script to read it.
    #[serde(rename = "card.press")]
    CardPress { card_id: Uuid, id: String },
    /// Stop the live card `card_id` (since SPEC 0.313): the worker ends its script and the card
    /// as `stopped`. Answered with `ack`, also for a card the worker does not run.
    #[serde(rename = "card.stop")]
    CardStop { card_id: Uuid },
    /// Terminate the agent process.
    #[serde(rename = "session.kill")]
    SessionKill {
        session_id: Uuid,
        /// The hub deleted the session: the worker keeps nothing of it (since SPEC 0.417).
        /// Absent when false.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        forget: bool,
    },
    /// The user switched the session's permission mode (T38): a running agent switches
    /// at once, a stopped one starts in it next time. Answered with `ack`; the mode the
    /// agent runs comes back in `session.state`.
    #[serde(rename = "session.permission_mode")]
    SessionPermissionMode {
        session_id: Uuid,
        permission_mode: PermissionMode,
        /// Since SPEC 0.300: the session's permission requests are given to another session
        /// (the approver); only `true` is sent. Claude Code still runs in `permission_mode`
        /// (`ask`); the flag makes the worker mark its requests `approver_mode`.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        approver: bool,
        /// Since SPEC 0.336: the session is another session's approver, so its agent runs with
        /// the decider's tools alone ([`crate::mcp::DECIDER_TOOLS`], none of the runtime's
        /// own); a change restarts a running agent once it is idle. Only `true` is sent.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        decider: bool,
        /// Since SPEC 0.363: the switch came during a turn of an ACP agent or Codex, whose
        /// mode applies from its next turn: the worker stops the turn when the runtime keeps
        /// its mode and acks `turn_cut`; the hub's `session.input` note follows only after that
        /// ack. Only `true` is sent.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        restart_turn: bool,
    },
    /// The user changed the session's model: a running agent switches at once, mid-turn too
    /// (Claude Code: from its next model call); `null` is the runtime's default, which a
    /// running agent takes at its next start. A stopped agent starts with it. Answered with
    /// `ack`.
    #[serde(rename = "session.model")]
    SessionModel {
        session_id: Uuid,
        model: Option<String>,
    },
    /// The user changed a setting of the session's agent other than its model (since SPEC
    /// 0.281; ACP: its thinking level): `agent_config` is the whole map, category -> value; a
    /// running agent takes a changed value at once, a category dropped from the map at its
    /// next start (its own default). A stopped agent starts with it. Answered with `ack`.
    #[serde(rename = "session.agent_config")]
    SessionAgentConfig {
        session_id: Uuid,
        #[serde(default)]
        agent_config: BTreeMap<String, String>,
    },
    #[serde(rename = "approval.response")]
    ApprovalResponse {
        session_id: Uuid,
        request_id: String,
        option_id: String,
        /// The user's text with a deny option (T26): the adapter gives it to the runtime as
        /// the reason of the denial.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<String>,
        /// Since SPEC 0.300: the address of the approver session that answered the request (the
        /// `approval.response` event has `by: "approver"`); with a deny `message` the adapter
        /// puts `[approver session <address>] ` before the text. Absent: the owner (or the
        /// hub's `auto`) answered.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        approver: Option<String>,
    },
    /// Empty `answers` without `action` means the hub cancelled the request; the adapter
    /// answers the runtime with `deny` and the turn goes on without answers.
    #[serde(rename = "clarify.response")]
    ClarifyResponse {
        session_id: Uuid,
        request_id: String,
        answers: BTreeMap<String, ClarifyAnswer>,
        /// The person's choice on an MCP server's request (since SPEC 0.180), or `decline` on the
        /// agent's own question (since SPEC 0.382).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        action: Option<ClarifyAction>,
    },
    /// Check a folder before it becomes a workspace (SPEC §5.3, §13.1).
    #[serde(rename = "fs.stat")]
    FsStat(FsStat),
    /// Subfolders for the folder picker (SPEC §5.3).
    #[serde(rename = "fs.list_dirs")]
    FsListDirs(FsListDirs),
    /// The owner's answer to `worker.approval.request`, or `deny` when the hub cancelled it
    /// (timeout). The worker acks it, also when nothing waits for it any more.
    #[serde(rename = "worker.approval.response")]
    WorkerApprovalResponse {
        request_id: String,
        option_id: String,
    },
    /// Folders with Claude Code sessions, for the import (SPEC §5.3, §9.1).
    #[serde(rename = "workspace.list_candidates")]
    WorkspaceListCandidates(ListCandidates),
    /// Mirror the transcripts of a workspace, or stop (SPEC §5.3, §9.2).
    #[serde(rename = "mirror.set")]
    MirrorSet(MirrorSet),
    /// Remove the session's inbox folders (T21, SPEC §5.3, §17.4).
    #[serde(rename = "session.cleanup")]
    SessionCleanup(SessionCleanup),
    /// Title a session on the worker's Claude Code subscription (T24, SPEC §3 Session, §5.3).
    #[serde(rename = "title.request")]
    TitleRequest(TitleRequest),
    /// hqc's allow rules of a workspace (T48, SPEC §5.3).
    #[serde(rename = "workspace.rules")]
    WorkspaceRules(WorkspaceRules),
    /// The rules of a workspace and a check, for the rules screen (T48, SPEC §5.3).
    #[serde(rename = "permissions.inspect")]
    PermissionsInspect(PermissionsInspect),
    /// The answer to `mcp.call` (SPEC §5.2): under the call's frame `id` for a tool answered
    /// at once; a deferred one (`hqc_ask`) comes as a frame of its own, which the worker acks.
    #[serde(rename = "mcp.result")]
    McpResult(McpResult),
    /// Make a new folder for a workspace (T45, SPEC §5.3, §13.1): acked at once, the outcome
    /// comes later as `workspace.created`.
    #[serde(rename = "workspace.create")]
    WorkspaceCreate(WorkspaceCreate),
    /// Uncommitted changes and unpushed commits of a folder, before it is deleted (T45).
    #[serde(rename = "workspace.inspect")]
    WorkspaceInspect(WorkspacePath),
    /// Delete a folder the worker created (T45, SPEC §13.2); a worktree with `git worktree
    /// remove` (T46).
    #[serde(rename = "workspace.delete")]
    WorkspaceDelete(WorkspaceDelete),
    /// A secret or an ssh key for a session's running agent (since SPEC 0.147, §5.3).
    #[serde(rename = "secret.put")]
    SecretPut(SecretPut),
    /// The ssh keys remembered for a workspace (since SPEC 0.147).
    #[serde(rename = "workspace.keys")]
    WorkspaceKeys(WorkspaceKeysRequest),
    /// Forget one of them (since SPEC 0.147).
    #[serde(rename = "workspace.key_delete")]
    WorkspaceKeyDelete(WorkspaceKeyDelete),
    /// The entries of the worker's Vaultwarden, by name only, for the owner to pick one for
    /// `secret.put` with `vault`: answered with `result` [`VaultListResult`].
    #[serde(rename = "vault.list")]
    VaultList(VaultListRequest),
    /// The sign-in of the worker's own Claude Code (since SPEC 0.185, §5.3).
    #[serde(rename = "claude.auth")]
    ClaudeAuth(ClaudeAuthRequest),
    /// Start a sign-in of the worker's Claude Code: the answer is the page to sign in on.
    #[serde(rename = "claude.login")]
    ClaudeLogin(ClaudeAuthRequest),
    /// The code that page gave, for the sign-in `login_id`.
    #[serde(rename = "claude.login_code")]
    ClaudeLoginCode(ClaudeLoginCode),
    /// Give up the sign-in `login_id`.
    #[serde(rename = "claude.login_cancel")]
    ClaudeLoginCancel(ClaudeLoginCancel),
    /// The models an Anthropic- or OpenAI-compatible endpoint lists, read by the worker, which
    /// reaches the owner's network (since SPEC 0.236): Settings fills a provider from its URL.
    #[serde(rename = "provider.probe")]
    ProviderProbe(ProviderProbeRequest),
    /// Where a session's conversation file lies on this worker and how much it weighs, before
    /// a move to another worker: answered with `result` [`TranscriptSizeResult`].
    #[serde(rename = "session.transcript_size")]
    SessionTranscriptSize(TranscriptSizeRequest),
    /// Hand the session's conversation file to the hub, part by part, for a move to another
    /// worker: answered with `result` [`ExportedResult`] once every part is up.
    #[serde(rename = "session.export")]
    SessionExport(TranscriptExport),
    /// Fetch the conversation file from the hub and put it where Claude Code looks for the
    /// session in the new folder: answered with `result` [`ImportedResult`].
    #[serde(rename = "session.import")]
    SessionImport(TranscriptImport),
    /// Delete what this worker handed out or put down for transfer `transfer_id`: answered
    /// with `result` [`DroppedResult`].
    #[serde(rename = "session.drop_transcript")]
    SessionDropTranscript(TranscriptDrop),
    #[serde(rename = "ack")]
    Ack(Ack),
    #[serde(rename = "error")]
    Error(WireError),
}

/// `workspace.create {request_id, kind, path, ...}` -> `ack`, then `workspace.created` (T45,
/// SPEC §5.3). `request_id` is the workspace's id, not the frame's: the hub repeats the frame
/// after every `hello` while the workspace is `creating`, and the worker answers a request it
/// knows with its outcome instead of starting it again. `path` is the new folder: the worker
/// checks it itself (inside `allowed_roots` after resolving its parent, not existing, not
/// overlapping a workspace it knows) and creates it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct WorkspaceCreate {
    pub request_id: String,
    pub path: String,
    #[serde(flatten)]
    pub source: WorkspaceSource,
}

/// What a new workspace is made from (`kind`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WorkspaceSource {
    /// `git clone [--branch <branch>] -- <url> <path>` in the environment of `path`; `url` as
    /// [`check_clone_url`] allows it.
    Clone {
        url: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        branch: Option<String>,
    },
    /// `git worktree add` in `origin`, a git workspace the worker knows (T46): `branch` checked
    /// out at `path`, or with `new_branch` created there from the origin's `HEAD`, or from
    /// `base` (since SPEC 0.265). Runs in the environment of `path`.
    Worktree {
        /// The origin workspace's canonical path.
        origin: String,
        branch: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        new_branch: bool,
        /// Only with `new_branch`: what the new branch starts from instead of the origin's
        /// `HEAD`, a branch, a remote branch (`origin/main`), a tag or a commit, as
        /// [`check_base`] allows it; the worker resolves it to a commit in the origin, so the
        /// new branch tracks nothing. Sent only to a worker whose `hello` has `worktree_base`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        base: Option<String>,
    },
}

/// `workspace.created {request_id, canonical | error}` (T45, SPEC §5.4): the folder is ready at
/// `canonical`, or it was not made (`error`, a message for the user; the worker removed what it
/// had created).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct WorkspaceCreated {
    pub request_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canonical: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// `workspace.inspect {request_id, path}` -> `result` [`WorkspaceInspectResult`] (T45, SPEC
/// §5.3). `request_id` equals the frame `id`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct WorkspacePath {
    pub request_id: String,
    pub path: String,
}

/// `workspace.delete {request_id, path, force?}` -> `result` [`WorkspaceDeleteResult`] (T45,
/// SPEC §5.3). `request_id` equals the frame `id`. `force` (T46): the user confirmed the
/// uncommitted files, so a worktree is removed with `git worktree remove --force`; a clone's
/// folder is deleted either way.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct WorkspaceDelete {
    pub request_id: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub force: bool,
}

/// Result of `workspace.inspect`: what deleting the folder would lose.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct WorkspaceInspectResult {
    /// The folder is a git work tree (it has a `.git`); otherwise the lists are empty.
    pub git: bool,
    /// Paths with uncommitted changes, untracked ones included (`git status --porcelain`), at
    /// most [`MAX_DIRTY`].
    pub dirty: Vec<String>,
    /// All of them, also those beyond [`MAX_DIRTY`].
    pub dirty_count: u32,
    /// Local branches with commits that are on no remote branch, at most [`MAX_UNPUSHED`]; in
    /// a linked worktree (T46) only the branch it has checked out: the others are not its own.
    pub unpushed: Vec<Unpushed>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Unpushed {
    pub branch: String,
    pub commits: u32,
}

/// Most dirty paths one `workspace.inspect` lists.
pub const MAX_DIRTY: usize = 200;
/// Most branches one `workspace.inspect` lists.
pub const MAX_UNPUSHED: usize = 100;

/// Result of `workspace.delete`: `removed: false` when the folder was gone already.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct WorkspaceDeleteResult {
    pub removed: bool,
}

/// Longest clone URL.
pub const MAX_CLONE_URL: usize = 2048;

/// Where [`check_clone_url`] says a clone comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CloneFrom {
    /// `https://`, `ssh://` or scp-like `[user@]host:path`.
    Remote,
    /// `file:///<path>`: the worker clones it only from inside its `allowed_roots`.
    File(String),
}

/// A clone URL hqc passes to `git clone` (T45, SPEC §5.3): `https://`, `ssh://`, scp-like
/// `[user@]host:path` and `file:///<absolute path>`. Refused: other schemes (`http`, `git`,
/// `ext::` and every `<transport>::` remote helper, which can run commands), plain local
/// paths, a leading `-`, a host starting with `-`, whitespace and control characters.
pub fn check_clone_url(url: &str) -> Result<CloneFrom, String> {
    if url.is_empty() || url.len() > MAX_CLONE_URL {
        return Err(format!("the URL must be 1..{MAX_CLONE_URL} bytes"));
    }
    if url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("the URL contains whitespace or control characters".into());
    }
    if url.starts_with('-') {
        return Err("the URL starts with -".into());
    }
    let host_ok = |authority: &str| {
        let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
        !host.is_empty() && !host.starts_with('-')
    };
    if let Some((scheme, rest)) = url.split_once("://") {
        return match scheme.to_ascii_lowercase().as_str() {
            "https" | "ssh" => {
                let authority = rest.split('/').next().unwrap_or("");
                if host_ok(authority) {
                    Ok(CloneFrom::Remote)
                } else {
                    Err("the URL has no host, or one starting with -".into())
                }
            }
            "file" if rest.starts_with('/') && !rest.contains('%') => {
                Ok(CloneFrom::File(rest.to_string()))
            }
            "file" => Err("a file URL is file:///<absolute path>, without %".into()),
            s => Err(format!(
                "{s}:// is not allowed: use https://, ssh:// or user@host:path"
            )),
        };
    }
    if url.contains("::") {
        return Err("<transport>::<address> URLs are not allowed".into());
    }
    // scp-like: a `:` before any `/`, as git reads it.
    match url.split_once(':') {
        Some((authority, path))
            if !authority.contains('/') && !path.is_empty() && host_ok(authority) =>
        {
            Ok(CloneFrom::Remote)
        }
        _ => Err("not a clone URL: use https://, ssh:// or user@host:path".into()),
    }
}

/// A branch name for `git clone --branch` (T45) and `git worktree add` (T46): letters, digits and `._/-`, not starting
/// with `-` or `/`, without `..` or `//`, not ending with `/` or `.lock`, at most 255 bytes.
pub fn check_branch(b: &str) -> Result<(), String> {
    let ok = (1..=255).contains(&b.len())
        && b.bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'/' | b'-'))
        && !b.starts_with(['-', '/'])
        && !b.ends_with('/')
        && !b.ends_with(".lock")
        && !b.contains("..")
        && !b.contains("//");
    if ok {
        Ok(())
    } else {
        Err(format!("{b:?} is not a branch name"))
    }
}

/// What a new worktree's branch starts from (SPEC 0.265): a branch, a remote branch, a tag or a
/// commit, `~`/`^` suffixes included: letters, digits and `._/-~^`, not starting with `-` or `/`,
/// without `..`, at most 255 bytes. The worker resolves it with git in the origin.
pub fn check_base(b: &str) -> Result<(), String> {
    let ok = (1..=255).contains(&b.len())
        && b.bytes().all(|c| {
            c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'/' | b'-' | b'~' | b'^')
        })
        && !b.starts_with(['-', '/'])
        && !b.contains("..");
    if ok {
        Ok(())
    } else {
        Err(format!("{b:?} is not a branch, tag or commit"))
    }
}

/// The worker's reason for a new worktree branch that exists already (T46); the hub tells it
/// from other failures by [`is_branch_exists`] and offers the existing branch (SPEC 0.265).
pub fn branch_exists(branch: &str) -> String {
    format!("the branch {branch} exists already: pick it as an existing branch")
}

/// The reason is [`branch_exists`]'s.
pub fn is_branch_exists(error: &str) -> bool {
    error.starts_with("the branch ")
        && error.ends_with(" exists already: pick it as an existing branch")
}

/// `title.request {request_id, session_id, user_text, agent_text}` -> `result {request_id,
/// title}` [`TitleResult`] or `error` (T24, SPEC §3 Session, §5.3): the first prompt and the
/// first final answer of the session, each cut by the hub to [`MAX_TITLE_INPUT`] characters.
/// `request_id` equals the frame `id`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct TitleRequest {
    pub request_id: String,
    pub session_id: Uuid,
    pub user_text: String,
    pub agent_text: String,
}

/// Result of `title.request`: one line of at most [`MAX_TITLE`] characters.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct TitleResult {
    pub title: String,
}

/// Longest `title.request.user_text` / `agent_text`, in characters.
pub const MAX_TITLE_INPUT: usize = 2000;
/// Longest title the hub derives or the worker returns, in characters.
pub const MAX_TITLE: usize = 60;

/// `fs.stat {request_id, path}` -> `result` [`FsStatResult`]. `request_id` equals the frame
/// `id`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct FsStat {
    pub request_id: String,
    /// Absolute path on the worker.
    pub path: String,
    /// Make the folder, with its missing parents, when it is missing and would be inside
    /// `allowed_roots` (since SPEC 0.64: the user asked for it); the result is then the made
    /// folder's.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub create: bool,
}

/// `fs.list_dirs {request_id, path | null}` -> `result` [`FsListDirsResult`]: `null` lists
/// `allowed_roots`, a path its subfolders. A path outside `allowed_roots` is answered with
/// `error {invalid_frame}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct FsListDirs {
    pub request_id: String,
    pub path: Option<String>,
}

/// `result {request_id, ...}`: the body depends on the request it answers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct RequestResult {
    pub request_id: String,
    #[serde(flatten)]
    pub body: ResultBody,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(untagged)]
pub enum ResultBody {
    FsStat(FsStatResult),
    FsListDirs(FsListDirsResult),
    Candidates(CandidatesResult),
    Title(TitleResult),
    Inspect(InspectResult),
    WorkspaceInspect(WorkspaceInspectResult),
    WorkspaceDelete(WorkspaceDeleteResult),
    Secret(SecretPutResult),
    WorkspaceKeys(WorkspaceKeysResult),
    WorkspaceKeyDeleted(WorkspaceKeyDeleteResult),
    VaultEntries(VaultListResult),
    SubagentHistory(SubagentHistoryResult),
    InputNow(InputNowResult),
    InputWithdrawn(InputWithdrawnResult),
    ClaudeAuth(ClaudeAuthResult),
    ClaudeLogin(ClaudeLoginResult),
    ClaudeLoginDone(ClaudeLoginDoneResult),
    ProviderProbe(ProviderProbeResult),
    TranscriptSize(TranscriptSizeResult),
    Exported(ExportedResult),
    Imported(ImportedResult),
    Dropped(DroppedResult),
    McpReconnect(McpReconnectResult),
}

/// `provider.probe {request_id, base_url}` -> `result {provider_probe}` (since SPEC 0.236).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct ProviderProbeRequest {
    pub request_id: String,
    pub base_url: String,
}

/// What the endpoint said of itself; `error` when it could not be read.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct ProviderProbe {
    pub models: Vec<ProbedModel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// A model the endpoint lists, with its context window when the endpoint gives one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct ProbedModel {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_tokens: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct ProviderProbeResult {
    pub provider_probe: ProviderProbe,
}

/// Most bytes of a conversation file that moves to another worker.
pub const MAX_TRANSFER_BYTES: u64 = 10_000_000_000;

/// Bytes of one part of a conversation file on its way through the hub; parts are numbered from
/// 0, every one is this long but the last, which holds what is left (never empty, see
/// [`transfer_parts`]).
pub const TRANSFER_PART_BYTES: u64 = 16 * 1024 * 1024;

/// Header of `PUT /worker/transfers/{transfer_id}/parts/{n}` that tells the size of the whole
/// file, so that the hub knows the total from the first part.
pub const TRANSFER_BYTES_HEADER: &str = "x-hqc-bytes";

/// How many parts a file of `bytes` is cut into by parts of `part_bytes`; an empty file is one
/// empty part.
pub fn transfer_parts(bytes: u64, part_bytes: u64) -> u64 {
    bytes.div_ceil(part_bytes.max(1)).max(1)
}

/// `session.transcript_size {request_id, runtime_session_id}` -> `result` [`TranscriptSizeResult`].
/// `runtime_session_id` is the session's conversation id; the worker reads it as a UUID, since
/// a path is made of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct TranscriptSizeRequest {
    pub request_id: String,
    pub runtime_session_id: String,
}

/// What a worker knows of a conversation file: [`TranscriptSizeResult::transcript_size`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct TranscriptSize {
    /// Where the conversation file lies, in whichever project folder of Claude Code; absent when
    /// the worker has no copy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Bytes of the conversation file: what a move carries. 0 without a copy.
    pub transcript_bytes: u64,
    /// Bytes of the files in the `<uuid>/` folder next to it (subagents, saved tool outputs):
    /// they do not move, and the old machine deletes them.
    pub folder_bytes: u64,
    /// A live process outside the worker has the conversation file open.
    pub held: bool,
    /// Free bytes on the disk of Claude Code's folder.
    pub free_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct TranscriptSizeResult {
    pub transcript_size: TranscriptSize,
}

/// `session.export {session_id, request_id, transfer_id, runtime_session_id, part_bytes}` ->
/// `result` [`ExportedResult`]. Errors: `still_running`, `outbox_busy`, `not_found`,
/// `outside_roots`, `held`, `too_large`, `transfer_mismatch`, `invalid_frame` for a
/// `runtime_session_id` that is no UUID or a `part_bytes` that is 0 or over
/// [`TRANSFER_PART_BYTES`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct TranscriptExport {
    pub session_id: Uuid,
    pub request_id: String,
    /// Names the transfer in the hub's route of the parts and in both workers' records.
    pub transfer_id: Uuid,
    pub runtime_session_id: String,
    pub part_bytes: u64,
}

/// The file `session.export` put up, and what the worker knows of its conversation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Exported {
    pub bytes: u64,
    /// Lowercase hex sha256 of the whole file.
    pub sha256: String,
    /// The mirror's record of the conversation (as `FileRow` keeps it), for the new worker to
    /// start with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_prompt: Option<Uuid>,
    /// The agent's task list is kept in files that stay on this worker (`<config>/tasks/<uuid>/`
    /// holds a file).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub task_list: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct ExportedResult {
    pub exported: Exported,
}

/// `session.import {session_id, request_id, transfer_id, runtime_session_id, workspace_path,
/// bytes, sha256, part_bytes, title?, custom_title?, last_prompt?}` -> `result`
/// [`ImportedResult`]; `workspace_path` is the folder of the session on this worker, which must
/// exist inside `allowed_roots`, the rest comes from [`Exported`]. Errors: `outside_roots`,
/// `not_found` for a folder that is not there, `too_large`, `no_space`, `copy_exists` (with
/// `details.path`), `transfer_mismatch`, `invalid_frame`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct TranscriptImport {
    pub session_id: Uuid,
    pub request_id: String,
    pub transfer_id: Uuid,
    pub runtime_session_id: String,
    pub workspace_path: String,
    pub bytes: u64,
    pub sha256: String,
    pub part_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_prompt: Option<Uuid>,
}

/// Where `session.import` put the conversation file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Imported {
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct ImportedResult {
    pub imported: Imported,
}

/// `session.drop_transcript {request_id, transfer_id, runtime_session_id}` -> `result`
/// [`DroppedResult`]: the worker that handed the file out deletes it with its `<uuid>/` folder
/// and mirror row, only if it is still the file it handed out; the worker that took it in
/// deletes what it put down (a part still coming down is stopped). Errors: `not_found` without
/// a record of the transfer, `held`, `transfer_mismatch` for a file that changed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct TranscriptDrop {
    pub request_id: String,
    pub transfer_id: Uuid,
    pub runtime_session_id: String,
}

/// Nothing to tell: the answer is that it was done.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Dropped {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct DroppedResult {
    pub dropped: Dropped,
}

/// `session.mcp_reconnect {request_id, session_id, server}` (since SPEC 0.416): `request_id`
/// equals the frame `id`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct McpReconnect {
    pub request_id: String,
    pub session_id: Uuid,
    pub server: String,
}

/// Result of `session.mcp_reconnect`: the status the server has now, `connected`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct McpReconnectResult {
    pub mcp_status: String,
}

/// `session.input_now {request_id, session_id, event_id}` and `session.withdraw {…}` (since SPEC
/// 0.219): `event_id` is the input of an earlier `session.input`; `request_id` equals the frame
/// `id`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct InputRef {
    pub request_id: String,
    pub session_id: Uuid,
    pub event_id: Uuid,
}

/// Result of `session.input_now`: `false` when the agent had taken the input already, so
/// nothing moved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct InputNowResult {
    pub sent_now: bool,
}

/// Result of `session.withdraw`: `true` when the input is gone from the worker and the agent
/// will never see it, `false` when the agent had taken it already.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct InputWithdrawnResult {
    pub withdrawn: bool,
}

/// `claude.auth {request_id}` -> `result {claude_auth}`; `claude.login {request_id}` ->
/// `result {login}` (since SPEC 0.185). `request_id` equals the frame `id`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct ClaudeAuthRequest {
    pub request_id: String,
}

/// How the worker's own Claude Code is signed in, as `claude auth status` reports it in the
/// worker's environment (since SPEC 0.185). Nothing secret: no token.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct ClaudeAuthStatus {
    pub logged_in: bool,
    /// `claude.ai` (a subscription), `console` (API billing), …; absent when signed out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_method: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org_name: Option<String>,
    /// `pro`, `max`, `team`, …
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription_type: Option<String>,
    /// When the sign-in ends, as the CLI gives it (RFC 3339).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    /// Why the status could not be read (the CLI missing, a timeout); absent when it was.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct ClaudeAuthResult {
    pub claude_auth: ClaudeAuthStatus,
}

/// A sign-in under way: the page the owner signs in on, which gives the code to send back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct ClaudeLogin {
    pub login_id: String,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct ClaudeLoginResult {
    pub login: ClaudeLogin,
}

/// `claude.login_code {request_id, login_id, code}` -> `result {login_done}` (since SPEC
/// 0.185). The code is used once and never logged.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct ClaudeLoginCode {
    pub request_id: String,
    pub login_id: String,
    pub code: SecretValue,
}

/// `claude.login_cancel {request_id, login_id}` -> `ack`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct ClaudeLoginCancel {
    pub request_id: String,
    pub login_id: String,
}

/// How a sign-in ended: `ok`, the CLI's words when it did not, and the status after it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct ClaudeLoginDone {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    pub status: ClaudeAuthStatus,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct ClaudeLoginDoneResult {
    pub login_done: ClaudeLoginDone,
}

/// A value that is never printed: `Debug` shows its length only, so a frame that is logged
/// with `{:?}` does not carry it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(transparent)]
pub struct SecretValue(pub String);

impl std::fmt::Debug for SecretValue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SecretValue(<{} bytes>)", self.0.len())
    }
}

/// What `secret.put` gives (SPEC §5.3, since 0.147).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum SecretKind {
    /// A file `$HQC_SECRETS/<name>` of the agent's process.
    Secret,
    /// A private key (OpenSSH format), loaded into the process's ssh-agent.
    SshKey,
    /// A new ed25519 key the worker makes, remembered for the workspace and loaded.
    SshKeygen,
    /// A secret the agent made: the worker reads `$HQC_SECRETS/<name>` of the running process
    /// and gives it back in [`SecretOutcome::value`], for the owner and not for the agent.
    Share,
}

/// Longest secret value or private key `secret.put` takes, in bytes.
pub const MAX_SECRET: usize = 64 * 1024;

/// A line a person is shown: no control character, no line separator, no bidirectional
/// control that reorders what is shown.
pub fn shown_line(s: &str) -> bool {
    !s.chars().any(|c| {
        c.is_control()
            || matches!(
                c,
                '\u{2028}' | '\u{2029}' | '\u{061C}' | '\u{200E}' | '\u{200F}'
            )
            || ('\u{202A}'..='\u{202E}').contains(&c)
            || ('\u{2066}'..='\u{2069}').contains(&c)
    })
}

/// Longest Vaultwarden entry name or id `secret.put` takes, in characters.
pub const MAX_VAULT_ENTRY: usize = 200;

/// Check the `vault` of `secret.put`: one shown line of 1 to [`MAX_VAULT_ENTRY`] characters.
pub fn check_vault_entry(entry: &str) -> Result<(), String> {
    check_vault_line("vault", entry)
}

/// Check the `vault_field` of `secret.put`: the same shape as the entry's name, so a field of a
/// custom name is as long as an entry's.
pub fn check_vault_field(field: &str) -> Result<(), String> {
    check_vault_line("vault_field", field)
}

fn check_vault_line(what: &str, s: &str) -> Result<(), String> {
    if (1..=MAX_VAULT_ENTRY).contains(&s.chars().count()) && shown_line(s) {
        Ok(())
    } else {
        Err(format!(
            "{what} is one line of 1 to {MAX_VAULT_ENTRY} characters, without control characters"
        ))
    }
}

/// `secret.put {request_id, session_id, kind, name, value?, vault?, vault_field?, passphrase?,
/// remember?, comment?}` -> `result` [`SecretPutResult`] or `error` (since SPEC 0.147, §5.3). `request_id` equals the
/// frame `id`. The worker takes it only with `session_secrets`, for a session whose agent runs
/// now; `value` is the secret (`secret`) or the
/// private key (`ssh_key`), absent for `ssh_keygen` and `share`; instead of `value`, `vault` names the
/// Vaultwarden (Bitwarden) entry that holds it, which the worker reads itself with `rbw` (only
/// with `vault` on in its `worker.toml`): exactly one of the two for `secret` and `ssh_key`;
/// `vault_field`, only with `vault`, names the field of that entry to give instead of its
/// password (`username`, `notes`, `totp`, a card's or an identity's field, an ssh key's
/// `public_key`, or a custom field's exact name);
/// `passphrase` decrypts a key and is not kept; `remember` keeps an `ssh_key` for the session's
/// workspace (`ssh_keygen` always does); `comment` is the comment of a made key. Never logged, never in the outbox.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct SecretPut {
    pub request_id: String,
    pub session_id: Uuid,
    pub kind: SecretKind,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<SecretValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vault: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vault_field: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub passphrase: Option<SecretValue>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub remember: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
}

/// Result of `secret.put`: `{secret: {...}}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct SecretPutResult {
    pub secret: SecretOutcome,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct SecretOutcome {
    /// What the agent is told: where the secret is, or that the key is loaded. Never the value.
    pub note: String,
    /// `secret`: the file, as the agent writes it (`$HQC_SECRETS/<name>`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// A key's `SHA256:` fingerprint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<String>,
    /// `ssh_keygen`: the public key, one OpenSSH line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub public_key: Option<String>,
    /// The key is kept for the workspace.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub remembered: bool,
    /// `share`: the secret the agent wrote, for the owner's Copy; the hub keeps it in memory
    /// only and never tells the agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<SecretValue>,
}

/// `workspace.keys {request_id, path}` -> `result` [`WorkspaceKeysResult`] (since SPEC 0.147).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct WorkspaceKeysRequest {
    pub request_id: String,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct WorkspaceKeysResult {
    pub keys: Vec<WorkspaceKey>,
}

/// A key remembered for a workspace: its name and fingerprint, never the key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct WorkspaceKey {
    pub name: String,
    pub fingerprint: String,
}

/// `workspace.key_delete {request_id, path, name}` -> `result` [`WorkspaceKeyDeleteResult`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct WorkspaceKeyDelete {
    pub request_id: String,
    pub path: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct WorkspaceKeyDeleteResult {
    pub key_deleted: bool,
}

/// `vault.list {request_id}` -> `result` [`VaultListResult`]: the worker reads its own `rbw`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct VaultListRequest {
    pub request_id: String,
}

/// The entries of the worker's Vaultwarden: names and ids, never a value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct VaultListResult {
    pub vault_entries: Vec<VaultEntry>,
}

/// One entry of the worker's Vaultwarden. `id` is what `secret.put`'s `vault` takes when
/// two entries share a name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct VaultEntry {
    pub id: String,
    pub name: String,
    /// The entry's user name, when it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    /// The folder the entry lies in, when it lies in one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    pub kind: VaultEntryKind,
}

/// What the entry is given as: an entry of type SSH Key goes in as an ssh key only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum VaultEntryKind {
    Secret,
    SshKey,
}

/// Result of `fs.stat`. `canonical` is the path with symlinks resolved, present when it
/// exists; the hub stores it as the workspace path. Outside `allowed_roots` the worker does
/// not tell whether the path exists: `{exists: false, is_dir: false,
/// inside_allowed_roots: false}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct FsStatResult {
    pub exists: bool,
    pub is_dir: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canonical: Option<String>,
    pub inside_allowed_roots: bool,
    /// Since SPEC 0.76, inside `allowed_roots` only: the environment a session in the folder
    /// runs in (SPEC §14), by the worker's bindings as they resolve now; for a missing folder,
    /// that of the path it would be made at. Absent from an older worker.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment: Option<String>,
}

/// Result of `fs.list_dirs`: folders only, no hidden ones, sorted by name, at most
/// [`MAX_DIR_ENTRIES`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct FsListDirsResult {
    pub entries: Vec<DirEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct DirEntry {
    pub name: String,
    /// Absolute path, to pass back as `fs.list_dirs.path` or as a workspace path.
    pub path: String,
}

/// Most entries one `fs.list_dirs` returns.
pub const MAX_DIR_ENTRIES: usize = 500;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Hello {
    pub protocol_version: u32,
    /// A fresh uuid per worker process (SPEC §5.4, §17.3). The hub treats only a change of
    /// `boot_id` as a worker restart; the same `boot_id` again is a reconnect.
    pub boot_id: Uuid,
    /// `{claude_code?: {version}, acp_agents: []}`. Workspaces are hub objects (SPEC §3);
    /// the worker only checks them against `allowed_roots`.
    pub capabilities: serde_json::Value,
    /// The environments of `worker.toml` (since SPEC 0.56, T43), without the values of their
    /// `env`; `default` is implied. A display for the hub: the worker resolves a session's
    /// environment itself.
    #[serde(default)]
    pub environments: Vec<EnvironmentInfo>,
    #[serde(default)]
    pub env_bindings: Vec<EnvBinding>,
    #[serde(default)]
    pub allowed_roots: Vec<String>,
    #[serde(default)]
    pub local_models: Vec<serde_json::Value>,
    /// `session_secrets = true` in `worker.toml` (since SPEC 0.147): the worker takes
    /// `secret.put` for its owner's sessions. Absent — false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub session_secrets: bool,
    /// `browser = true` in `worker.toml` (since SPEC 0.148): a session of the worker's owner
    /// may run with the user's Chrome on this machine (`session.start.browser`). Absent — false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub browser: bool,
    /// Fingerprint of the machine (T21, SPEC §5.1): hex sha256 of a stable machine id with
    /// the salt `hqc`; the id itself never leaves the machine. Absent from older workers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine_id: Option<String>,
    /// The worktrees the worker made and still has on record, each with its origin (since
    /// SPEC 0.323, sent with `capabilities.worktree_origins`): the hub shows their environments
    /// as the worker resolves them ([`resolve_environment`]). Absent — none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub worktrees: Vec<WorktreeOrigin>,
    /// `hub_url` of `worker.toml` (since SPEC 0.354): the address of the hub as this worker
    /// reaches it, the start of the hook URL of a trigger of its sessions (SPEC §7
    /// `hqc_trigger`). Absent from older workers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hub_url: Option<String>,
}

/// A worktree the worker made (SPEC §5.4, §14, since 0.323): its canonical path and that of
/// its origin, from the worker's `created_workspaces.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct WorktreeOrigin {
    pub path: String,
    pub origin: String,
}

/// An entry of `hello.worktrees` the hub goes by: both paths absolute (an empty prefix would
/// cover every folder, and a relative origin names none).
pub fn valid_worktree_origin(w: &WorktreeOrigin) -> bool {
    use std::path::{Component, Path};
    let ok = |p: &str| {
        Path::new(p).is_absolute()
            && Path::new(p)
                .components()
                .all(|c| matches!(c, Component::RootDir | Component::Normal(_)))
    };
    ok(&w.path) && ok(&w.origin)
}

/// Worktrees of worktrees followed at most (SPEC §14); a longer chain (or a loop) ends in
/// `default`.
pub const MAX_WORKTREE_DEPTH: usize = 16;

/// The environment of a folder with no binding (SPEC §14).
pub const DEFAULT_ENVIRONMENT: &str = "default";

/// An environment of the worker's `worker.toml` as `hello` reports it (SPEC §5.1, §14): its
/// name, whether local MCP servers are allowed and its permission rules; never its `env`.
/// A plain name (`"default"`, as workers before 0.56 send) reads as an environment without
/// rules.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(from = "EnvironmentWire")]
pub struct EnvironmentInfo {
    pub name: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub allow_local_mcp: bool,
    /// The names of its `[environments.<name>.mcp_servers.*]` (SPEC 0.262, iteration 9): the
    /// MCP servers of the machine its sessions get. Never a command, a URL or a value.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mcp_servers: Vec<String>,
    #[serde(default)]
    pub permissions: EnvPermissions,
}

/// `[environments.<name>.permissions]` (SPEC §14).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct EnvPermissions {
    /// Rules of the worker's `deny` lifted for this environment.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unblock: Vec<String>,
    /// Added to the worker's `allow`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allow: Vec<String>,
    /// Added to the worker's `deny`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deny: Vec<String>,
    /// Deny rules lifted only for the command sent by `ssh` to a host, as written (#162, SPEC
    /// 0.246): `{"pi@bench.local": ["Bash(sudo:*)"]}`.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub remote_unblock: std::collections::BTreeMap<String, Vec<String>>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum EnvironmentWire {
    Name(String),
    Full {
        name: String,
        #[serde(default)]
        allow_local_mcp: bool,
        #[serde(default)]
        mcp_servers: Vec<String>,
        #[serde(default)]
        permissions: EnvPermissions,
    },
}

impl From<EnvironmentWire> for EnvironmentInfo {
    fn from(w: EnvironmentWire) -> Self {
        match w {
            EnvironmentWire::Name(name) => Self {
                name,
                ..Self::default()
            },
            EnvironmentWire::Full {
                name,
                allow_local_mcp,
                mcp_servers,
                permissions,
            } => Self {
                name,
                allow_local_mcp,
                mcp_servers,
                permissions,
            },
        }
    }
}

/// `[[env_bindings]]` (SPEC §14): the folders of an environment. `path` is canonical on the
/// worker when it existed at start.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct EnvBinding {
    pub path: String,
    pub environment: String,
}

/// The environment of a workspace path (SPEC §14): the binding with the longest path that
/// equals or contains it, compared by path components (`/a/b` does not contain `/a/bc`);
/// [`DEFAULT_ENVIRONMENT`] when none does. The worker decides with this for its sessions, the
/// hub only for display.
pub fn environment_for<'a>(bindings: &'a [EnvBinding], path: &str) -> &'a str {
    binding_for(bindings, path).map_or(DEFAULT_ENVIRONMENT, |b| b.environment.as_str())
}

/// The binding [`environment_for`] goes by.
pub fn binding_for<'a>(bindings: &'a [EnvBinding], path: &str) -> Option<&'a EnvBinding> {
    let path = std::path::Path::new(path);
    bindings
        .iter()
        .filter(|b| path.starts_with(&b.path))
        .max_by_key(|b| std::path::Path::new(&b.path).components().count())
}

/// The environment of a worktree's folder `path` whose origin is in `origin_environment` (SPEC
/// §14, since 0.323): a binding that covers the folder and lies at or inside it wins, else the
/// origin's environment, as the worker resolves it. A binding of a folder above the worktree
/// (one beside the origin, or the allowed root) does not take it from its origin.
pub fn worktree_environment<'a>(
    bindings: &'a [EnvBinding],
    path: &str,
    origin_environment: &'a str,
) -> &'a str {
    binding_for(bindings, path)
        .filter(|b| std::path::Path::new(&b.path).starts_with(path))
        .map_or(origin_environment, |b| b.environment.as_str())
}

/// The environment of `path` as a worker that sends `worktrees` resolves it (SPEC §14, since
/// 0.323): a folder of one of its worktrees goes by a binding at or inside that worktree, else
/// as the same folder of its origin, on to the root origin; any other folder by
/// [`environment_for`].
pub fn resolve_environment<'a>(
    bindings: &'a [EnvBinding],
    worktrees: &[WorktreeOrigin],
    path: &str,
) -> &'a str {
    use std::path::{Path, PathBuf};
    let mut at = PathBuf::from(path);
    for _ in 0..=MAX_WORKTREE_DEPTH {
        let b = binding_for(bindings, &at.to_string_lossy());
        let wt = worktrees
            .iter()
            .filter(|w| valid_worktree_origin(w) && at.starts_with(&w.path))
            .max_by_key(|w| Path::new(&w.path).components().count());
        match wt {
            Some(w) if !b.is_some_and(|b| Path::new(&b.path).starts_with(&w.path)) => {
                at = match at.strip_prefix(&w.path) {
                    Ok(rel) if !rel.as_os_str().is_empty() => Path::new(&w.origin).join(rel),
                    _ => PathBuf::from(&w.origin),
                };
            }
            _ => return b.map_or(DEFAULT_ENVIRONMENT, |b| b.environment.as_str()),
        }
    }
    DEFAULT_ENVIRONMENT
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum Runtime {
    ClaudeCode,
    Acp,
    /// OpenAI's Codex through its App Server (SPEC §8.6, since 0.266).
    Codex,
    Bare,
    /// No agent: the worker's service session (SPEC §10.2); never started.
    None,
}

/// A session's permission mode (SPEC §3 Session, §8.1, T38): what the runtime does with a
/// tool call no rule of the worker's `[permissions]` decides. The worker's `deny` stops a
/// call in every mode. Ordered from the lowest: `Ask < Auto < AllowAll`.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum PermissionMode {
    /// Ask the worker owner (`approval.request`).
    #[default]
    Ask,
    /// Claude Code's classifier decides and never asks (`--permission-mode auto`).
    Auto,
    /// Claude Code runs every call without asking and without the classifier
    /// (`--permission-mode bypassPermissions`, since SPEC 0.129); the CLI still applies the
    /// deny and ask rules of its settings.
    AllowAll,
}

impl PermissionMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::Auto => "auto",
            Self::AllowAll => "allow_all",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "ask" => Some(Self::Ask),
            "auto" => Some(Self::Auto),
            "allow_all" => Some(Self::AllowAll),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum ProcessState {
    Stopped,
    Starting,
    Running,
    Stopping,
}

/// Who set the session title (SPEC §3 Session): `default` — the hub at creation
/// ("Session N"), `runtime` — the agent (`session.state.title`), `user` — `title` on
/// creation, `PATCH` or an agent's `hqc_rename`. The hub
/// replaces a `default` or `runtime` title with the runtime's, never a `user` one.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum TitleSource {
    #[default]
    Default,
    Runtime,
    User,
}

impl TitleSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Runtime => "runtime",
            Self::User => "user",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum LockedBy {
    None,
    Hqc,
    Vscode,
}

/// `session.start.mode` (SPEC §5.3): `new` if the hub has never sent `session.start` for the
/// session, else `resume`. The worker calls `start` or `resume` of the adapter accordingly.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum StartMode {
    New,
    Resume,
}

/// `session.start` (SPEC §5.3). Optional fields are omitted when absent;
/// `workspace_path` is explicitly `null` for a session without workspace.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct SessionStart {
    pub session_id: Uuid,
    pub mode: StartMode,
    pub runtime: Runtime,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acp_agent: Option<String>,
    /// Absent: the runtime's default model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Since SPEC 0.281: settings of the agent other than its model the user chose, category ->
    /// value (ACP: `thought_level`, set through the agent's config option of that category).
    /// Absent when empty: the agent's defaults.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub agent_config: BTreeMap<String, String>,
    pub workspace_path: Option<String>,
    pub cwd: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_prompt: Option<String>,
    #[serde(default)]
    pub disallowed_tools: Vec<String>,
    /// Always `false` (since SPEC 0.337, which removed restricted sessions): workers before it
    /// require the field. The worker ignores it.
    #[serde(default, rename = "restricted")]
    pub legacy_restricted: bool,
    pub auto_approve: bool,
    pub session_token: String,
    /// Always `true` (since SPEC 0.337: a hub has one owner, who owns its workers): workers
    /// before it require the field. The worker ignores it.
    #[serde(default, rename = "owner_is_worker_owner")]
    pub legacy_owner_is_worker_owner: bool,
    pub ask_timeout_s: u32,
    /// The mode hqc asks for (T38); absent: the worker's `[permissions] mode`. The worker
    /// may run a lower mode (`ask` for `auto` with `allow_auto = false`, the highest it allows
    /// for `allow_all` without `allow_all = true`) and reports what it runs in
    /// `session.state.permission_mode`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<PermissionMode>,
    /// Since SPEC 0.300: the session's permission requests are given to another session (the
    /// approver); see [`HubFrame::SessionPermissionMode`]. Absent when false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub approver: bool,
    /// Since SPEC 0.336: the session is another session's approver; see
    /// [`HubFrame::SessionPermissionMode`]. Absent when false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub decider: bool,
    /// hqc's allow rules of the session's workspace (since SPEC 0.52, T48), as
    /// [`crate::rules`] writes them; later changes come as `workspace.rules`. Absent when
    /// empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allow_rules: Vec<String>,
    /// Since SPEC 0.80: the session is a fork of another one in the same folder, cut before a
    /// message of the user ([`ForkFrom`]); the worker forks the conversation at the agent's
    /// first start, when the session has no transcript yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fork: Option<ForkFrom>,
    /// Since SPEC 0.100: the session has had a conversation (an `agent.message` in its feed),
    /// so its runtime should have a transcript to resume; the worker says in the feed when it
    /// has none (`system transcript_missing`). Absent when false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub has_history: bool,
    /// Since SPEC 0.144: the session's model provider, as the hub describes it ([`Provider`]).
    /// The worker runs it only if its `worker.toml` allows the name with the same `base_url`;
    /// absent — the runtime's own endpoint, the CLI's environment as it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<Provider>,
    /// Since SPEC 0.148: the owner turned the browser on for this session: Claude Code runs with
    /// `--chrome` and drives the user's Chrome on the worker's machine, if its `worker.toml` has
    /// `browser = true`; else the agent starts without it (`system browser_refused`). Absent —
    /// off: the CLI runs with `--no-chrome`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub browser: bool,
    /// Since SPEC 0.232: nothing waits on the start, the one for a side question or (since SPEC
    /// 0.417) for a prepared session. With no free slot (`max_sessions`) the worker does not put
    /// the session in line for one and says nothing in the feed; a side question that follows is
    /// answered with an error. Absent when false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub no_wait: bool,
    /// Since SPEC 0.235: the names of the remote MCP servers the hub keeps for the session's
    /// project. A worker whose environment has `hub_mcp = true` gives each to the CLI under its
    /// own name, as a stdio relay to the hub (`hqc-worker mcp --upstream <name>`); the address
    /// and the token stay on the hub. Absent when none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mcp_servers: Vec<String>,
    /// Since SPEC 0.245: the skills the hub keeps for the session's project, by name and the
    /// sha256 of their archive. A worker whose environment has `hub_skills = true` fetches each
    /// archive once per hash (`GET /worker/skills/{sha256}`), puts the skills into a plugin
    /// folder of its own and starts the agent with `--plugin-dir`. Absent when none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skills: Vec<crate::skills::SkillRef>,
    /// Since SPEC 0.311: the owner lets agents react (`hqc_react`) with these emoji; later
    /// changes come as `session.agent_reactions`. Absent: the agent gets no `hqc_react`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_reactions: Option<AgentReactions>,
    /// Since SPEC 0.314: the hub has `HQC_AGENT_API=1` and the session may call its REST API
    /// as its owner (not a room's agent): the
    /// hqc MCP server lists `hqc_api`. Absent when false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub agent_api: bool,
    /// Since SPEC 0.354: the session is armed by a trigger (SPEC §16): the hqc MCP server lists
    /// `hqc_trigger_memory`. The hub stops a process started with the other value once it is
    /// quiet, so that the next start carries the current one. Absent when false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub trigger: bool,
    /// Since SPEC 0.329: the owner gives Claude Code agents the task tools (`users.task_tools`):
    /// the adapter sets `CLAUDE_CODE_ENABLE_TODO_TOOLS=1` for the agent it starts, as the worker's
    /// `task_tools` does. Codex and ACP ignore it. Absent when false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub task_tools: bool,
    /// Since SPEC 0.315: the agents the hub keeps for the session's project, on the same terms
    /// as `skills` (the same `hub_skills` flag, the same plugin folder, `agents/<name>.md`).
    /// Absent when none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agents: Vec<crate::skills::SkillRef>,
    /// The hub's largest artifact, in bytes: the worker refuses a larger file before it uploads
    /// or downloads it. Absent (an older hub): [`DEFAULT_ARTIFACT_BYTES`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_artifact_bytes: Option<u64>,
    /// The most bytes of the artifacts of one input the worker downloads (the files of its
    /// buffered messages included). Absent: [`DEFAULT_INPUT_BYTES`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_input_bytes: Option<u64>,
    /// The most files `hqc_publish` packs into one archive. Absent:
    /// [`crate::mcp::DEFAULT_SITE_FILES`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub publish_max_files: Option<u64>,
    /// The most bytes `hqc_publish` packs, unpacked together. Absent:
    /// [`crate::mcp::DEFAULT_SITE_UNPACKED`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub publish_max_unpacked_bytes: Option<u64>,
}

/// The hub's default for [`SessionStart::max_artifact_bytes`] (SPEC §12, §20).
pub const DEFAULT_ARTIFACT_BYTES: u64 = 100 * 1000 * 1000;
/// The hub's default for [`SessionStart::max_input_bytes`] (SPEC §20).
pub const DEFAULT_INPUT_BYTES: u64 = 500 * 1000 * 1000;

/// The size limits of the files a session moves, as `session.start` gives them; a hub older
/// than these fields gets the defaults. A limit that is off is the type's largest value; the
/// files of a published archive stop at the zip ceiling, [`crate::mcp::ZIP_MAX_ENTRIES`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileLimits {
    /// The largest artifact uploaded or downloaded, and the largest archive `hqc_publish` packs.
    pub max_artifact_bytes: u64,
    /// The most bytes downloaded for one input.
    pub max_input_bytes: u64,
    /// The most files in a published archive.
    pub publish_max_files: usize,
    /// The most bytes in a published archive, unpacked.
    pub publish_max_unpacked_bytes: u64,
}

impl Default for FileLimits {
    fn default() -> Self {
        Self {
            max_artifact_bytes: DEFAULT_ARTIFACT_BYTES,
            max_input_bytes: DEFAULT_INPUT_BYTES,
            publish_max_files: crate::mcp::DEFAULT_SITE_FILES,
            publish_max_unpacked_bytes: crate::mcp::DEFAULT_SITE_UNPACKED,
        }
    }
}

impl FileLimits {
    /// The limits `s` carries; the default of each it leaves out.
    pub fn of(s: &SessionStart) -> Self {
        let d = Self::default();
        Self {
            max_artifact_bytes: s.max_artifact_bytes.unwrap_or(d.max_artifact_bytes),
            max_input_bytes: s.max_input_bytes.unwrap_or(d.max_input_bytes),
            publish_max_files: s.publish_max_files.map_or(d.publish_max_files, |n| {
                usize::try_from(n).unwrap_or(usize::MAX)
            }),
            publish_max_unpacked_bytes: s
                .publish_max_unpacked_bytes
                .unwrap_or(d.publish_max_unpacked_bytes),
        }
    }
}

/// The owner's agent reactions a session's agent may use (SPEC 0.311): the hqc MCP server lists
/// `hqc_react` with these emoji, in this order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct AgentReactions {
    pub list: Vec<crate::event::AgentReactionOption>,
}

/// A model provider (SPEC §3 Provider, since 0.144): an Anthropic-compatible endpoint with one
/// model behind it. Nothing in it is secret; a key, if the endpoint needs one, is only in the
/// worker's `worker.toml`, and any worker runs it (since 0.370).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Provider {
    /// The owner's name of it; a worker's `[providers.<name>]` with the same `base_url` gives
    /// its key.
    pub name: String,
    /// The endpoint's root (`…/v1/messages` is under it), as `ANTHROPIC_BASE_URL` takes it.
    pub base_url: String,
    /// The model every model name of the runtime goes to.
    pub model: String,
    /// The model's context window, for the runtime's compaction. Absent — the runtime's own
    /// assumption.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_tokens: Option<u32>,
}

/// Usage limits of the worker's account on a runtime (SPEC §5.4 `worker.limits`): Claude
/// Code's `rate_limit_event`, its `unifiedWindows`; Codex's `account/rateLimits/updated`
/// (since SPEC 0.345). A window it does not name is absent.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Limits {
    /// The runtime whose account these are (since SPEC 0.345): `codex`; absent — Claude Code,
    /// as from an older worker.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime: Option<Runtime>,
    /// The 5-hour window ("Current session" of `/usage`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub five_hour: Option<LimitWindow>,
    /// The 7-day window of all models ("Current week").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seven_day: Option<LimitWindow>,
    /// The state of the limit the account is nearest to (since SPEC 0.179): `allowed`,
    /// `allowed_warning` or `rejected` (Claude Code: `rate_limit_info.status`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    /// Which limit that is: `five_hour`, `seven_day`, `seven_day_opus`, … (`rateLimitType`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rate_limit_type: Option<String>,
    /// When it resets, Unix seconds (`resetsAt`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct LimitWindow {
    /// Used share, 0..1.
    pub utilization: f64,
    /// When the window resets, Unix seconds.
    pub resets_at: i64,
}

/// Where a forked session's conversation comes from (SPEC §5.3, §8.1): transcript
/// `runtime_session_id` in the session's folder, up to and including the record of the first
/// of `at_event_ids` (events of the source session, newest first) found in it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct ForkFrom {
    pub runtime_session_id: String,
    pub at_event_ids: Vec<Uuid>,
}

/// `workspace.rules {workspace_path, allow_rules[]}` -> `ack` (since SPEC 0.52, T48): the
/// whole current list of hqc's allow rules of a workspace. The hub sends it when the list
/// changes, once a folder is ready and, for every workspace of the worker, after `hello`;
/// running sessions in the folder use it at their next permission check. The `ack` names the
/// folder's repository page (`Ack.repository`). A folder inside `allowed_roots` that does not
/// exist (or is not a directory) is answered with `error` `workspace_missing` (SPEC 0.282);
/// another refused path with `invalid_frame`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct WorkspaceRules {
    pub workspace_path: String,
    #[serde(default)]
    pub allow_rules: Vec<String>,
}

/// `permissions.inspect {request_id, path, command?, tool?}` -> `result` [`InspectResult`]
/// (since SPEC 0.52, T48): the rules that decide tool calls in a workspace, and optionally
/// how the worker would decide one command or tool. `request_id` equals the frame `id`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct PermissionsInspect {
    pub request_id: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
}

/// `session.subagent_history {request_id, session_id, task_id, after?, before?}` -> `result`
/// [`SubagentHistoryResult`] (since SPEC 0.181): `task_id` is a subagent's of `subagents.live`,
/// `request_id` equals the frame `id`. A `task_id` that is not [`valid_history_task_id`] is
/// answered with `error {invalid_frame}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct SubagentHistory {
    pub request_id: String,
    pub session_id: Uuid,
    pub task_id: String,
    /// The `event_id` of the last event the client shows: when it is among the events of the
    /// page, the result holds only the ones after it, with `continues`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<Uuid>,
    /// The `event_id` of the first event the reader has: the page is the newest events before
    /// it. An event that is not among the events read gives no events, with `truncated`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<Uuid>,
}

/// Result of `session.subagent_history`: the newest events of the subagent's transcript, at most
/// [`MAX_SUBAGENT_HISTORY`] and [`MAX_SUBAGENT_HISTORY_BYTES`], oldest first, without `seq`;
/// `truncated` when any was left out. No transcript: no events.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct SubagentHistoryResult {
    pub events: Vec<Event>,
    pub truncated: bool,
    /// The events are only the ones of the page after the request's `after`, for the client to
    /// append to the page it shows; `truncated` is then false. Absent: the whole page.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub continues: bool,
    /// The subagent's task: the text of the first record of its transcript, a `user` record that
    /// is not `isMeta`, at most [`MAX_SUBAGENT_TASK`] bytes cut at a char boundary and then ending
    /// "\n…". Present only on a whole page (not `continues`) of a request without `before`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<String>,
}

/// Most events of a [`SubagentHistoryResult`].
pub const MAX_SUBAGENT_HISTORY: usize = 200;
/// Most bytes of the `task` of a [`SubagentHistoryResult`] before the "\n…" that marks it cut.
pub const MAX_SUBAGENT_TASK: usize = 64 * 1024;
/// Most bytes the events of a [`SubagentHistoryResult`] take as JSON together: the reply stays
/// well under the hub's limit of 1 MiB for a message from a worker, past which it drops the link.
pub const MAX_SUBAGENT_HISTORY_BYTES: usize = 512 * 1024;
/// Longest `task_id` of `session.subagent_history`, in bytes.
pub const MAX_HISTORY_TASK_ID: usize = 64;

/// A `task_id` of `session.subagent_history`: 1 to [`MAX_HISTORY_TASK_ID`] bytes of
/// `[A-Za-z0-9_-]` (Claude Code: `a52af2b436ded4cea`). The worker reads a file by it.
pub fn valid_history_task_id(id: &str) -> bool {
    (1..=MAX_HISTORY_TASK_ID).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Where a rule comes from (`InspectResult.sources[].source`, `CheckResult.source`).
pub mod rule_source {
    pub const WORKER: &str = "worker.toml";
    pub const USER: &str = "~/.claude/settings.json";
    /// The folder's own `.claude/settings.json`, only in an environment with
    /// `project_settings` (since SPEC 0.83).
    pub const PROJECT: &str = ".claude/settings.json";
    pub const LOCAL: &str = ".claude/settings.local.json";
    pub const HQC: &str = "hqc";

    /// The rules of an environment (since SPEC 0.56, T43): `worker.toml [environments.infra]`.
    pub fn environment(name: &str) -> String {
        format!("{WORKER} [environments.{name}]")
    }
}

/// Result of `permissions.inspect`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct InspectResult {
    /// `[permissions] mode` of the worker: the mode of a session that asks for none.
    pub mode: PermissionMode,
    pub allow_auto: bool,
    /// `worker.toml`, the folder's environment unless `default`, `~/.claude/settings.json`,
    /// the folder's `.claude/settings.json` in an environment with `project_settings` and its
    /// `.claude/settings.local.json`, in this order; a file that is absent has empty lists.
    pub sources: Vec<RuleSource>,
    /// hqc's rules the worker holds for the folder (the last `workspace.rules`).
    #[serde(default)]
    pub hqc: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check: Option<CheckResult>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct RuleSource {
    /// One of [`rule_source`].
    pub source: String,
    #[serde(default)]
    pub allow: Vec<String>,
    #[serde(default)]
    pub deny: Vec<String>,
    #[serde(default)]
    pub ask: Vec<String>,
    /// The file could not be read or parsed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// Not run, not asked about.
    Deny,
    /// Run without asking.
    Allow,
    /// Asked about in `ask`, the classifier decides in `auto`.
    Ask,
}

/// How the worker's matcher decides a command or tool in the folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct CheckResult {
    pub verdict: Verdict,
    /// The deciding rule and its source: the deny rule, or the allow rule of a command of one
    /// part. Absent for `ask` and for a compound command every part of which is allowed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// Simple parts of the command (1 for a tool); 0: the matcher could not split it.
    pub parts: u32,
    /// Parts no allow rule covers.
    #[serde(default)]
    pub uncovered: u32,
    /// hqc rules for the uncovered parts, with `ask`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub suggestions: Vec<crate::event::RuleSuggestion>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct SessionInput {
    pub session_id: Uuid,
    /// `event_id` of the `user.message` / `peer.message` being delivered.
    pub event_id: Uuid,
    pub text: String,
    #[serde(default)]
    pub artifact_ids: Vec<Uuid>,
    /// Buffered `send` messages (SPEC §7.1).
    #[serde(default)]
    pub peer_prefix: Vec<PeerPrefix>,
    /// For a `peer.message`: who sent it and how, for the header the worker puts before
    /// `text` (SPEC §7.1, since 0.34); absent for a `user.message`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer: Option<PeerHeader>,
    /// `schedule_id` of a `user.message` the hub cron sent (since SPEC 0.68, §16): the run
    /// waits for the end of a running turn instead of joining it (§17.2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedule_id: Option<Uuid>,
    /// `trigger_id` of a `user.message` the hub stored for the session's trigger (since SPEC
    /// 0.354, §16): like a schedule's run, it waits for the end of a running turn instead of
    /// joining it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger_id: Option<Uuid>,
    /// The owner typed `text` in the hub's input route, and nothing of the hub's or of another
    /// session was put in front of it or in its place (since SPEC 0.219): the worker writes
    /// `origin: {kind: "human"}` for such an input only, which Claude Code's strict `isHuman()`
    /// gates ask for. A message of another session, a room's input, a run of a schedule and the
    /// hub's own notes are not human, nor is an input with buffered `send` messages in front.
    /// Notes of hqc's own do stand in front of a human input: a fork's first input carries
    /// the note that the session is a copy, the worker puts the note of the background tasks a
    /// move stopped in front of the first input after it, and (since SPEC 0.313) the hub puts
    /// its notes that the user stopped a live card in front of the agent's next input.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub human: bool,
    /// Since SPEC 0.300: the input is the hub's request to an approver session to decide a
    /// permission request of the session in `peer.from`. The worker puts its own header
    /// `[hqc approval request <request_id> from <address>]` before `text` instead of the
    /// `[hqc peer …]` one; `peer` stays on it, so queueing and joining a running turn follow
    /// the rules of `send`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval: Option<InputApproval>,
    /// The worker writes the input into the agent's history without a turn, as it does for
    /// what waited at the owner's Stop (SPEC 0.231), and acks it `quiet`. Only for a Claude
    /// Code session; an old worker ignores it and runs a turn.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub quiet: bool,
    /// The hub's note of a move ("You moved to …" after `hqc_move`, SPEC §7): for the agent in
    /// the new folder, so while a move of the session waits the worker holds it (§5.3).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub moved: bool,
    /// The owner wrote this message, and it is no reaction (since SPEC 0.399): the agent's own
    /// question does not hold it, the message answers the question (§17.2). Unlike `human`, true
    /// also with buffered `send` messages in front.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub answers_question: bool,
    /// The owner asked for this message after the turn that runs: the worker holds it like a
    /// schedule's run and gives it a turn of its own, instead of writing it into the running
    /// turn.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub after_turn: bool,
}

impl SessionInput {
    /// The hub sent it on its own for the owner: a run of a schedule or a message of the
    /// session's trigger (SPEC §16). Such an input never joins a running turn and is not what
    /// the owner typed (§17.2).
    pub fn is_hub_run(&self) -> bool {
        self.schedule_id.is_some() || self.trigger_id.is_some()
    }
}

/// Whether the runtime runs `text` as a slash command: `/` and a name up to the first whitespace.
/// A name with a `/` in it is a file path (`/Users/me/part.stl`, `/src/main.rs:12`), except
/// `apps/web:deploy`, as Claude Code names a skill of a subfolder.
pub fn is_slash_command(text: &str) -> bool {
    text.trim_start().strip_prefix('/').is_some_and(|rest| {
        let name = rest.split(char::is_whitespace).next().unwrap_or_default();
        !name.contains('/')
            || name
                .rsplit_once(':')
                .is_some_and(|(_, skill)| skill.starts_with(char::is_alphabetic))
    })
}

/// `session.input.approval` (since SPEC 0.300).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct InputApproval {
    /// The `request_id` of the permission request the approver is asked to decide.
    pub request_id: String,
}

/// `session.input.peer` (SPEC §5.3, §7.1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct PeerHeader {
    /// `<project-slug>/<session-slug>` of the sender.
    pub from: String,
    pub mode: crate::event::PeerMode,
    /// Only for `mode: ask`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
}

/// An earlier side question with its answer, in `session.side_question.history` (SPEC 0.232).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct SideExchange {
    pub question: String,
    pub response: String,
}

/// One buffered `send` message in `session.input.peer_prefix` (SPEC §5.3, §7.1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct PeerPrefix {
    /// `<project-slug>/<session-slug>` of the sender.
    pub from: String,
    pub text: String,
    pub ts: DateTime<Utc>,
    /// The message's `event_id` (since 0.46, T41): its files go to `.hqc/inbox/<event_id>/`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event_id: Option<Uuid>,
    /// The message's files (since 0.46, T41), downloaded like the input's own.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub artifact_ids: Vec<Uuid>,
    /// Since SPEC 0.311: the message is the sender's reaction (`peer.message` of mode
    /// `reaction`): its header says so and asks for nothing. Absent when false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reaction: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::de::DeserializeOwned;
    use serde_json::{json, Value};

    #[test]
    fn a_path_is_no_slash_command() {
        for t in [
            "/compact",
            " /compact keep the plan",
            "/hqc:kiln",
            "/apps/web:deploy now",
            "/x /tmp/a",
        ] {
            assert!(is_slash_command(t), "{t}");
        }
        for t in [
            "/Users/me/part.stl",
            "\n/Users/me/glaze mixer.f3d",
            "/src/main.rs:12",
            "/src/main.rs:12:5 fails",
            "see /compact",
            "",
        ] {
            assert!(!is_slash_command(t), "{t}");
        }
    }

    /// SPEC 0.179: an `activity` of a kind this hub does not know reads as `Unknown`, so the rest
    /// of a newer worker's `session.state` still reads.
    #[test]
    fn an_unknown_activity_reads() {
        let a: Activity =
            serde_json::from_value(json!({"kind": "waiting_hook", "hook": "PreToolUse"})).unwrap();
        assert_eq!(a, Activity::Unknown);
    }

    /// Frame `type` values of iteration 1, as written in SPEC §5.3 / §5.4.
    const SPEC_HUB_TYPES: &[&str] = &[
        "hello.ack",
        "session.start",
        "session.input",
        "session.stop",
        "session.background",
        "session.stop_task",
        "session.long_run_notes",
        "session.mcp_reconnect",
        "session.side_question",
        "session.subagent_history",
        "session.input_now",
        "session.withdraw",
        "card.press",
        "card.stop",
        "session.kill",
        "session.permission_mode",
        "session.model",
        "session.agent_config",
        "session.agent_reactions",
        "approval.response",
        "clarify.response",
        "fs.stat",
        "fs.list_dirs",
        "worker.approval.response",
        "workspace.list_candidates",
        "mirror.set",
        "session.cleanup",
        "title.request",
        "workspace.rules",
        "permissions.inspect",
        "mcp.result",
        "workspace.create",
        "workspace.inspect",
        "workspace.delete",
        "secret.put",
        "workspace.keys",
        "workspace.key_delete",
        "vault.list",
        "claude.auth",
        "claude.login",
        "claude.login_code",
        "claude.login_cancel",
        "provider.probe",
        "session.transcript_size",
        "session.export",
        "session.import",
        "session.drop_transcript",
        "ack",
        "error",
    ];
    const SPEC_WORKER_TYPES: &[&str] = &[
        "hello",
        "event",
        "session.state",
        "result",
        "worker.approval.request",
        "mirror.event",
        "mcp.call",
        "mcp.cancel",
        "mcp.upstream",
        "workspace.created",
        "worker.limits",
        "session.subagent_leftovers",
        "session.long_runs",
        "ack",
        "error",
    ];

    /// Wire examples shared with the TS client (`examples/wire/{hub,worker}.<type>[.<case>].json`).
    const HUB_EXAMPLES: &[(&str, &str)] = &[
        (
            "hello.ack",
            include_str!("../examples/wire/hub.hello.ack.json"),
        ),
        (
            "session.start",
            include_str!("../examples/wire/hub.session.start.json"),
        ),
        (
            "session.start",
            include_str!("../examples/wire/hub.session.start.trigger.json"),
        ),
        (
            "session.input",
            include_str!("../examples/wire/hub.session.input.json"),
        ),
        (
            "session.input",
            include_str!("../examples/wire/hub.session.input.trigger.json"),
        ),
        (
            "session.input",
            include_str!("../examples/wire/hub.session.input.peer.json"),
        ),
        (
            "session.input",
            include_str!("../examples/wire/hub.session.input.scheduled.json"),
        ),
        (
            "session.input",
            include_str!("../examples/wire/hub.session.input.human.json"),
        ),
        (
            "session.input",
            include_str!("../examples/wire/hub.session.input.quiet.json"),
        ),
        (
            "session.input",
            include_str!("../examples/wire/hub.session.input.moved.json"),
        ),
        (
            "session.stop",
            include_str!("../examples/wire/hub.session.stop.json"),
        ),
        (
            "session.stop",
            include_str!("../examples/wire/hub.session.stop.quiet.json"),
        ),
        (
            "session.background",
            include_str!("../examples/wire/hub.session.background.json"),
        ),
        (
            "session.stop_task",
            include_str!("../examples/wire/hub.session.stop_task.json"),
        ),
        (
            "session.long_run_notes",
            include_str!("../examples/wire/hub.session.long_run_notes.json"),
        ),
        (
            "session.mcp_reconnect",
            include_str!("../examples/wire/hub.session.mcp_reconnect.json"),
        ),
        (
            "session.side_question",
            include_str!("../examples/wire/hub.session.side_question.json"),
        ),
        (
            "session.side_question",
            include_str!("../examples/wire/hub.session.side_question.history.json"),
        ),
        (
            "session.subagent_history",
            include_str!("../examples/wire/hub.session.subagent_history.json"),
        ),
        (
            "session.subagent_history",
            include_str!("../examples/wire/hub.session.subagent_history.before.json"),
        ),
        (
            "session.input_now",
            include_str!("../examples/wire/hub.session.input_now.json"),
        ),
        (
            "session.withdraw",
            include_str!("../examples/wire/hub.session.withdraw.json"),
        ),
        (
            "card.press",
            include_str!("../examples/wire/hub.card.press.json"),
        ),
        (
            "card.stop",
            include_str!("../examples/wire/hub.card.stop.json"),
        ),
        (
            "session.kill",
            include_str!("../examples/wire/hub.session.kill.json"),
        ),
        (
            "session.permission_mode",
            include_str!("../examples/wire/hub.session.permission_mode.json"),
        ),
        (
            "session.permission_mode",
            include_str!("../examples/wire/hub.session.permission_mode.approver.json"),
        ),
        (
            "session.permission_mode",
            include_str!("../examples/wire/hub.session.permission_mode.restart_turn.json"),
        ),
        (
            "session.model",
            include_str!("../examples/wire/hub.session.model.json"),
        ),
        (
            "session.model",
            include_str!("../examples/wire/hub.session.model.default.json"),
        ),
        (
            "session.agent_config",
            include_str!("../examples/wire/hub.session.agent_config.json"),
        ),
        (
            "session.agent_reactions",
            include_str!("../examples/wire/hub.session.agent_reactions.json"),
        ),
        (
            "approval.response",
            include_str!("../examples/wire/hub.approval.response.json"),
        ),
        (
            "approval.response",
            include_str!("../examples/wire/hub.approval.response.message.json"),
        ),
        (
            "approval.response",
            include_str!("../examples/wire/hub.approval.response.approver.json"),
        ),
        (
            "clarify.response",
            include_str!("../examples/wire/hub.clarify.response.json"),
        ),
        (
            "clarify.response",
            include_str!("../examples/wire/hub.clarify.response.cancel.json"),
        ),
        (
            "clarify.response",
            include_str!("../examples/wire/hub.clarify.response.decline.json"),
        ),
        ("fs.stat", include_str!("../examples/wire/hub.fs.stat.json")),
        (
            "fs.list_dirs",
            include_str!("../examples/wire/hub.fs.list_dirs.json"),
        ),
        (
            "fs.list_dirs",
            include_str!("../examples/wire/hub.fs.list_dirs.roots.json"),
        ),
        (
            "worker.approval.response",
            include_str!("../examples/wire/hub.worker.approval.response.json"),
        ),
        (
            "workspace.list_candidates",
            include_str!("../examples/wire/hub.workspace.list_candidates.json"),
        ),
        (
            "mirror.set",
            include_str!("../examples/wire/hub.mirror.set.json"),
        ),
        (
            "mirror.set",
            include_str!("../examples/wire/hub.mirror.set.sessions.json"),
        ),
        (
            "session.cleanup",
            include_str!("../examples/wire/hub.session.cleanup.json"),
        ),
        (
            "session.cleanup",
            include_str!("../examples/wire/hub.session.cleanup.scratch.json"),
        ),
        (
            "title.request",
            include_str!("../examples/wire/hub.title.request.json"),
        ),
        (
            "workspace.rules",
            include_str!("../examples/wire/hub.workspace.rules.json"),
        ),
        (
            "permissions.inspect",
            include_str!("../examples/wire/hub.permissions.inspect.json"),
        ),
        (
            "mcp.result",
            include_str!("../examples/wire/hub.mcp.result.json"),
        ),
        (
            "mcp.result",
            include_str!("../examples/wire/hub.mcp.result.error.json"),
        ),
        (
            "workspace.create",
            include_str!("../examples/wire/hub.workspace.create.json"),
        ),
        (
            "workspace.create",
            include_str!("../examples/wire/hub.workspace.create.worktree.json"),
        ),
        (
            "workspace.inspect",
            include_str!("../examples/wire/hub.workspace.inspect.json"),
        ),
        (
            "workspace.delete",
            include_str!("../examples/wire/hub.workspace.delete.json"),
        ),
        (
            "secret.put",
            include_str!("../examples/wire/hub.secret.put.json"),
        ),
        (
            "secret.put",
            include_str!("../examples/wire/hub.secret.put.vault.json"),
        ),
        (
            "secret.put",
            include_str!("../examples/wire/hub.secret.put.key.json"),
        ),
        (
            "secret.put",
            include_str!("../examples/wire/hub.secret.put.share.json"),
        ),
        (
            "secret.put",
            include_str!("../examples/wire/hub.secret.put.keygen.json"),
        ),
        (
            "workspace.keys",
            include_str!("../examples/wire/hub.workspace.keys.json"),
        ),
        (
            "workspace.key_delete",
            include_str!("../examples/wire/hub.workspace.key_delete.json"),
        ),
        (
            "vault.list",
            include_str!("../examples/wire/hub.vault.list.json"),
        ),
        (
            "claude.auth",
            include_str!("../examples/wire/hub.claude.auth.json"),
        ),
        (
            "claude.login",
            include_str!("../examples/wire/hub.claude.login.json"),
        ),
        (
            "claude.login_code",
            include_str!("../examples/wire/hub.claude.login_code.json"),
        ),
        (
            "claude.login_cancel",
            include_str!("../examples/wire/hub.claude.login_cancel.json"),
        ),
        (
            "provider.probe",
            include_str!("../examples/wire/hub.provider.probe.json"),
        ),
        (
            "session.transcript_size",
            include_str!("../examples/wire/hub.session.transcript_size.json"),
        ),
        (
            "session.export",
            include_str!("../examples/wire/hub.session.export.json"),
        ),
        (
            "session.import",
            include_str!("../examples/wire/hub.session.import.json"),
        ),
        (
            "session.drop_transcript",
            include_str!("../examples/wire/hub.session.drop_transcript.json"),
        ),
        ("ack", include_str!("../examples/wire/hub.ack.json")),
        (
            "ack",
            include_str!("../examples/wire/hub.ack.unknown-session.json"),
        ),
        ("error", include_str!("../examples/wire/hub.error.json")),
    ];
    const WORKER_EXAMPLES: &[(&str, &str)] = &[
        ("hello", include_str!("../examples/wire/worker.hello.json")),
        (
            "hello",
            include_str!("../examples/wire/worker.hello.machine.json"),
        ),
        ("event", include_str!("../examples/wire/worker.event.json")),
        (
            "session.state",
            include_str!("../examples/wire/worker.session.state.json"),
        ),
        (
            "session.state",
            include_str!("../examples/wire/worker.session.state.agent_options.json"),
        ),
        (
            "session.state",
            include_str!("../examples/wire/worker.session.state.held.json"),
        ),
        (
            "session.state",
            include_str!("../examples/wire/worker.session.state.released.json"),
        ),
        (
            "result",
            include_str!("../examples/wire/worker.result.fs.stat.json"),
        ),
        (
            "result",
            include_str!("../examples/wire/worker.result.fs.list_dirs.json"),
        ),
        (
            "result",
            include_str!("../examples/wire/worker.result.candidates.json"),
        ),
        (
            "result",
            include_str!("../examples/wire/worker.result.title.json"),
        ),
        (
            "result",
            include_str!("../examples/wire/worker.result.permissions.inspect.json"),
        ),
        (
            "result",
            include_str!("../examples/wire/worker.result.workspace.inspect.json"),
        ),
        (
            "result",
            include_str!("../examples/wire/worker.result.workspace.delete.json"),
        ),
        (
            "result",
            include_str!("../examples/wire/worker.result.secret.json"),
        ),
        (
            "result",
            include_str!("../examples/wire/worker.result.secret.keygen.json"),
        ),
        (
            "result",
            include_str!("../examples/wire/worker.result.secret.share.json"),
        ),
        (
            "result",
            include_str!("../examples/wire/worker.result.workspace.keys.json"),
        ),
        (
            "result",
            include_str!("../examples/wire/worker.result.workspace.key_delete.json"),
        ),
        (
            "result",
            include_str!("../examples/wire/worker.result.vault.list.json"),
        ),
        (
            "result",
            include_str!("../examples/wire/worker.result.claude.auth.json"),
        ),
        (
            "result",
            include_str!("../examples/wire/worker.result.provider.probe.json"),
        ),
        (
            "result",
            include_str!("../examples/wire/worker.result.transcript_size.json"),
        ),
        (
            "result",
            include_str!("../examples/wire/worker.result.exported.json"),
        ),
        (
            "result",
            include_str!("../examples/wire/worker.result.imported.json"),
        ),
        (
            "result",
            include_str!("../examples/wire/worker.result.dropped.json"),
        ),
        (
            "result",
            include_str!("../examples/wire/worker.result.claude.login.json"),
        ),
        (
            "result",
            include_str!("../examples/wire/worker.result.claude.login_done.json"),
        ),
        (
            "result",
            include_str!("../examples/wire/worker.result.subagent_history.json"),
        ),
        (
            "result",
            include_str!("../examples/wire/worker.result.input_now.json"),
        ),
        (
            "result",
            include_str!("../examples/wire/worker.result.withdrawn.json"),
        ),
        (
            "worker.approval.request",
            include_str!("../examples/wire/worker.worker.approval.request.json"),
        ),
        (
            "mirror.event",
            include_str!("../examples/wire/worker.mirror.event.json"),
        ),
        (
            "mirror.event",
            include_str!("../examples/wire/worker.mirror.event.forked.json"),
        ),
        (
            "mcp.call",
            include_str!("../examples/wire/worker.mcp.call.json"),
        ),
        (
            "mcp.cancel",
            include_str!("../examples/wire/worker.mcp.cancel.json"),
        ),
        (
            "mcp.upstream",
            include_str!("../examples/wire/worker.mcp.upstream.json"),
        ),
        (
            "workspace.created",
            include_str!("../examples/wire/worker.workspace.created.json"),
        ),
        (
            "workspace.created",
            include_str!("../examples/wire/worker.workspace.created.error.json"),
        ),
        (
            "worker.limits",
            include_str!("../examples/wire/worker.worker.limits.json"),
        ),
        (
            "worker.limits",
            include_str!("../examples/wire/worker.worker.limits.codex.json"),
        ),
        (
            "session.subagent_leftovers",
            include_str!("../examples/wire/worker.session.subagent_leftovers.json"),
        ),
        (
            "session.long_runs",
            include_str!("../examples/wire/worker.session.long_runs.json"),
        ),
        ("ack", include_str!("../examples/wire/worker.ack.json")),
        (
            "ack",
            include_str!("../examples/wire/worker.ack.joined.json"),
        ),
        (
            "ack",
            include_str!("../examples/wire/worker.ack.quiet.json"),
        ),
        (
            "ack",
            include_str!("../examples/wire/worker.ack.turn_cut.json"),
        ),
        (
            "ack",
            include_str!("../examples/wire/worker.ack.repository.json"),
        ),
        ("error", include_str!("../examples/wire/worker.error.json")),
        (
            "error",
            include_str!("../examples/wire/worker.error.copy_exists.json"),
        ),
    ];

    /// Exhaustive on purpose: a new variant does not compile until it gets a spec name here.
    fn hub_type(f: &HubFrame) -> &'static str {
        match f {
            HubFrame::HelloAck { .. } => "hello.ack",
            HubFrame::SessionStart(_) => "session.start",
            HubFrame::SessionInput(_) => "session.input",
            HubFrame::SessionStop { .. } => "session.stop",
            HubFrame::SessionBackground { .. } => "session.background",
            HubFrame::SessionStopTask { .. } => "session.stop_task",
            HubFrame::SessionLongRunNotes { .. } => "session.long_run_notes",
            HubFrame::SessionMcpReconnect(_) => "session.mcp_reconnect",
            HubFrame::SessionSideQuestion { .. } => "session.side_question",
            HubFrame::SessionSubagentHistory(_) => "session.subagent_history",
            HubFrame::SessionInputNow(_) => "session.input_now",
            HubFrame::SessionWithdraw(_) => "session.withdraw",
            HubFrame::CardPress { .. } => "card.press",
            HubFrame::CardStop { .. } => "card.stop",
            HubFrame::SessionKill { .. } => "session.kill",
            HubFrame::SessionPermissionMode { .. } => "session.permission_mode",
            HubFrame::SessionModel { .. } => "session.model",
            HubFrame::SessionAgentConfig { .. } => "session.agent_config",
            HubFrame::SessionAgentReactions { .. } => "session.agent_reactions",
            HubFrame::ApprovalResponse { .. } => "approval.response",
            HubFrame::ClarifyResponse { .. } => "clarify.response",
            HubFrame::FsStat(_) => "fs.stat",
            HubFrame::FsListDirs(_) => "fs.list_dirs",
            HubFrame::WorkerApprovalResponse { .. } => "worker.approval.response",
            HubFrame::WorkspaceListCandidates(_) => "workspace.list_candidates",
            HubFrame::MirrorSet(_) => "mirror.set",
            HubFrame::SessionCleanup(_) => "session.cleanup",
            HubFrame::TitleRequest(_) => "title.request",
            HubFrame::WorkspaceRules(_) => "workspace.rules",
            HubFrame::PermissionsInspect(_) => "permissions.inspect",
            HubFrame::McpResult(_) => "mcp.result",
            HubFrame::WorkspaceCreate(_) => "workspace.create",
            HubFrame::WorkspaceInspect(_) => "workspace.inspect",
            HubFrame::WorkspaceDelete(_) => "workspace.delete",
            HubFrame::SecretPut(_) => "secret.put",
            HubFrame::WorkspaceKeys(_) => "workspace.keys",
            HubFrame::WorkspaceKeyDelete(_) => "workspace.key_delete",
            HubFrame::VaultList(_) => "vault.list",
            HubFrame::ClaudeAuth(_) => "claude.auth",
            HubFrame::ClaudeLogin(_) => "claude.login",
            HubFrame::ClaudeLoginCode(_) => "claude.login_code",
            HubFrame::ClaudeLoginCancel(_) => "claude.login_cancel",
            HubFrame::ProviderProbe(_) => "provider.probe",
            HubFrame::SessionTranscriptSize(_) => "session.transcript_size",
            HubFrame::SessionExport(_) => "session.export",
            HubFrame::SessionImport(_) => "session.import",
            HubFrame::SessionDropTranscript(_) => "session.drop_transcript",
            HubFrame::Ack(_) => "ack",
            HubFrame::Error(_) => "error",
        }
    }

    fn worker_type(f: &WorkerFrame) -> &'static str {
        match f {
            WorkerFrame::Hello(_) => "hello",
            WorkerFrame::Event { .. } => "event",
            WorkerFrame::SessionState { .. } => "session.state",
            WorkerFrame::Result(_) => "result",
            WorkerFrame::WorkerApprovalRequest(_) => "worker.approval.request",
            WorkerFrame::MirrorEvent(_) => "mirror.event",
            WorkerFrame::McpCall(_) => "mcp.call",
            WorkerFrame::McpCancel(_) => "mcp.cancel",
            WorkerFrame::McpUpstream(_) => "mcp.upstream",
            WorkerFrame::WorkspaceCreated(_) => "workspace.created",
            WorkerFrame::WorkerLimits(_) => "worker.limits",
            WorkerFrame::SubagentLeftovers(_) => "session.subagent_leftovers",
            WorkerFrame::LongRuns(_) => "session.long_runs",
            WorkerFrame::Ack(_) => "ack",
            WorkerFrame::Error(_) => "error",
        }
    }

    fn check_examples<T>(examples: &[(&str, &str)], spec: &[&str], type_of: fn(&T) -> &'static str)
    where
        T: Serialize + DeserializeOwned + PartialEq + std::fmt::Debug,
    {
        let mut names: Vec<&str> = examples.iter().map(|(n, _)| *n).collect();
        names.dedup();
        assert_eq!(names, spec);
        for (name, src) in examples {
            let wire: Value = serde_json::from_str(src).unwrap();
            let keys: Vec<&String> = wire.as_object().unwrap().keys().collect();
            assert_eq!(keys, ["id", "payload", "type"], "{name}: envelope keys");
            let f: Envelope<T> =
                serde_json::from_value(wire.clone()).unwrap_or_else(|err| panic!("{name}: {err}"));
            assert_eq!(type_of(&f.body), *name);
            let back = serde_json::to_value(&f).unwrap();
            assert_eq!(back, wire, "{name}: wire form changed");
            assert_eq!(serde_json::from_value::<Envelope<T>>(back).unwrap(), f);
        }
    }

    #[test]
    fn hub_examples_roundtrip_exactly() {
        check_examples::<HubFrame>(HUB_EXAMPLES, SPEC_HUB_TYPES, hub_type);
    }

    #[test]
    fn worker_examples_roundtrip_exactly() {
        check_examples::<WorkerFrame>(WORKER_EXAMPLES, SPEC_WORKER_TYPES, worker_type);
    }

    /// T43: the longest binding wins, by path components; no binding is `default`.
    #[test]
    fn environment_lookup() {
        let b = |path: &str, environment: &str| EnvBinding {
            path: path.into(),
            environment: environment.into(),
        };
        let bindings = [b("/a/b", "infra"), b("/a", "lab"), b("/a/b/pub", "default")];
        let env = |p: &str| environment_for(&bindings, p);
        assert_eq!(env("/a/b"), "infra");
        assert_eq!(env("/a/b/c"), "infra");
        assert_eq!(env("/a/bc"), "lab", "/a/b does not contain /a/bc");
        assert_eq!(env("/a"), "lab");
        assert_eq!(
            env("/a/b/pub/x"),
            "default",
            "a binding may give a subfolder back"
        );
        assert_eq!(env("/ab"), DEFAULT_ENVIRONMENT);
        assert_eq!(environment_for(&[], "/a"), DEFAULT_ENVIRONMENT);
    }

    /// SPEC 0.323: a worktree's folder keeps its origin's environment unless a binding at or
    /// inside the folder names one. POSIX paths, as the hub (on Linux) reads them: Windows takes
    /// none of them for absolute.
    #[cfg(unix)]
    #[test]
    fn worktree_environment_lookup() {
        let b = |path: &str, environment: &str| EnvBinding {
            path: path.into(),
            environment: environment.into(),
        };
        let bindings = [b("/w", "lab"), b("/w/o", "infra"), b("/w/o-x", "default")];
        let env = |p: &str| worktree_environment(&bindings, p, "infra");
        assert_eq!(
            env("/w/o-y"),
            "infra",
            "the binding of /w is above the worktree"
        );
        assert_eq!(
            env("/w/o-x"),
            "default",
            "a binding of the worktree's own path wins"
        );
        assert_eq!(env("/elsewhere/o-z"), "infra");
        assert_eq!(worktree_environment(&[], "/w/o-y", "default"), "default");

        // From the worktrees a worker reports.
        let wt = |path: &str, origin: &str| WorktreeOrigin {
            path: path.into(),
            origin: origin.into(),
        };
        let reported = [
            wt("/w/o-y", "/w/o"),
            wt("/w/o-x", "/w/o"),
            wt("/w/o-y-2", "/w/o-y"),
        ];
        let env = |p: &str| resolve_environment(&bindings, &reported, p);
        assert_eq!(env("/w/o-y"), "infra");
        assert_eq!(env("/w/o-y/sub"), "infra");
        assert_eq!(env("/w/o-x"), "default");
        assert_eq!(env("/w/o-y-2"), "infra", "on to the root origin");
        assert_eq!(env("/w/o-z"), "lab", "not reported: by its path");
        let junk = [
            wt("", "/w/o"),
            wt("/w/o-z", "rel"),
            wt("/w/o-y", ""),
            wt("/w/o-z/..", "/w/o"),
        ];
        assert_eq!(resolve_environment(&bindings, &junk, "/w/o-z"), "lab");
        assert_eq!(resolve_environment(&bindings, &junk, "/w/o-y"), "lab");
        let looped = [wt("/a", "/b"), wt("/b", "/a")];
        assert_eq!(
            resolve_environment(&bindings, &looped, "/a"),
            DEFAULT_ENVIRONMENT
        );
    }

    /// Workers before 0.56 send environment names only.
    #[test]
    fn hello_environments_of_older_workers() {
        let e: Vec<EnvironmentInfo> = serde_json::from_value(json!(["default"])).unwrap();
        assert_eq!(
            e,
            [EnvironmentInfo {
                name: "default".into(),
                ..EnvironmentInfo::default()
            }]
        );
    }

    /// SPEC 0.262: an environment names its local MCP servers; an older worker names none.
    #[test]
    fn hello_environments_name_their_mcp_servers() {
        let e: Vec<EnvironmentInfo> = serde_json::from_value(json!([
            {"name": "fw", "mcp_servers": ["figma", "figma-dev"]},
            {"name": "old"}
        ]))
        .unwrap();
        assert_eq!(e[0].mcp_servers, ["figma", "figma-dev"]);
        assert!(e[1].mcp_servers.is_empty());
        let back = serde_json::to_value(&e[1]).unwrap();
        assert!(back.get("mcp_servers").is_none(), "{back}");
    }

    /// T45: the clone frame carries its kind, and its outcome is a path or an error.
    #[test]
    fn workspace_create_and_created() {
        let c: Envelope<HubFrame> =
            serde_json::from_str(include_str!("../examples/wire/hub.workspace.create.json"))
                .unwrap();
        let HubFrame::WorkspaceCreate(c) = c.body else {
            panic!("not workspace.create");
        };
        let WorkspaceSource::Clone { url, branch } = &c.source else {
            panic!("not a clone");
        };
        assert_eq!(check_clone_url(url), Ok(CloneFrom::Remote));
        assert!(check_branch(branch.as_deref().unwrap()).is_ok());
        // T46: a worktree names its origin by path.
        let w: Envelope<HubFrame> = serde_json::from_str(include_str!(
            "../examples/wire/hub.workspace.create.worktree.json"
        ))
        .unwrap();
        let HubFrame::WorkspaceCreate(w) = w.body else {
            panic!("not workspace.create");
        };
        let WorkspaceSource::Worktree {
            origin,
            branch,
            new_branch,
            base,
        } = &w.source
        else {
            panic!("not a worktree");
        };
        assert!(check_branch(branch).is_ok() && *new_branch);
        assert!(check_base(base.as_deref().unwrap()).is_ok());
        assert!(w.path.starts_with(&format!("{origin}-")));
        let d: Envelope<HubFrame> =
            serde_json::from_str(include_str!("../examples/wire/hub.workspace.delete.json"))
                .unwrap();
        let HubFrame::WorkspaceDelete(d) = d.body else {
            panic!("not workspace.delete");
        };
        assert!(d.force);
        let plain: WorkspaceDelete =
            serde_json::from_value(json!({"request_id": "h-1", "path": "/a"})).unwrap();
        assert!(!plain.force, "force is off unless the hub says so");
        for (src, ok) in [
            (
                include_str!("../examples/wire/worker.workspace.created.json"),
                true,
            ),
            (
                include_str!("../examples/wire/worker.workspace.created.error.json"),
                false,
            ),
        ] {
            let f: Envelope<WorkerFrame> = serde_json::from_str(src).unwrap();
            let WorkerFrame::WorkspaceCreated(r) = f.body else {
                panic!("not workspace.created");
            };
            assert_eq!(r.request_id, c.request_id);
            assert_eq!((r.canonical.is_some(), r.error.is_none()), (ok, ok));
        }
    }

    #[test]
    fn clone_urls() {
        for ok in [
            "https://github.com/drzlo/hqc.git",
            "HTTPS://github.com/drzlo/hqc",
            "https://user:token@git.example.com/a/b.git",
            "ssh://git@github.com/drzlo/hqc.git",
            "ssh://git@[::1]:2222/x.git",
            "git@github.com:drzlo/hqc.git",
            "github.com:drzlo/hqc.git",
        ] {
            assert_eq!(check_clone_url(ok), Ok(CloneFrom::Remote), "{ok}");
        }
        assert_eq!(
            check_clone_url("file:///Users/me/work/repos/a.git"),
            Ok(CloneFrom::File("/Users/me/work/repos/a.git".into()))
        );
        for bad in [
            "",
            "ext::sh -c touch% /tmp/pwned",
            "ext::sh",
            "fd::7",
            "http://github.com/a/b",
            "git://github.com/a/b",
            "ftp://h/a",
            "/Users/me/work/repo",
            "./repo",
            "../repo",
            "repo",
            "-uhttps://x/y",
            "ssh://-oProxyCommand=touch/x",
            "ssh://git@-oProxyCommand=x/y",
            "-oProxyCommand=x:path",
            "git@-oProxy:path",
            "git@host:",
            "file://relative/path",
            "file:///a%2e%2e/b",
            "https://",
            "https://host/a b",
            "https://host/a\nb",
            "a/b:c",
        ] {
            assert!(check_clone_url(bad).is_err(), "{bad:?} must be refused");
        }
        assert!(check_clone_url(&format!("https://h/{}", "a".repeat(MAX_CLONE_URL))).is_err());
    }

    #[test]
    fn branch_names() {
        for ok in ["main", "hqc/fix-backlight", "v1.2.3", "release_2026"] {
            assert!(check_branch(ok).is_ok(), "{ok}");
        }
        for bad in [
            "",
            "-b",
            "--upload-pack=x",
            "/a",
            "a/",
            "a..b",
            "a//b",
            "a.lock",
            "a b",
            "a~1",
            "a:b",
        ] {
            assert!(check_branch(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn worktree_bases() {
        for ok in [
            "main",
            "origin/main",
            "v1.2.3",
            "HEAD~2",
            "a1b2c3d",
            "main^",
        ] {
            assert!(check_base(ok).is_ok(), "{ok}");
        }
        for bad in [
            "", "-b", "--orphan", "/a", "a..b", "a b", "a:b", "a@{1}", "$(x)",
        ] {
            assert!(check_base(bad).is_err(), "{bad:?}");
        }
        let e = branch_exists("hqc/fix");
        assert!(is_branch_exists(&e));
        assert!(!is_branch_exists(
            "the branch x is already checked out at /a"
        ));
    }

    #[test]
    fn frames_are_strict() {
        let unknown = json!({"id": "x", "type": "approval.cancel", "payload": {}});
        assert!(serde_json::from_value::<Envelope<HubFrame>>(unknown.clone()).is_err());
        assert!(serde_json::from_value::<Envelope<WorkerFrame>>(unknown).is_err());
    }

    #[test]
    fn an_input_can_ask_to_be_written_quiet() {
        let quiet: Envelope<HubFrame> = serde_json::from_str(include_str!(
            "../examples/wire/hub.session.input.quiet.json"
        ))
        .unwrap();
        let HubFrame::SessionInput(i) = quiet.body else {
            panic!("not session.input");
        };
        assert!(i.quiet);
        let plain: Envelope<HubFrame> =
            serde_json::from_str(include_str!("../examples/wire/hub.session.input.json")).unwrap();
        let HubFrame::SessionInput(i) = plain.body else {
            panic!("not session.input");
        };
        assert!(!i.quiet);
        assert!(serde_json::to_value(&i).unwrap().get("quiet").is_none());
    }

    /// SPEC 0.231: `session.stop` carries `quiet` only for the owner's own Stop; a pause's Stop
    /// leaves it out, and a frame without it (an older hub) reads as false.
    #[test]
    fn a_stop_names_whether_it_is_quiet() {
        let quiet: Envelope<HubFrame> =
            serde_json::from_str(include_str!("../examples/wire/hub.session.stop.quiet.json"))
                .unwrap();
        assert!(matches!(
            quiet.body,
            HubFrame::SessionStop { quiet: true, .. }
        ));
        let plain: Envelope<HubFrame> =
            serde_json::from_str(include_str!("../examples/wire/hub.session.stop.json")).unwrap();
        assert!(matches!(
            plain.body,
            HubFrame::SessionStop { quiet: false, .. }
        ));
        assert!(serde_json::to_value(&plain).unwrap()["payload"]
            .get("quiet")
            .is_none());
    }

    #[test]
    fn reply_reuses_id() {
        let req = Envelope::new(
            "f-17",
            HubFrame::SessionStop {
                session_id: Uuid::nil(),
                quiet: false,
            },
        );
        let ack = req.reply(WorkerFrame::Ack(Ack::default()));
        assert_eq!(
            serde_json::to_value(&ack).unwrap(),
            json!({"id": "f-17", "type": "ack", "payload": {}})
        );
    }

    #[test]
    fn acks_answer_their_requests() {
        let input: Envelope<HubFrame> =
            serde_json::from_str(include_str!("../examples/wire/hub.session.input.json")).unwrap();
        let ack: Envelope<WorkerFrame> =
            serde_json::from_str(include_str!("../examples/wire/worker.ack.json")).unwrap();
        let HubFrame::SessionInput(si) = &input.body else {
            panic!("not session.input");
        };
        assert_eq!(ack.id, input.id);
        assert_eq!(
            ack.body,
            WorkerFrame::Ack(Ack {
                event_id: Some(si.event_id),
                seq: None,
                joined: false,
                quiet: false,
                turn_cut: false,
                repository: None,
            })
        );
        // The same input taken into the turn already running (SPEC §17.2).
        let joined: Envelope<WorkerFrame> =
            serde_json::from_str(include_str!("../examples/wire/worker.ack.joined.json")).unwrap();
        assert_eq!(joined.id, input.id);
        assert_eq!(
            joined.body,
            WorkerFrame::Ack(Ack {
                event_id: Some(si.event_id),
                seq: None,
                joined: true,
                quiet: false,
                turn_cut: false,
                repository: None,
            })
        );
        // The same input written into the history on a Stop, without a turn (SPEC §8.1).
        let quiet: Envelope<WorkerFrame> =
            serde_json::from_str(include_str!("../examples/wire/worker.ack.quiet.json")).unwrap();
        assert_eq!(quiet.id, input.id);
        assert_eq!(
            quiet.body,
            WorkerFrame::Ack(Ack {
                event_id: Some(si.event_id),
                seq: None,
                joined: false,
                quiet: true,
                turn_cut: false,
                repository: None,
            })
        );

        let ev: Envelope<WorkerFrame> =
            serde_json::from_str(include_str!("../examples/wire/worker.event.json")).unwrap();
        let ack: Envelope<HubFrame> =
            serde_json::from_str(include_str!("../examples/wire/hub.ack.json")).unwrap();
        let WorkerFrame::Event { event } = &ev.body else {
            panic!("not an event frame");
        };
        assert_eq!(event.seq, None, "seq is assigned by the hub (SPEC §5.2)");
        assert_eq!(ack.id, ev.id);
        let HubFrame::Ack(a) = &ack.body else {
            panic!("not an ack");
        };
        assert_eq!(a.event_id, Some(event.event_id));
        assert!(a.seq.is_some());
    }

    /// SPEC 0.147: a secret or a key in `secret.put` is not in the frame's `Debug`, which a log
    /// line may carry.
    #[test]
    fn a_secret_is_not_in_debug() {
        for src in [
            include_str!("../examples/wire/hub.claude.login_code.json"),
            include_str!("../examples/wire/hub.secret.put.json"),
            include_str!("../examples/wire/hub.secret.put.key.json"),
        ] {
            let f: Envelope<HubFrame> = serde_json::from_str(src).unwrap();
            let shown = format!("{f:?}");
            assert!(
                !shown.contains("horse")
                    && !shown.contains("OPENSSH")
                    && !shown.contains("\"pass\""),
                "{shown}"
            );
            assert!(shown.contains("bytes>"), "{shown}");
            // And it goes on the wire as it came.
            assert_eq!(
                serde_json::to_value(&f).unwrap(),
                serde_json::from_str::<Value>(src).unwrap()
            );
        }
    }

    #[test]
    fn results_answer_their_requests() {
        let pairs = [
            (
                include_str!("../examples/wire/hub.claude.auth.json"),
                include_str!("../examples/wire/worker.result.claude.auth.json"),
            ),
            (
                include_str!("../examples/wire/hub.provider.probe.json"),
                include_str!("../examples/wire/worker.result.provider.probe.json"),
            ),
            (
                include_str!("../examples/wire/hub.session.transcript_size.json"),
                include_str!("../examples/wire/worker.result.transcript_size.json"),
            ),
            (
                include_str!("../examples/wire/hub.session.export.json"),
                include_str!("../examples/wire/worker.result.exported.json"),
            ),
            (
                include_str!("../examples/wire/hub.session.import.json"),
                include_str!("../examples/wire/worker.result.imported.json"),
            ),
            (
                include_str!("../examples/wire/hub.session.drop_transcript.json"),
                include_str!("../examples/wire/worker.result.dropped.json"),
            ),
            (
                include_str!("../examples/wire/hub.claude.login.json"),
                include_str!("../examples/wire/worker.result.claude.login.json"),
            ),
            (
                include_str!("../examples/wire/hub.claude.login_code.json"),
                include_str!("../examples/wire/worker.result.claude.login_done.json"),
            ),
            (
                include_str!("../examples/wire/hub.fs.stat.json"),
                include_str!("../examples/wire/worker.result.fs.stat.json"),
            ),
            (
                include_str!("../examples/wire/hub.fs.list_dirs.json"),
                include_str!("../examples/wire/worker.result.fs.list_dirs.json"),
            ),
            (
                include_str!("../examples/wire/hub.workspace.list_candidates.json"),
                include_str!("../examples/wire/worker.result.candidates.json"),
            ),
            (
                include_str!("../examples/wire/hub.title.request.json"),
                include_str!("../examples/wire/worker.result.title.json"),
            ),
            (
                include_str!("../examples/wire/hub.permissions.inspect.json"),
                include_str!("../examples/wire/worker.result.permissions.inspect.json"),
            ),
            (
                include_str!("../examples/wire/hub.workspace.inspect.json"),
                include_str!("../examples/wire/worker.result.workspace.inspect.json"),
            ),
            (
                include_str!("../examples/wire/hub.workspace.delete.json"),
                include_str!("../examples/wire/worker.result.workspace.delete.json"),
            ),
            (
                include_str!("../examples/wire/hub.secret.put.json"),
                include_str!("../examples/wire/worker.result.secret.json"),
            ),
            (
                include_str!("../examples/wire/hub.secret.put.keygen.json"),
                include_str!("../examples/wire/worker.result.secret.keygen.json"),
            ),
            (
                include_str!("../examples/wire/hub.secret.put.share.json"),
                include_str!("../examples/wire/worker.result.secret.share.json"),
            ),
            (
                include_str!("../examples/wire/hub.workspace.keys.json"),
                include_str!("../examples/wire/worker.result.workspace.keys.json"),
            ),
            (
                include_str!("../examples/wire/hub.workspace.key_delete.json"),
                include_str!("../examples/wire/worker.result.workspace.key_delete.json"),
            ),
            (
                include_str!("../examples/wire/hub.vault.list.json"),
                include_str!("../examples/wire/worker.result.vault.list.json"),
            ),
            (
                include_str!("../examples/wire/hub.session.subagent_history.json"),
                include_str!("../examples/wire/worker.result.subagent_history.json"),
            ),
            (
                include_str!("../examples/wire/hub.session.input_now.json"),
                include_str!("../examples/wire/worker.result.input_now.json"),
            ),
            (
                include_str!("../examples/wire/hub.session.withdraw.json"),
                include_str!("../examples/wire/worker.result.withdrawn.json"),
            ),
            (
                include_str!("../examples/wire/hub.session.mcp_reconnect.json"),
                include_str!("../examples/wire/worker.result.mcp_reconnect.json"),
            ),
        ];
        for (req, res) in pairs {
            let req: Envelope<HubFrame> = serde_json::from_str(req).unwrap();
            let res: Envelope<WorkerFrame> = serde_json::from_str(res).unwrap();
            let (request_id, kind) = match &req.body {
                HubFrame::FsStat(r) => (&r.request_id, 0),
                HubFrame::FsListDirs(r) => (&r.request_id, 1),
                HubFrame::WorkspaceListCandidates(r) => (&r.request_id, 2),
                HubFrame::TitleRequest(r) => (&r.request_id, 3),
                HubFrame::PermissionsInspect(r) => (&r.request_id, 4),
                HubFrame::WorkspaceInspect(r) => (&r.request_id, 5),
                HubFrame::WorkspaceDelete(r) => (&r.request_id, 6),
                HubFrame::SecretPut(r) => (&r.request_id, 7),
                HubFrame::WorkspaceKeys(r) => (&r.request_id, 8),
                HubFrame::WorkspaceKeyDelete(r) => (&r.request_id, 9),
                HubFrame::SessionSubagentHistory(r) => (&r.request_id, 10),
                HubFrame::ClaudeAuth(r) => (&r.request_id, 11),
                HubFrame::ClaudeLogin(r) => (&r.request_id, 12),
                HubFrame::ClaudeLoginCode(r) => (&r.request_id, 13),
                HubFrame::SessionInputNow(r) => (&r.request_id, 14),
                HubFrame::SessionWithdraw(r) => (&r.request_id, 15),
                HubFrame::ProviderProbe(r) => (&r.request_id, 16),
                HubFrame::SessionTranscriptSize(r) => (&r.request_id, 17),
                HubFrame::SessionExport(r) => (&r.request_id, 18),
                HubFrame::SessionImport(r) => (&r.request_id, 19),
                HubFrame::SessionDropTranscript(r) => (&r.request_id, 20),
                HubFrame::VaultList(r) => (&r.request_id, 21),
                HubFrame::SessionMcpReconnect(r) => (&r.request_id, 22),
                other => panic!("not a request: {other:?}"),
            };
            assert_eq!(&req.id, request_id, "request_id is the frame id");
            let WorkerFrame::Result(r) = &res.body else {
                panic!("not a result");
            };
            assert_eq!((&res.id, &r.request_id), (&req.id, &req.id));
            let got = match r.body {
                ResultBody::FsStat(_) => 0,
                ResultBody::FsListDirs(_) => 1,
                ResultBody::Candidates(_) => 2,
                ResultBody::Title(_) => 3,
                ResultBody::Inspect(_) => 4,
                ResultBody::WorkspaceInspect(_) => 5,
                ResultBody::WorkspaceDelete(_) => 6,
                ResultBody::Secret(_) => 7,
                ResultBody::WorkspaceKeys(_) => 8,
                ResultBody::WorkspaceKeyDeleted(_) => 9,
                ResultBody::SubagentHistory(_) => 10,
                ResultBody::ClaudeAuth(_) => 11,
                ResultBody::ClaudeLogin(_) => 12,
                ResultBody::ClaudeLoginDone(_) => 13,
                ResultBody::InputNow(_) => 14,
                ResultBody::InputWithdrawn(_) => 15,
                ResultBody::ProviderProbe(_) => 16,
                ResultBody::TranscriptSize(_) => 17,
                ResultBody::Exported(_) => 18,
                ResultBody::Imported(_) => 19,
                ResultBody::Dropped(_) => 20,
                ResultBody::VaultEntries(_) => 21,
                ResultBody::McpReconnect(_) => 22,
            };
            assert_eq!(got, kind);
        }
        // The roots are asked for with an explicit `null`.
        let roots = serde_json::to_value(HubFrame::FsListDirs(FsListDirs {
            request_id: "h-1".into(),
            path: None,
        }))
        .unwrap();
        assert!(roots["payload"].as_object().unwrap().contains_key("path"));
        assert_eq!(roots["payload"]["path"], Value::Null);
    }

    #[test]
    fn worker_approval_round_trip() {
        let req: Envelope<WorkerFrame> = serde_json::from_str(include_str!(
            "../examples/wire/worker.worker.approval.request.json"
        ))
        .unwrap();
        let res: Envelope<HubFrame> = serde_json::from_str(include_str!(
            "../examples/wire/hub.worker.approval.response.json"
        ))
        .unwrap();
        let WorkerFrame::WorkerApprovalRequest(r) = &req.body else {
            panic!("not worker.approval.request");
        };
        let HubFrame::WorkerApprovalResponse {
            request_id,
            option_id,
        } = &res.body
        else {
            panic!("not worker.approval.response");
        };
        assert_eq!(request_id, &r.request_id);
        assert!([worker_approval::ONCE, worker_approval::DENY].contains(&option_id.as_str()));
        assert_eq!(r.kind, worker_approval::WORKSPACE_USE);
    }

    #[test]
    fn t17_fields_are_optional() {
        // A hub before T17 sends no `system_session_id`. Since SPEC 0.337 the hub still sends
        // `restricted: false` and `owner_is_worker_owner: true` for older workers, and a hub
        // before it sends `requested_by_owner`, which is ignored.
        let ack: Envelope<HubFrame> =
            serde_json::from_str(include_str!("../examples/wire/hub.hello.ack.json")).unwrap();
        assert!(matches!(
            ack.body,
            HubFrame::HelloAck {
                system_session_id: None,
                ..
            }
        ));
        let start: Envelope<HubFrame> =
            serde_json::from_str(include_str!("../examples/wire/hub.session.start.json")).unwrap();
        let HubFrame::SessionStart(mut s) = start.body else {
            panic!("not session.start");
        };
        assert!(s.legacy_owner_is_worker_owner && !s.legacy_restricted);
        let mut v = serde_json::to_value(&s).unwrap();
        assert_eq!(
            (&v["restricted"], &v["owner_is_worker_owner"]),
            (&json!(false), &json!(true))
        );
        v["requested_by_owner"] = json!(true);
        v.as_object_mut().unwrap().remove("restricted");
        v.as_object_mut().unwrap().remove("owner_is_worker_owner");
        s = serde_json::from_value(v).unwrap();
        assert!(!s.legacy_owner_is_worker_owner);
        assert_eq!(serde_json::to_value(Runtime::None).unwrap(), "none");
    }

    /// SPEC 0.354: a trigger's message is a hub run like a schedule's, the start of an armed
    /// session says so, and `hello` names the hub's address; each is absent otherwise.
    #[test]
    fn trigger_fields() {
        let input = |src: &str| -> SessionInput {
            let f: Envelope<HubFrame> = serde_json::from_str(src).unwrap();
            let HubFrame::SessionInput(i) = f.body else {
                panic!("not session.input");
            };
            i
        };
        let run = input(include_str!(
            "../examples/wire/hub.session.input.trigger.json"
        ));
        assert!(run.trigger_id.is_some() && run.is_hub_run() && !run.human);
        assert!(input(include_str!(
            "../examples/wire/hub.session.input.scheduled.json"
        ))
        .is_hub_run());
        assert!(!input(include_str!("../examples/wire/hub.session.input.json")).is_hub_run());
        let start = |src: &str| -> SessionStart {
            let f: Envelope<HubFrame> = serde_json::from_str(src).unwrap();
            let HubFrame::SessionStart(s) = f.body else {
                panic!("not session.start");
            };
            s
        };
        assert!(
            start(include_str!(
                "../examples/wire/hub.session.start.trigger.json"
            ))
            .trigger
        );
        let plain = start(include_str!("../examples/wire/hub.session.start.json"));
        assert!(!plain.trigger);
        assert!(serde_json::to_value(&plain)
            .unwrap()
            .get("trigger")
            .is_none());
        let hello: Envelope<WorkerFrame> =
            serde_json::from_str(include_str!("../examples/wire/worker.hello.json")).unwrap();
        let WorkerFrame::Hello(h) = hello.body else {
            panic!("not hello");
        };
        assert_eq!(h.hub_url.as_deref(), Some("https://hub.example.net"));
        let older: Envelope<WorkerFrame> =
            serde_json::from_str(include_str!("../examples/wire/worker.hello.machine.json"))
                .unwrap();
        assert!(matches!(
            older.body,
            WorkerFrame::Hello(Hello { hub_url: None, .. })
        ));
    }

    /// `session.model` says `null` for the runtime's default.
    #[test]
    fn session_model_says_null_for_the_default() {
        let f: Envelope<HubFrame> = serde_json::from_str(include_str!(
            "../examples/wire/hub.session.model.default.json"
        ))
        .unwrap();
        assert!(matches!(f.body, HubFrame::SessionModel { model: None, .. }));
    }

    /// SPEC 0.129: `allow_all` is a mode on the wire, the highest one.
    #[test]
    fn allow_all_is_the_highest_mode() {
        use PermissionMode::{AllowAll, Ask, Auto};
        for m in [Ask, Auto, AllowAll] {
            assert_eq!(PermissionMode::parse(m.as_str()), Some(m));
            assert_eq!(serde_json::to_value(m).unwrap(), json!(m.as_str()));
        }
        assert_eq!(AllowAll.as_str(), "allow_all");
        assert_eq!(
            serde_json::from_value::<PermissionMode>(json!("allow_all")).unwrap(),
            AllowAll
        );
        assert!(Ask < Auto && Auto < AllowAll);
        assert_eq!(AllowAll.min(Auto), Auto);
        assert_eq!(Auto.min(Ask), Ask);
    }

    /// SPEC 0.363: `restart_turn` of `session.permission_mode` is on the wire only when set.
    #[test]
    fn restart_turn_of_a_permission_mode_switch_round_trips() {
        let f: Envelope<HubFrame> = serde_json::from_str(include_str!(
            "../examples/wire/hub.session.permission_mode.restart_turn.json"
        ))
        .unwrap();
        let HubFrame::SessionPermissionMode {
            permission_mode,
            restart_turn,
            ..
        } = &f.body
        else {
            panic!("not session.permission_mode");
        };
        assert_eq!(
            (*permission_mode, *restart_turn),
            (PermissionMode::Auto, true)
        );
        assert_eq!(
            serde_json::to_value(&f).unwrap()["payload"]["restart_turn"],
            json!(true)
        );
    }

    /// SPEC 0.363: `turn_cut` of an `ack` is on the wire only when set.
    #[test]
    fn turn_cut_of_an_ack_round_trips() {
        let f: Envelope<WorkerFrame> =
            serde_json::from_str(include_str!("../examples/wire/worker.ack.turn_cut.json"))
                .unwrap();
        assert_eq!(
            f.body,
            WorkerFrame::Ack(Ack {
                turn_cut: true,
                ..Ack::default()
            })
        );
        assert_eq!(
            serde_json::to_value(&f).unwrap()["payload"],
            json!({"turn_cut": true})
        );
        let plain = serde_json::to_value(Ack::default()).unwrap();
        assert!(plain.get("turn_cut").is_none());
    }

    /// `repository` of an `ack` is on the wire only when the folder has one.
    #[test]
    fn repository_of_an_ack_round_trips() {
        let f: Envelope<WorkerFrame> =
            serde_json::from_str(include_str!("../examples/wire/worker.ack.repository.json"))
                .unwrap();
        assert_eq!(
            f.body,
            WorkerFrame::Ack(Ack {
                repository: Some("https://github.com/DrZlo13/hqc".into()),
                ..Ack::default()
            })
        );
        assert_eq!(
            serde_json::to_value(&f).unwrap()["payload"],
            json!({"repository": "https://github.com/DrZlo13/hqc"})
        );
        let plain = serde_json::to_value(Ack::default()).unwrap();
        assert!(plain.get("repository").is_none());
    }

    /// SPEC 0.300: the approver flag of `session.start` and `session.permission_mode` and the
    /// approval of `session.input` are on the wire only when set.
    #[test]
    fn the_approver_fields_are_on_the_wire_only_when_set() {
        let f: Envelope<HubFrame> = serde_json::from_str(include_str!(
            "../examples/wire/hub.session.permission_mode.approver.json"
        ))
        .unwrap();
        let HubFrame::SessionPermissionMode {
            permission_mode,
            approver,
            ..
        } = f.body
        else {
            panic!("not session.permission_mode");
        };
        assert_eq!((permission_mode, approver), (PermissionMode::Ask, true));
        let plain: Envelope<HubFrame> = serde_json::from_str(include_str!(
            "../examples/wire/hub.session.permission_mode.json"
        ))
        .unwrap();
        let HubFrame::SessionPermissionMode { approver, .. } = &plain.body else {
            panic!("not session.permission_mode");
        };
        assert!(!approver);
        assert!(serde_json::to_value(&plain).unwrap()["payload"]
            .get("approver")
            .is_none());
        assert!(serde_json::to_value(&plain).unwrap()["payload"]
            .get("restart_turn")
            .is_none());

        let start: Envelope<HubFrame> =
            serde_json::from_str(include_str!("../examples/wire/hub.session.start.json")).unwrap();
        let HubFrame::SessionStart(mut s) = start.body else {
            panic!("not session.start");
        };
        assert!(!s.approver);
        assert!(serde_json::to_value(&s).unwrap().get("approver").is_none());
        s.approver = true;
        assert_eq!(serde_json::to_value(&s).unwrap()["approver"], true);
        assert!(!s.decider);
        assert!(serde_json::to_value(&s).unwrap().get("decider").is_none());
        s.decider = true;
        assert_eq!(serde_json::to_value(&s).unwrap()["decider"], true);

        let input: SessionInput = serde_json::from_value(json!({
            "session_id": Uuid::nil(), "event_id": Uuid::nil(), "text": "t",
            "approval": {"request_id": "req-2"}
        }))
        .unwrap();
        assert_eq!(input.approval.as_ref().unwrap().request_id, "req-2");
        let mut plain = input.clone();
        plain.approval = None;
        assert!(serde_json::to_value(&plain)
            .unwrap()
            .get("approval")
            .is_none());
        assert_eq!(
            serde_json::to_value(&input).unwrap()["approval"],
            json!({"request_id": "req-2"})
        );

        let resp: Envelope<HubFrame> = serde_json::from_str(include_str!(
            "../examples/wire/hub.approval.response.approver.json"
        ))
        .unwrap();
        let HubFrame::ApprovalResponse { approver, .. } = &resp.body else {
            panic!("not approval.response");
        };
        assert_eq!(approver.as_deref(), Some("ops/approver"));
    }

    /// T30: a call and its answer share the frame `id` and `request_id`; an error has the one
    /// shape `{code, message}`; the call names a tool of the list.
    #[test]
    fn mcp_call_and_result() {
        let call: Envelope<WorkerFrame> =
            serde_json::from_str(include_str!("../examples/wire/worker.mcp.call.json")).unwrap();
        let WorkerFrame::McpCall(c) = &call.body else {
            panic!("not mcp.call");
        };
        assert!(crate::mcp::TOOLS.iter().any(|t| t.name == c.tool));
        assert!(c.request_id.parse::<Uuid>().is_ok());
        for (src, ok) in [
            (include_str!("../examples/wire/hub.mcp.result.json"), true),
            (
                include_str!("../examples/wire/hub.mcp.result.error.json"),
                false,
            ),
        ] {
            let res: Envelope<HubFrame> = serde_json::from_str(src).unwrap();
            let HubFrame::McpResult(r) = res.body else {
                panic!("not mcp.result");
            };
            assert_eq!((&res.id, &r.request_id), (&call.id, &c.request_id));
            assert_eq!(r.outcome().is_ok(), ok);
        }
        let neither = McpResult {
            request_id: "x".into(),
            result: None,
            error: None,
        };
        assert_eq!(
            neither.outcome().unwrap_err().code,
            crate::mcp::error_code::INTERNAL
        );
        let cancel: Envelope<WorkerFrame> =
            serde_json::from_str(include_str!("../examples/wire/worker.mcp.cancel.json")).unwrap();
        let WorkerFrame::McpCancel(x) = cancel.body else {
            panic!("not mcp.cancel");
        };
        assert!(crate::mcp::cancel_reason::ALL.contains(&x.reason.as_str()));
    }

    #[test]
    fn null_seq_reads_as_absent() {
        let a: Ack = serde_json::from_value(json!({"event_id": Uuid::nil(), "seq": null})).unwrap();
        assert_eq!(a.seq, None);
    }

    /// `held_by` (T20): absent (no registry data), `null` (nobody) and a holder are three
    /// different things, and a frame of an older worker still parses.
    #[test]
    fn held_by_is_absent_null_or_a_holder() {
        let old: Envelope<WorkerFrame> =
            serde_json::from_str(include_str!("../examples/wire/worker.session.state.json"))
                .unwrap();
        let held: Envelope<WorkerFrame> = serde_json::from_str(include_str!(
            "../examples/wire/worker.session.state.held.json"
        ))
        .unwrap();
        let gone: Envelope<WorkerFrame> = serde_json::from_str(include_str!(
            "../examples/wire/worker.session.state.released.json"
        ))
        .unwrap();
        let of = |f: &Envelope<WorkerFrame>| match &f.body {
            WorkerFrame::SessionState { held_by, .. } => held_by.clone(),
            other => panic!("not session.state: {other:?}"),
        };
        assert_eq!(of(&old), None);
        assert_eq!(of(&gone), Some(None));
        // `commands` (T27): additive, absent in older frames.
        let commands = |f: &Envelope<WorkerFrame>| match &f.body {
            WorkerFrame::SessionState { commands, .. } => commands.clone(),
            other => panic!("not session.state: {other:?}"),
        };
        assert_eq!(commands(&old).unwrap()[0], "compact");
        assert_eq!(commands(&held), None);
        // `command_info` (SPEC 0.162): additive too, the same commands with what the runtime
        // says of each.
        let info = |f: &Envelope<WorkerFrame>| match &f.body {
            WorkerFrame::SessionState { command_info, .. } => command_info.clone(),
            other => panic!("not session.state: {other:?}"),
        };
        let listed = info(&old).unwrap();
        assert_eq!(
            listed[0].argument_hint.as_deref(),
            Some("<optional custom summarization instructions>")
        );
        assert_eq!(
            listed[3],
            SlashCommand {
                name: "code-review".into(),
                description: None,
                argument_hint: None
            }
        );
        assert_eq!(info(&held), None);
        // `subagents` (SPEC 0.68): absent is 0.
        let subagents = |f: &Envelope<WorkerFrame>| match &f.body {
            WorkerFrame::SessionState { subagents, .. } => *subagents,
            other => panic!("not session.state: {other:?}"),
        };
        assert_eq!(subagents(&old), 2);
        assert_eq!(subagents(&held), 0);
        // `background_tasks` (SPEC 0.104): absent is 0.
        let background_tasks = |f: &Envelope<WorkerFrame>| match &f.body {
            WorkerFrame::SessionState {
                background_tasks, ..
            } => *background_tasks,
            other => panic!("not session.state: {other:?}"),
        };
        assert_eq!(background_tasks(&old), 1);
        assert_eq!(background_tasks(&held), 0);
        // `background_quiet` (SPEC 0.374): absent is false.
        let background_quiet = |f: &Envelope<WorkerFrame>| match &f.body {
            WorkerFrame::SessionState {
                background_quiet, ..
            } => *background_quiet,
            other => panic!("not session.state: {other:?}"),
        };
        assert!(background_quiet(&old));
        assert!(!background_quiet(&held));
        // `activity` (SPEC 0.179): absent is none.
        let activity = |f: &Envelope<WorkerFrame>| match &f.body {
            WorkerFrame::SessionState { activity, .. } => activity.clone(),
            other => panic!("not session.state: {other:?}"),
        };
        assert_eq!(
            activity(&old),
            Some(Activity::Retrying(crate::event::ApiRetry {
                attempt: 3,
                max_retries: 10,
                retry_delay_ms: 8000,
                error_status: Some(529),
                resets_at: None,
            }))
        );
        assert_eq!(activity(&held), None);
        // `agent_cwd` (SPEC 0.267): absent is the work directory.
        let agent_cwd = |f: &Envelope<WorkerFrame>| match &f.body {
            WorkerFrame::SessionState { agent_cwd, .. } => agent_cwd.clone(),
            other => panic!("not session.state: {other:?}"),
        };
        assert_eq!(agent_cwd(&held), None);
        assert_eq!(
            of(&held),
            Some(Some(HeldBy {
                entrypoint: "claude-vscode".into(),
                status: "idle".into()
            }))
        );
        let m: Envelope<WorkerFrame> =
            serde_json::from_str(include_str!("../examples/wire/worker.mirror.event.json"))
                .unwrap();
        let WorkerFrame::MirrorEvent(m) = m.body else {
            panic!("not mirror.event");
        };
        assert_eq!(m.held_by, None);
        let f: Envelope<WorkerFrame> = serde_json::from_str(include_str!(
            "../examples/wire/worker.mirror.event.forked.json"
        ))
        .unwrap();
        let WorkerFrame::MirrorEvent(f) = f.body else {
            panic!("not mirror.event");
        };
        let crate::event::EventKind::System { code, fork, .. } = &f.event.kind else {
            panic!("not system");
        };
        assert_eq!(code, crate::event::SESSION_FORKED);
        assert_eq!(fork.as_ref().unwrap().orphaned_turns, 1);
    }

    #[test]
    fn session_start_file_limits() {
        let start: Envelope<HubFrame> =
            serde_json::from_str(include_str!("../examples/wire/hub.session.start.json")).unwrap();
        let HubFrame::SessionStart(mut s) = start.body else {
            panic!("not session.start");
        };
        // A hub that sends none of the fields: the defaults.
        assert_eq!(
            FileLimits::of(&s),
            FileLimits {
                max_artifact_bytes: 100_000_000,
                max_input_bytes: 500_000_000,
                publish_max_files: 10_000,
                publish_max_unpacked_bytes: 500 * 1024 * 1024,
            }
        );
        let keys = [
            "max_artifact_bytes",
            "max_input_bytes",
            "publish_max_files",
            "publish_max_unpacked_bytes",
        ];
        let v = serde_json::to_value(&s).unwrap();
        assert!(keys.iter().all(|k| v.get(k).is_none()), "absent, not null");
        // One that sends them, off ones (the type's largest value) included.
        s.max_artifact_bytes = Some(5);
        s.max_input_bytes = Some(u64::MAX);
        s.publish_max_files = Some(7);
        s.publish_max_unpacked_bytes = Some(9);
        let back: SessionStart = serde_json::from_value(serde_json::to_value(&s).unwrap()).unwrap();
        assert_eq!(
            FileLimits::of(&back),
            FileLimits {
                max_artifact_bytes: 5,
                max_input_bytes: u64::MAX,
                publish_max_files: 7,
                publish_max_unpacked_bytes: 9,
            }
        );
        s.publish_max_files = Some(u64::MAX);
        assert_eq!(FileLimits::of(&s).publish_max_files, usize::MAX);
    }
}
