//! Runtime adapter interface (SPEC §8): `start`, `input`, `stop`, `kill`, `resume`,
//! `answer_approval`, `answer_clarify` plus a stream of [`AdapterEvent`]s.
//!
//! One adapter instance per session, created by an [`AdapterFactory`] and driven by the
//! session task of the supervisor. The input queue is the supervisor's job, not the
//! adapter's (SPEC §17.2): `input` is only called when no turn is running, `inject_with`
//! only while one runs and [`Adapter::can_inject`] holds. `steer?` is not here yet:
//! iteration 1 has no `session.steer` frame.

use std::collections::BTreeMap;

use async_trait::async_trait;
use hqc_proto::event::{Author, ClarifyAction, ClarifyAnswer, Event, EventKind};
use hqc_proto::frame::{PermissionMode, Runtime, SessionInput};
use tokio::sync::mpsc;
use uuid::Uuid;

use crate::config::{Config, StartSpec};
use crate::inbox::InboxFile;

pub mod acp;
pub mod claude_code;
pub mod codex;
pub mod fake;
pub mod jsonrpc;

use acp::AcpAdapters;
use claude_code::ClaudeCodeAdapters;
use codex::CodexAdapters;

/// What an adapter reports to the supervisor.
// Almost every value is an `Event`; boxing it would only add an allocation.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq)]
pub enum AdapterEvent {
    /// An event for the hub. Everything except `agent.delta` goes through the outbox.
    Event(Event),
    /// A `tool.result` with files of the result to upload first (Claude Code, SPEC §8.1): the
    /// supervisor uploads them as artifacts of the session, names them in `artifact_id` and
    /// `artifact_ids`, then sends the event as [`AdapterEvent::Event`]; a failed upload leaves
    /// its field out.
    ToolResult { event: Event, files: ResultFiles },
    /// The runtime has taken the input `event_id` (Claude Code: the `--replay-user-messages`
    /// echo; ACP: `session/prompt` sent). Only now does the hub get `ack {event_id}`
    /// (SPEC §5.2). `joined`: the runtime took it into a turn already running, not one of its
    /// own (Claude Code: written into the running turn and not carried past it, or written as a
    /// turn of its own while the CLI ran one it started by itself, and taken during that one).
    InputAccepted { event_id: Uuid, joined: bool },
    /// The turn started by the last `input` is over (final answer, error or `stop`); the
    /// next queued input may go. `carried`: inputs written during the turn that it did not
    /// take and that the runtime runs next by itself (Claude Code), in the order written.
    /// `dropped`: inputs written that the runtime will not take (Claude Code: `cancelled`).
    /// An input written into the turn and named in neither is still on its way.
    TurnEnded {
        carried: Vec<Uuid>,
        dropped: Vec<Uuid>,
    },
    /// A turn the runtime ran by itself ([`Adapter::runs_own_turn`]) is over, and no input of
    /// ours went into it (ACP: the agent went quiet after a turn it began with no
    /// `session/prompt` open, SPEC §8.2). The turn of ours, if one was handed meanwhile, goes
    /// on; what waited for the end may go.
    OwnTurnEnded,
    /// The runtime took the inputs written with [`Adapter::input_quiet_with`] into the agent's
    /// history, without a turn (Claude Code: the `result` with `num_turns: 0` that lists them
    /// in `user_message_uuids`, also when it took several at once), each once, in the order the
    /// runtime lists them. The hub gets `ack {quiet}` for each (SPEC §5.2, 0.231).
    QuietTaken { event_ids: Vec<Uuid> },
    /// The runtime dropped a quiet line it had not taken (Claude Code: `command_lifecycle`
    /// `cancelled`: on 2.1.312 the CLI answers that for a line it failed to process): the input
    /// is not in the agent's history, and the worker writes it again at once.
    QuietCancelled { event_id: Uuid },
    /// How many subagents the runtime runs now (Claude Code: `system/task_started` with
    /// `task_type: local_agent` until the task ends, and while a background task the CLI
    /// lists belongs to it); sent as `session.state.subagents`. Reported when it changes.
    Subagents(u32),
    /// The subagents of [`AdapterEvent::Subagents`] one by one, in the order they started
    /// (Claude Code: the title of each from its `system/task_started`, what it does now from
    /// its latest `system/task_progress`), then the agent's background shell commands (SPEC
    /// §8.1); sent as `subagents.live`, transport only (SPEC §4). Reported when the list or a
    /// title changes and on every progress of one of them.
    LiveSubagents(Vec<hqc_proto::event::LiveSubagent>),
    /// How many background tasks the runtime lists now, its subagents' included (Claude Code:
    /// the `tasks` of `system/background_tasks_changed` without `ambient: true`, SPEC §8.1);
    /// sent as `session.state.background_tasks`. The agent is not idle while it is above 0
    /// (SPEC §17.3), and a move tells the agent how many it stopped (SPEC §5.3). Reported when
    /// it changes.
    BackgroundTasks(u32),
    /// Every subagent and background task of [`AdapterEvent::Subagents`] and
    /// [`AdapterEvent::BackgroundTasks`] has its long-run notes off, and there is one (Claude
    /// Code: the owner's switch of each row, SPEC §8.1); sent as
    /// `session.state.background_quiet`. Reported when it changes. A runtime without such notes
    /// never sends it.
    BackgroundQuiet(bool),
    /// The output tokens per second the agent and its subagents spent over the last 20 s
    /// (Claude Code: the main agent's response while it streams, made exact by its
    /// `message_delta`; a subagent's response when its transcript line is written), every 2 s
    /// while a turn or a subagent runs, 0 once neither does; sent as `tokens.rate`, transport
    /// only (SPEC §4). Reported when it changes.
    TokenRate(u32),
    /// The calls of the agent itself the runtime runs in the foreground and can move to the
    /// background ([`Adapter::background`]), by `call_id` (Claude Code: the Bash calls and
    /// subagents of `system/task_started` with `is_backgrounded: false`, SPEC §8.1); sent as
    /// `session.state.foreground_calls`. Reported when they change.
    ForegroundCalls(Vec<String>),
    /// What the agent waits on now that its output does not show, `None` once it does not
    /// (Claude Code: `system/api_retry`, `system/status`, `system/thinking_tokens`, the main
    /// agent's `stream_event`, SPEC §8.1); sent as `session.state.activity`. Reported when it
    /// changes.
    Activity(Option<hqc_proto::frame::Activity>),
    /// A long call of the agent is still running, or a request still waits to be retried (Claude
    /// Code: `tool_progress` with `heartbeat: true` and `system/api_retry`, each every 30 s);
    /// `tokens.rate` goes again, which keeps the hub's turn watchdog off a silent call or wait
    /// (SPEC §17.3).
    Heartbeat,
    /// The runtime refused a model switch and kept this model (Claude Code: the `error`
    /// answer to `set_model`, its `model`): the session's model from now on.
    ModelKept(String),
    /// The usage limits of the account the runtime runs on (Claude Code: `rate_limit_event`,
    /// SPEC §8.1; Codex: `account/rateLimits/updated`, with `runtime: codex`, SPEC §8.6); sent
    /// as `worker.limits`, the account being the worker's.
    Limits(hqc_proto::frame::Limits),
    /// The file a background task that ended wrote its output to (Claude Code: `output_file`
    /// of its `task_notification`, SPEC §8.1), right after its `system task_notification`: the
    /// worker uploads it as an `attachment` of the session.
    TaskOutput(std::path::PathBuf),
    /// A subagent reported 30 minutes ago, and background commands it started still run
    /// (Claude Code: tasks of the `background_tasks_changed` list whose `parent_task_id` it is,
    /// SPEC §8.1): `subagent` is its task, `ended_s` the seconds since its report, `commands`
    /// those commands. Sent once per report as `session.subagent_leftovers`; the hub tells the
    /// agent.
    SubagentLeftovers {
        subagent: String,
        ended_s: u64,
        commands: Vec<hqc_proto::frame::LeftoverCommand>,
    },
    /// Background commands or subagents of the agent have each run through another
    /// `long_run_note` (Claude Code: its rows of `subagents.live`, SPEC §8.1). Sent as
    /// `session.long_runs`; the hub tells the agent.
    LongRuns {
        tasks: Vec<hqc_proto::frame::LongRun>,
    },
    /// The runtime answered side question `event_id` ([`Adapter::side_question`]): its text, or
    /// in `error` why there is none (the runtime's error or notice, a null answer). Sent as the
    /// stored `side.answer`.
    SideAnswer {
        event_id: Uuid,
        text: Option<String>,
        error: Option<String>,
    },
    /// The runtime answered the reconnect of an MCP server asked for the hub's request
    /// `request_id` ([`Adapter::mcp_reconnect`]): connected, or in `error` the runtime's reason
    /// why not.
    McpReconnected {
        request_id: String,
        error: Option<String>,
    },
    /// The runtime reported its own session id (ACP), or the session goes on under another
    /// one (Claude Code: after `/clear`, the new transcript, SPEC §8.1); sent in
    /// `session.state`, and later starts continue it.
    RuntimeSessionId(String),
    /// The runtime named the session (Claude Code: a title a person gave, `/rename`, from
    /// `system/session_title_changed` at once; the transcript's title, the CLI's own included,
    /// read every 2 s of the first model turn of a new session (`Launch::New`) or after
    /// `/clear` while this process has sent no title, and at the end of each turn, SPEC §8.1);
    /// sent as `session.state.title`. Reported when it changes.
    Title(String),
    /// The absolute directory the runtime's process works in now (Claude Code: the `cwd` of
    /// the transcript's last record, read at the end of each turn, SPEC §8.1); sent as
    /// `session.state.agent_cwd` while it is not the session's work directory.
    Cwd(String),
    /// The runtime's slash commands, without `/`, with what it says of each (Claude Code: the
    /// answer to `initialize`, `system/commands_changed`, `system/init`, SPEC §8.1); sent as
    /// `session.state.commands` and `command_info`. Reported when the list changes.
    Commands(Vec<hqc_proto::frame::SlashCommand>),
    /// When the wakeup the agent armed for itself is due (Claude Code: the result of its
    /// `ScheduleWakeup` call), `None` once it fired or was stopped: until then idle unload
    /// waits for it (SPEC §17.3). Reported when it changes.
    Wakeup(Option<chrono::DateTime<chrono::Utc>>),
    /// The permission mode the runtime runs in (T38, Claude Code: `permissionMode` of
    /// `system/init` and `system/status`); sent as `session.state.permission_mode`.
    /// Reported when it changes.
    PermissionMode(PermissionMode),
    /// The choices the agent offers for its model and its thinking level, the current ones
    /// marked (ACP: its select config options of category `model` and `thought_level`, from
    /// the session's setup, `config_option_update` and the answers to
    /// `session/set_config_option`, SPEC §8.2); sent as `session.state.agent_options`.
    /// Reported when they change.
    AgentOptions(Vec<hqc_proto::frame::AgentOption>),
    /// The tools the runtime lists for the agent (Claude Code: `tools` of every `system
    /// init`), which the supervisor checks for a decider (SPEC 0.336).
    Tools(Vec<String>),
    /// The process ended by itself. Not required after `kill`. The adapter keeps nothing of
    /// that process: the next `start`/`resume` starts a new one.
    Exited { error: Option<String> },
}

/// The error of an `input` whose agent process is gone (its connection ended): the input was
/// not delivered, and an [`AdapterEvent::Exited`] follows, after which the supervisor starts
/// the agent again and hands the input to it.
#[derive(Debug)]
pub struct AgentGone(pub String);

impl std::fmt::Display for AgentGone {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the agent's process is gone: {}", self.0)
    }
}

impl std::error::Error for AgentGone {}

/// What a tool result carries beyond its `result_preview` ([`AdapterEvent::ToolResult`]).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ResultFiles {
    /// The whole text of a result longer than its preview, at most its first
    /// [`FULL_RESULT_LIMIT`] bytes: a `text` artifact, `artifact_id`.
    pub text: Option<String>,
    /// The result's images in order: `image` artifacts, `artifact_ids`.
    pub images: Vec<ResultImage>,
}

/// An image block of a tool result.
#[derive(Debug, Clone, PartialEq)]
pub struct ResultImage {
    pub media_type: String,
    pub data: Vec<u8>,
}

/// The most of a result's text uploaded: what "Open" of a text shows in the client (2 MiB).
pub const FULL_RESULT_LIMIT: usize = 2 * 1024 * 1024;

pub type EventSink = mpsc::Sender<AdapterEvent>;

/// A new event with a fresh `event_id` and the current time; `seq` is the hub's.
pub fn new_event(session_id: Uuid, author: Author, kind: EventKind) -> Event {
    Event {
        session_id,
        event_id: Uuid::now_v7(),
        seq: None,
        ts: chrono::Utc::now(),
        author,
        kind,
        chain: None,
        client_op_id: None,
        delivery: None,
        delivered_at: None,
        reply_delivered_at: None,
    }
}

/// Errors are reported to the hub: `start`/`resume` as `agent_start_failed` (retryable),
/// the rest as `internal`.
/// See [`Adapter::on_spawn`].
pub type SpawnHook = std::sync::Arc<dyn Fn(u32) + Send + Sync>;

#[async_trait]
pub trait Adapter: Send {
    /// Spawn the runtime for a new session (`session.start` with `mode: new`, SPEC §5.3).
    async fn start(&mut self, spec: &StartSpec) -> anyhow::Result<()>;
    /// Spawn the runtime again for a session that ran before (`mode: resume`, or after
    /// `kill`, idle timeout or a crash in this process), continuing `spec.runtime_session_id`.
    async fn resume(&mut self, spec: &StartSpec) -> anyhow::Result<()>;
    /// Hand one input to the runtime. Returns once written; acceptance comes later as
    /// [`AdapterEvent::InputAccepted`].
    async fn input(&mut self, input: &SessionInput) -> anyhow::Result<()>;
    /// [`Adapter::input`] with the artifacts of the input already in `.hqc/inbox` (SPEC
    /// §12); `input.text` carries their paths. Runtimes that take images natively override
    /// this to attach `files` of kind image as well.
    async fn input_with(
        &mut self,
        input: &SessionInput,
        files: &[InboxFile],
    ) -> anyhow::Result<()> {
        let _ = files;
        self.input(input).await
    }
    /// Writes `input` into the agent's history without starting a turn (SPEC 0.231; Claude
    /// Code: a line with `shouldQuery: false`), for an input that waited when the owner pressed
    /// Stop: the agent knows it next time and does not act on it now. Called with no turn of
    /// ours running (one the runtime started by itself may run: Claude Code takes the line
    /// after it, see `priority: "later"`), and no [`Adapter::input_with`] before the runtime has
    /// taken the last one; the runtime's word is [`AdapterEvent::QuietTaken`], not
    /// [`AdapterEvent::InputAccepted`].
    async fn input_quiet_with(
        &mut self,
        input: &SessionInput,
        files: &[InboxFile],
    ) -> anyhow::Result<()> {
        let _ = (input, files);
        anyhow::bail!("this runtime cannot take input without a turn")
    }
    /// Whether an input that may join (a person's input or a `send` of another session, SPEC
    /// §17.2) can go into the running turn now (Claude Code: a turn runs and nothing is open
    /// but questions of the main agent, which the owner's message answers). By default never:
    /// input waits for the end of the turn.
    fn can_inject(&self) -> bool {
        false
    }
    /// Whether [`Adapter::inject_now_with`] can write input now. By default as
    /// [`Adapter::can_inject`]; Claude Code takes none at once while a question is open.
    fn can_inject_now(&self) -> bool {
        self.can_inject()
    }
    /// Whether the runtime runs a turn it started by itself, with no input of ours (Claude
    /// Code: from `system/init` after a background task's end until its `result`, which ends
    /// it with [`AdapterEvent::TurnEnded`]); a move (SPEC §5.3) and `idle_timeout` (SPEC
    /// §17.3) wait for it. By default never.
    fn runs_own_turn(&self) -> bool {
        false
    }
    /// Whether input handed with [`Adapter::input_with`] while the runtime runs a turn of its
    /// own goes into that turn (Claude Code: the CLI takes the line into it or runs it next by
    /// itself). False: the input waits until that turn is over ([`AdapterEvent::OwnTurnEnded`];
    /// ACP without `steer`, or with a permission request open). By default true.
    fn own_turn_takes_input(&self) -> bool {
        true
    }
    /// Writes input into the running turn, as [`Adapter::input_with`] does at its start; the
    /// runtime takes it at its next step, or runs it next by itself (see
    /// [`AdapterEvent::TurnEnded`]). `Ok(false)`: nothing written, [`Adapter::can_inject`] no
    /// longer holds (the turn ended meanwhile).
    async fn inject_with(
        &mut self,
        input: &SessionInput,
        files: &[InboxFile],
    ) -> anyhow::Result<bool> {
        let _ = (input, files);
        anyhow::bail!("this runtime cannot take input during a turn")
    }
    /// [`Adapter::inject_with`] for input that must not wait for the call the agent is in
    /// (SPEC 0.219; Claude Code: `priority: "now"`, which moves the running Bash, MCP call or
    /// subagent to the background and takes the line into the same turn at once). `Ok(false)`:
    /// nothing written, [`Adapter::can_inject_now`] no longer holds.
    async fn inject_now_with(
        &mut self,
        input: &SessionInput,
        files: &[InboxFile],
    ) -> anyhow::Result<bool> {
        let _ = (input, files);
        anyhow::bail!("this runtime cannot take input during a turn at once")
    }
    /// Takes input `event_id`, written to the runtime and not taken yet, back (SPEC 0.219;
    /// Claude Code: `cancel_async_message`): `Ok(true)` the runtime dropped it, never to see
    /// it, and sends no [`AdapterEvent::InputAccepted`] for it; `Ok(false)` it has taken it, or
    /// does not hold it.
    async fn withdraw_input(&mut self, event_id: Uuid) -> anyhow::Result<bool> {
        let _ = event_id;
        anyhow::bail!("this runtime cannot take input back")
    }
    /// Abort the current turn; the process stays.
    async fn stop(&mut self) -> anyhow::Result<()>;
    /// [`Adapter::stop`] for the owner's own Stop of a turn that runs (SPEC 0.231): the inputs
    /// written that the runtime has not taken are cancelled first (Claude Code:
    /// `cancel_async_message`), so they come out as `dropped` of the turn's end, to be written
    /// into the agent's history. By default a plain stop.
    async fn stop_quiet(&mut self) -> anyhow::Result<()> {
        self.stop().await
    }
    /// Terminate the process. Returns when it is gone.
    async fn kill(&mut self) -> anyhow::Result<()>;
    /// Ends the process of a session with nothing running, letting it exit by itself where
    /// the runtime can (Claude Code: its stdin is closed, so that it can report what it could
    /// not write); a process that works (a turn, the runtime's own included, a subagent or a
    /// background task) ends as with [`Adapter::kill`], which is also the default. Returns
    /// when it is gone.
    async fn close(&mut self) -> anyhow::Result<()> {
        self.kill().await
    }
    /// The runtime's process while it runs: its MCP server must descend from it (SPEC §7.2).
    /// `None`: no process is known, and the session's MCP server is refused.
    fn pid(&self) -> Option<u32> {
        None
    }
    /// `hook` gets the runtime's process as soon as it runs, before [`Adapter::start`] or
    /// [`Adapter::resume`] return: an agent that waits for its MCP servers while it sets the
    /// session up (an ACP agent preloads them in `session/load`) needs the daemon to know its
    /// process by then (SPEC §7.2). By default the hook is not called: the daemon learns the
    /// process from [`Adapter::pid`] when the start returns.
    fn on_spawn(&mut self, hook: SpawnHook) {
        let _ = hook;
    }
    /// The secrets folder and ssh-agent of the process while it runs (SPEC 0.147); `None`:
    /// no process runs, or the session may not have secrets.
    fn secrets(&self) -> Option<std::sync::Arc<crate::secrets::ProcessSecrets>> {
        None
    }
    /// Switch the running process to `mode` (T38); with no process, nothing to do: the next
    /// start takes the mode from its [`StartSpec`]. The runtime confirms with
    /// [`AdapterEvent::PermissionMode`].
    async fn set_permission_mode(&mut self, mode: PermissionMode) -> anyhow::Result<()> {
        let _ = mode;
        anyhow::bail!("this runtime cannot switch its permission mode while it runs")
    }
    /// Whether the turn that runs is in another mode than `mode`, and the runtime applies a
    /// mode only from its next turn, so a switch to `mode` during the turn needs the turn
    /// stopped and run again. By default never: the runtime applies a mode during a turn
    /// (Claude Code), or refuses a switch and is started again with it.
    fn turn_keeps_mode(&self, mode: PermissionMode) -> bool {
        let _ = mode;
        false
    }
    /// Switch the running process to `model`, mid-turn too; with no process, nothing to do:
    /// the next start takes the model from its [`StartSpec`].
    async fn set_model(&mut self, model: &str) -> anyhow::Result<()> {
        let _ = model;
        anyhow::bail!("this runtime cannot switch its model while it runs")
    }
    /// Set the running process's setting `category` (other than the model; ACP:
    /// `thought_level`) to `value`; with no process, nothing to do: the next start takes it from
    /// its [`StartSpec`].
    async fn set_agent_config(&mut self, category: &str, value: &str) -> anyhow::Result<()> {
        let _ = (category, value);
        anyhow::bail!("this runtime has no setting {category}")
    }
    /// Move the running call `call_id`, one of [`AdapterEvent::ForegroundCalls`], to the
    /// background; the agent goes on. With no process, nothing to do. What the runtime answers
    /// is only logged.
    async fn background(&mut self, call_id: &str) -> anyhow::Result<()> {
        let _ = call_id;
        anyhow::bail!("this runtime cannot move a call to the background")
    }
    /// Ask the running process to reconnect MCP server `server`, a running turn left going;
    /// the answer comes as [`AdapterEvent::McpReconnected`] with `request_id`. With no
    /// process, an error.
    async fn mcp_reconnect(&mut self, request_id: &str, server: &str) -> anyhow::Result<()> {
        let _ = (request_id, server);
        anyhow::bail!("this runtime cannot reconnect an MCP server")
    }
    /// Stop task `task_id` alone, a `stoppable` one of [`AdapterEvent::LiveSubagents`]; the
    /// turn and the other tasks go on. With no process, nothing to do. What the runtime answers
    /// is only logged.
    async fn stop_task(&mut self, task_id: &str) -> anyhow::Result<()> {
        let _ = task_id;
        anyhow::bail!("this runtime cannot stop a task alone")
    }
    /// Turn the long-run notes about task `task_id` on or off (`on`), one of
    /// [`AdapterEvent::LiveSubagents`] whose row carries `long_run_notes`; the task goes on.
    /// With no process, nothing to do.
    async fn long_run_notes(&mut self, task_id: &str, on: bool) -> anyhow::Result<()> {
        let _ = (task_id, on);
        anyhow::bail!("this runtime sends no long-run notes about a task")
    }
    /// Ask the running process side question `event_id` with the earlier ones in `history`: it
    /// answers outside the conversation, with no turn and no trace in the agent's context, a
    /// running turn untouched, and the answer comes as [`AdapterEvent::SideAnswer`]. With no
    /// process, an error: the caller starts it first.
    async fn side_question(
        &mut self,
        event_id: Uuid,
        question: &str,
        history: &[hqc_proto::frame::SideExchange],
    ) -> anyhow::Result<()> {
        let _ = (event_id, question, history);
        anyhow::bail!("this runtime cannot answer a side question")
    }
    /// The transcript of subagent `task_id` of [`AdapterEvent::LiveSubagents`], for
    /// `session.subagent_history` (Claude Code: `subagents/agent-<task_id>.jsonl` beside the
    /// session's transcript, SPEC §8.1); the file may not be there. By default none.
    fn subagent_transcript(&self, task_id: &str) -> Option<std::path::PathBuf> {
        let _ = task_id;
        None
    }
    /// The owner already allowed this call for the rest of the session, with "Allow for this
    /// session" on an earlier request of the runtime (Claude Code: its session rules), which a
    /// script's call (SPEC 0.321) is held to as the agent's is. By default none.
    fn allowed_for_session(&self, tool: &str, input: &serde_json::Value) -> bool {
        let _ = (tool, input);
        false
    }
    /// `message`: the user's text with a deny option (T26), the reason the runtime sees.
    async fn answer_approval(
        &mut self,
        request_id: &str,
        option_id: &str,
        message: Option<&str>,
    ) -> anyhow::Result<()>;
    /// Empty `answers` without `action`: the hub cancelled the request (SPEC §5.3).
    async fn answer_clarify(
        &mut self,
        request_id: &str,
        answers: &BTreeMap<String, ClarifyAnswer>,
        action: Option<ClarifyAction>,
    ) -> anyhow::Result<()>;
}

/// What the agent reads when the person declined its own question (SPEC §8.1, §8.6).
pub const QUESTION_DECLINED: &str =
    "The user decided not to answer the questions. Do not ask them again.";

pub trait AdapterFactory: Send + Sync + 'static {
    fn supports(&self, runtime: Runtime) -> bool;
    /// A new, not yet started adapter for one session; it reports through `events`.
    fn create(&self, spec: &StartSpec, events: EventSink) -> Box<dyn Adapter>;
    /// The program the runtimes start as the hqc MCP server and the launchers of the local
    /// MCP servers (iteration 9); `None`: they get none.
    fn mcp_program(&self) -> Option<std::path::PathBuf> {
        None
    }

    /// The worker's `bin` folder the links `hqc-card` and `hqc-mcp` go into; `None`: beside the
    /// worker's known-paths file.
    fn mcp_bin_dir(&self) -> Option<std::path::PathBuf> {
        None
    }
}

/// The runtimes of this build: Claude Code (T4) and the ACP agents of `worker.toml` (SPEC §8.2).
pub struct BuiltinAdapters {
    claude: ClaudeCodeAdapters,
    acp: AcpAdapters,
    codex: CodexAdapters,
}

impl BuiltinAdapters {
    /// `ask_mode`: see [`crate::capabilities::claude_permission_mode`].
    pub fn from_config(cfg: &Config, ask_mode: String) -> Self {
        Self {
            claude: ClaudeCodeAdapters::from_config(cfg, ask_mode),
            acp: AcpAdapters::from_config(cfg),
            codex: CodexAdapters::from_config(cfg),
        }
    }

    /// Every Claude Code session gets the hqc MCP server (SPEC §7.2).
    pub fn with_mcp(mut self, mcp: claude_code::McpLaunch) -> Self {
        self.acp = self.acp.clone().with_mcp(mcp.clone());
        self.codex = self.codex.clone().with_mcp(mcp.clone());
        self.claude = self.claude.with_mcp(mcp);
        self
    }

    /// What the Claude Code processes wrote, for the mirror (SPEC §9.3).
    pub fn own_records(&self) -> std::sync::Arc<crate::mirror::OwnRecords> {
        self.claude.own_records()
    }
}

impl AdapterFactory for BuiltinAdapters {
    fn supports(&self, runtime: Runtime) -> bool {
        self.claude.supports(runtime) || self.acp.supports(runtime) || self.codex.supports(runtime)
    }

    fn mcp_program(&self) -> Option<std::path::PathBuf> {
        self.claude.mcp_program()
    }

    fn mcp_bin_dir(&self) -> Option<std::path::PathBuf> {
        self.claude.mcp_bin_dir()
    }

    fn create(&self, spec: &StartSpec, events: EventSink) -> Box<dyn Adapter> {
        match spec.runtime {
            Runtime::Acp => return self.acp.create(spec, events),
            Runtime::Codex => return self.codex.create(spec, events),
            _ => {}
        }
        self.claude.create(spec, events)
    }
}
