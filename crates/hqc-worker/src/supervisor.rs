//! Session supervisor (SPEC §5.3, §17.2, §17.3).
//!
//! One task per session owns its adapter, its input queue and its `process_state`.
//! - `session.start` is checked against the local config first; a mismatch is answered
//!   with `error {invalid_frame}` and nothing is created or spawned (SPEC §2.1, §14).
//!   `mode: new` calls [`Adapter::start`], `mode: resume` [`Adapter::resume`] (SPEC §5.3).
//!   `session.start` for a live process is acked without touching it, unless it names another
//!   folder: a move, which waits until no turn (also none the runtime started by itself) and
//!   no subagent runs and nothing is written into a turn, then stops
//!   the process and starts the next one there; meanwhile the hub's note of the move waits,
//!   every other input goes to the agent in the old folder, and a queued input moves the
//!   agent once nothing holds the move;
//!   before every start of a Claude Code agent its transcript is moved to where the working
//!   directory puts it, if it is elsewhere and no live process outside hqc holds it
//!   ([`crate::mirror::relocate`]).
//!   A failed spawn is `error {agent_start_failed, retryable: true}` (SPEC §5.2).
//! - The folder of every session it starts goes into [`KnownPaths`] (SPEC §10.2).
//! - `session.input` is queued; one input per turn, the next one waits for
//!   [`AdapterEvent::TurnEnded`] (SPEC §17.2). Its `ack {event_id}` is sent only when the
//!   adapter reports [`AdapterEvent::InputAccepted`] (SPEC §5.2). The queue lives in memory:
//!   the hub's `pending` inputs are the source of truth and come again after `hello`, so an
//!   input already queued or delivered is recognised by `event_id` and not run twice.
//! - The owner's Stop (`session.stop {quiet: true}`, SPEC 0.231) with a turn running (also one the
//!   runtime started by itself) marks what waits at that moment (the queue) and, when the turn
//!   ends, what the runtime dropped from it, to be written into the agent's history without a
//!   turn ([`Adapter::input_quiet_with`], in `event_id` order); a slash command among them fails
//!   with "cancelled by Stop". Until the turn ends nothing new goes into it; what comes after the
//!   Stop is never marked. A quiet input's acceptance is `ack {event_id, quiet: true}`
//!   ([`AdapterEvent::QuietTaken`]), also when it is resent. A quiet line the runtime drops
//!   ([`AdapterEvent::QuietCancelled`]) is written again. A normal input waits for their acks (the
//!   CLI takes a "next" line before a "later" one), as do the idle unload and a move. A pause's
//!   stop (no `quiet`), a Stop with no turn running and a `session.kill` mark and write nothing;
//!   a pause's stop of a turn forgets what waits for a turn, and a `session.kill` the whole queue:
//!   the hub sends it again.
//! - An input the hub sends `quiet` (an owner's reaction without a turn, SPEC 0.303) is written into the
//!   agent's history the same way and acked `quiet`: at once when no turn runs, after the end of
//!   a turn of ours or of one the runtime runs by itself; the inputs after it still join such a
//!   turn.
//! - While a turn runs, the first waiting input that may join goes into it when the runtime
//!   can take it ([`Adapter::can_inject`]) and the turn's own input is no `hqc_ask`: a
//!   person's input (no `peer`, no `schedule_id` or `trigger_id`, not `after_turn`) that is no
//!   slash command, or a `send` or `hqc_ask` of another session; it passes the waiting inputs
//!   before it that are no person's and cannot join, and the quiet ones, which go into the history
//!   after the turn ([`Session::inject_next`]), as the VS Code tab takes what the user types
//!   meanwhile.
//!   Its acceptance is `ack {event_id, joined: true}`, also when it is resent; so is that of
//!   an input given as a turn of its own while the runtime ran one it started by itself
//!   ([`Adapter::runs_own_turn`]) and taken into that one, if it is no run of the hub's
//!   ([`SessionInput::is_hub_run`]) and has no `peer`, or is a `send` (SPEC 0.251; an
//!   `hqc_ask` taken so is acked as a turn, its header says to reply with the final message,
//!   which answers it by `in_reply_to`); the first
//!   input the turn carries to the next one becomes that turn (an `hqc_ask` that was written
//!   into the turn is acked `joined` all the same, SPEC 0.302: its header says to reply with
//!   `hqc_send`, and the final message of that turn may name another carried input; the
//!   worker sends `status running` before that ack, which opens the turn on the hub, as the
//!   engine sends none for a turn of carried inputs), one the runtime will not take
//!   goes back to the head of the queue, as does every one not taken when the process exits.
//! - An input the owner sent for after the turn ([`SessionInput::after_turn`]) waits in the queue
//!   like a run of a schedule: it joins no running turn, and while the runtime runs a turn of its
//!   own it is not handed over either. The inputs after it still join. Send now lets it into the
//!   turn that runs.
//! - A runtime that cannot take input into a turn it runs by itself
//!   ([`Adapter::own_turn_takes_input`] false: ACP without `steer`) gets the next input only
//!   after that turn's end ([`AdapterEvent::OwnTurnEnded`], which also lets a waiting move go);
//!   a turn of ours handed meanwhile is not ended by it.
//! - `subagents` (Claude Code: [`AdapterEvent::Subagents`]) and `background_tasks`
//!   ([`AdapterEvent::BackgroundTasks`]) are repeated in every `session.state` like `title`,
//!   0 when the agent is stopped; so is `background_quiet` ([`AdapterEvent::BackgroundQuiet`]),
//!   false then; so are `foreground_calls` ([`AdapterEvent::ForegroundCalls`]),
//!   empty then, and `activity` ([`AdapterEvent::Activity`]), none then. `session.background`
//!   moves one of those calls to the background ([`Adapter::background`]); it is acked, also
//!   with no agent running. The subagents' list ([`AdapterEvent::LiveSubagents`]) goes as
//!   `subagents.live`, empty when the agent is stopped; the last one sent is sent again on
//!   every connect, its run times counted then, an empty one only when it followed a non-empty
//!   one and the process has not stopped since. `session.stop_task` stops one of its tasks
//!   alone ([`Adapter::stop_task`]); it is acked, also with no agent running, as is
//!   `session.long_run_notes`, which turns the long-run notes about one of them on or off
//!   ([`Adapter::long_run_notes`]). The token rate
//!   ([`AdapterEvent::TokenRate`]) goes as `tokens.rate` when it changes, 0 once when the agent
//!   stops, and again as it is on every [`AdapterEvent::Heartbeat`]. The output file of a
//!   background task that ended ([`AdapterEvent::TaskOutput`]) is uploaded and becomes an
//!   `attachment` of the session. The commands a subagent left running 30 minutes after it
//!   reported ([`AdapterEvent::SubagentLeftovers`]) go as `session.subagent_leftovers`, and the
//!   background commands and subagents that have each run through another `long_run_note`
//!   ([`AdapterEvent::LongRuns`]) as `session.long_runs`, neither once the agent is stopped.
//! - A tool result with files ([`AdapterEvent::ToolResult`]: its whole text, its images) goes to
//!   the hub once they are uploaded with `PUT /worker/artifacts`, before the adapter's next
//!   event (SPEC §8.1).
//! - Every change of `process_state` is sent as `session.state`; all states are sent again
//!   on every connect.
//! - Permission mode (T38): `session.start.permission_mode` and `session.permission_mode`
//!   go through [`Config::permission_mode`] (`auto` only with `allow_auto`, `allow_all` only
//!   with `allow_all`); a running agent switches at once, a stopped one starts in the mode.
//!   The mode the runtime confirms is sent in `session.state.permission_mode`, repeated like
//!   `title`. Every turn runs in the session's own mode, whoever started it; a runtime that
//!   cannot switch a running process is started again in the mode. A switch during a turn of a
//!   runtime that applies a mode only from its next turn ([`Adapter::turn_keeps_mode`]), with
//!   `restart_turn` from the hub, stops that turn ([`Session::cut_turn_for_mode`]) and acks with
//!   `turn_cut`; the hub's note then starts the next turn in the new mode.
//! - Model: `session.model` switches a running agent at once, mid-turn too
//!   ([`Adapter::set_model`]); `null` (the runtime's default) reaches it at its next start,
//!   as any model reaches a stopped one. A `session.start` for a running agent with another
//!   model does the same. A switch the runtime refuses leaves the model it kept
//!   ([`AdapterEvent::ModelKept`]). A session on a provider (SPEC 0.144) keeps the provider's
//!   model: the hub changes a provider with a restart.
//! - Agent settings (SPEC 0.281): `session.agent_config` likewise, each changed category through
//!   [`Adapter::set_agent_config`]; one dropped reaches the agent at its next start.
//! - `idle_timeout` (SPEC §17.3): an idle process (no turn, the runtime's own included:
//!   [`Adapter::runs_own_turn`]; no subagent running, no background task the runtime lists:
//!   [`AdapterEvent::BackgroundTasks`]) is killed, the next input resumes it; one whose agent
//!   armed a wakeup ([`AdapterEvent::Wakeup`]) or has a cron job (a `kind: cron` row of
//!   [`AdapterEvent::LiveSubagents`] with `due_in_ms`) is idle only from the latest of those
//!   times on. A reconnect and a holder report (`Cmd::Resync`, `Cmd::Held`) are no activity of
//!   the agent.
//! - `max_sessions`: at most that many agent processes at once; one more start is
//!   `agent_start_failed`, retryable.
//! - Workspaces hqc makes and deletes (T45): `workspace.create` is acked at once and runs in
//!   the background ([`crate::workspaces`]); `workspace.inspect` and `workspace.delete` are
//!   answered like `fs.*`.
//! - Holders (SPEC §9.3): the mirror tells the hub (a holder report through the outbox:
//!   `session.state` with the nil `session_id`, the transcript's `runtime_session_id` and
//!   `held_by`) and the supervisor when a live Claude Code process outside the worker opens
//!   a transcript or lets it go. The supervisor reports all current holders again on every
//!   connect; a session whose agent runs that transcript stops after its turn, as for
//!   another writer.

use crate::sys::Canonical;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use std::path::{Path, PathBuf};

use hqc_proto::event::{
    ArtifactKind, EventKind, LiveKind, PeerMode, WorkflowAgentState, WAITING_FOR_SLOT,
};
use hqc_proto::frame::{
    error_code, is_slash_command, Ack, ClaudeAuthResult, ClaudeLoginDoneResult, ClaudeLoginResult,
    Envelope, HeldBy, HubFrame, InputNowResult, InputWithdrawnResult, LockedBy, LongRuns,
    McpReconnectResult, PermissionMode, ProcessState, RequestResult, ResultBody, Runtime,
    SecretOutcome, SecretPut, SecretPutResult, SecretValue, SessionInput, StartMode,
    SubagentHistoryResult, SubagentLeftovers, TitleRequest, TitleResult, VaultListResult,
    WireError, WorkerFrame, WorkspaceKeyDeleteResult, WorkspaceKeysResult, MAX_SUBAGENT_TASK,
};

/// Why `secret.put` and the workspace keys are refused on a worker without them (SPEC 0.147).
const SECRETS_OFF: &str = "this worker takes no secrets: session_secrets is off in its worker.toml";
/// Why a read of Vaultwarden or its list is refused on a worker that has `vault` off.
const VAULT_OFF: &str = "this worker reads no Vaultwarden: vault is off in its worker.toml";
use tokio::sync::{mpsc, oneshot, OwnedSemaphorePermit, Semaphore};
use tokio::task::JoinHandle;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::adapter::claude_code::engine::{preview, text};
use crate::adapter::{Adapter, AdapterEvent, AdapterFactory, AgentGone, ResultFiles};
use crate::config::{Config, StartSpec};
use crate::inbox::{self, ArtifactClient, InboxFile};
use crate::known_paths::KnownPaths;
use crate::link::HubLink;
use crate::mcp::{HubStart, ScriptAsk};
use crate::permissions::FolderRules;

/// An input that ends this many turns without being taken is given up (see `end_turn`).
const MAX_REQUEUES: u8 = 2;
use crate::mirror::{MirrorCmd, MirrorHandle};

/// `error.code` for input to a session another writer continues (SPEC §9.3).
pub const LOCKED_VSCODE: &str = "locked_vscode";

/// From the connection to the supervisor.
// Almost every value is a `Frame`; boxing it would only add an allocation.
#[allow(clippy::large_enum_variant)]
#[derive(Debug)]
pub enum Inbound {
    Frame(Envelope<HubFrame>),
    /// `hello.ack` received: resend every `session.state`.
    Connected,
    /// The mirror saw another writer continue transcript `runtime_session_id` while a
    /// process of this worker runs it (SPEC §9.3).
    ForeignWriter {
        runtime_session_id: Uuid,
    },
    /// A live process outside the worker holds transcript `runtime_session_id` open, or
    /// (`None`) no longer does (SPEC §9.3).
    Holder {
        runtime_session_id: Uuid,
        held_by: Option<HeldBy>,
    },
    /// The hub refused a record of transcript `runtime_session_id` with `mirror_quota`
    /// (SPEC §9.1, §20): the mirror reads it again later.
    MirrorQuota {
        runtime_session_id: Uuid,
    },
}

/// How many delivered input ids a session remembers to re-ack resent inputs.
const DELIVERED_MEMORY: usize = 256;
const ADAPTER_EVENT_BUFFER: usize = 1024;

pub fn wire_error(code: &str, message: impl Into<String>, retryable: bool) -> WorkerFrame {
    WorkerFrame::Error(WireError {
        code: code.into(),
        message: message.into(),
        retryable,
        details: None,
    })
}

/// `error {not_running}`: a request that needs the agent's process found none.
fn not_running() -> WorkerFrame {
    wire_error(error_code::NOT_RUNNING, "the agent is not running", false)
}

/// `error {not_now}`: the runtime cannot take the input into the running turn now (SPEC 0.219).
fn not_now(why: &str) -> WorkerFrame {
    wire_error(error_code::NOT_NOW, why, false)
}

fn ack(event_id: Option<Uuid>) -> WorkerFrame {
    WorkerFrame::Ack(Ack {
        event_id,
        seq: None,
        joined: false,
        quiet: false,
        turn_cut: false,
        repository: None,
    })
}

/// `ack {event_id, joined: true}`: the input went into the turn already running.
fn joined_ack(event_id: Uuid) -> WorkerFrame {
    WorkerFrame::Ack(Ack {
        event_id: Some(event_id),
        seq: None,
        joined: true,
        quiet: false,
        turn_cut: false,
        repository: None,
    })
}

/// `ack {event_id, quiet: true}`: the input was written into the agent's history without a
/// turn, at the owner's Stop or because the hub sent it `quiet` (an owner's reaction without a turn, SPEC
/// 0.303).
fn quiet_ack(event_id: Uuid) -> WorkerFrame {
    WorkerFrame::Ack(Ack {
        event_id: Some(event_id),
        seq: None,
        joined: false,
        quiet: true,
        turn_cut: false,
        repository: None,
    })
}

/// `ack {turn_cut: true}` to a `session.permission_mode` whose switch stopped the running turn.
fn turn_cut_ack() -> WorkerFrame {
    WorkerFrame::Ack(Ack {
        event_id: None,
        seq: None,
        joined: false,
        quiet: false,
        turn_cut: true,
        repository: None,
    })
}

/// How the runtime took a delivered input, which a resent input is acked again with.
#[derive(Clone, Copy)]
enum Taken {
    /// Into a turn of its own: a plain `ack`.
    Turn,
    /// Into the turn already running: `joined`.
    Joined,
    /// Into the history without a turn, at the owner's Stop or for an input the hub sent
    /// `quiet` (an owner's reaction without a turn, SPEC 0.303): `quiet`.
    Quiet,
}

impl Taken {
    fn ack(self, event_id: Uuid) -> WorkerFrame {
        match self {
            Taken::Turn => ack(Some(event_id)),
            Taken::Joined => joined_ack(event_id),
            Taken::Quiet => quiet_ack(event_id),
        }
    }
}

pub struct Supervisor {
    cfg: Arc<Config>,
    factory: Arc<dyn AdapterFactory>,
    link: HubLink,
    artifacts: ArtifactClient,
    /// The hub's skills, fetched and put into plugin folders (SPEC 0.245).
    skills: Arc<crate::hub_skills::HubSkills>,
    sessions: HashMap<Uuid, SessionHandle>,
    shutdown_timeout: Duration,
    /// One permit per running agent process (`max_sessions`).
    slots: Arc<Semaphore>,
    known: Arc<KnownPaths>,
    /// The mirror of Claude Code sessions (SPEC §9); `None` when not configured.
    mirror: Option<MirrorHandle>,
    /// Current holders by transcript, reported again on every connect (SPEC §9.3).
    holders: HashMap<Uuid, HeldBy>,
    /// `title.request` runs (T24).
    titler: Arc<crate::title::Titler>,
    /// hqc's allow rules by canonical workspace (T48), from `session.start` and
    /// `workspace.rules`; also the workspaces `permissions.inspect` may look at.
    folders: HashMap<PathBuf, FolderRules>,
    /// Claude Code's config folder, for `~/.claude/settings.json` in `permissions.inspect`.
    claude_dir: Option<PathBuf>,
    /// The folders it creates and deletes for workspaces (T45).
    workspaces: Arc<crate::workspaces::Workspaces>,
    /// The sign-ins of the worker's Claude Code under way (SPEC 0.185).
    logins: crate::claude_auth::Logins,
    /// `SIGUSR1` (#220, SPEC 0.256): stop once no agent works, see [`Supervisor::run`].
    drain: Option<Drain>,
    /// The conversation files handed out and taken in for a move to another worker.
    transfers: Arc<crate::transfer::Transfers>,
}

/// The longest a drain waits for the agents' work to end; when they still work then, the
/// restart is called off (SPEC 0.364).
pub const DRAIN_MAX: Duration = Duration::from_secs(30 * 60);

/// Requests to stop once no agent works (`SIGUSR1`, #220): each [`Drain::request`] starts a
/// wait of at most `max` unless one runs; a wait that runs out with agents still working ends
/// the request, so a later one waits afresh (SPEC 0.364).
#[derive(Clone)]
pub struct Drain {
    asked: Arc<tokio::sync::Notify>,
    max: Duration,
}

impl Default for Drain {
    fn default() -> Self {
        Self::with_max(DRAIN_MAX)
    }
}

impl Drain {
    /// A drain that waits at most `max` (tests: [`DRAIN_MAX`] otherwise).
    pub fn with_max(max: Duration) -> Self {
        Self {
            asked: Arc::new(tokio::sync::Notify::new()),
            max,
        }
    }

    /// Stop once no agent works, at most [`Drain::with_max`] from now; nothing while a wait runs.
    pub fn request(&self) {
        self.asked.notify_one();
    }
}

struct SessionHandle {
    tx: mpsc::UnboundedSender<Cmd>,
    task: JoinHandle<()>,
    /// [`Session::working`], as the session last saw it.
    busy: Arc<AtomicBool>,
    /// The workspace of the last `session.start` the session took: another one is a move.
    workspace: PathBuf,
}

#[derive(Debug)]
enum Cmd {
    Start {
        id: String,
        spec: Box<StartSpec>,
        mode: StartMode,
        /// `session.start.no_wait`: no queueing for a slot.
        no_wait: bool,
    },
    Input {
        id: String,
        input: SessionInput,
    },
    Stop {
        id: String,
        /// The owner's own Stop (SPEC 0.231).
        quiet: bool,
    },
    /// Move the agent's running call `call_id` to the background.
    Background {
        id: String,
        call_id: String,
    },
    /// Stop the agent's task `task_id` alone.
    StopTask {
        id: String,
        task_id: String,
    },
    /// Turn the long-run notes about the agent's task `task_id` on or off.
    LongRunNotes {
        id: String,
        task_id: String,
        on: bool,
    },
    /// Reconnect an MCP server of the agent (`session.mcp_reconnect`).
    McpReconnect {
        id: String,
        server: String,
    },
    /// A side question for the agent (`session.side_question`).
    SideQuestion {
        id: String,
        event_id: Uuid,
        question: String,
        history: Vec<hqc_proto::frame::SideExchange>,
    },
    /// `session.subagent_history`: what subagent `task_id` has done, after event `after` and
    /// before event `before`.
    SubagentHistory {
        id: String,
        request_id: String,
        task_id: String,
        after: Option<Uuid>,
        before: Option<Uuid>,
    },
    /// Whether the session's agent runs, has input queued or waits for a slot: asked by a
    /// transfer of the session's conversation file, which may only go when it does none of it.
    Running {
        reply: oneshot::Sender<bool>,
    },
    /// `session.withdraw`: the owner takes input `event_id` back (SPEC 0.219).
    Withdraw {
        id: String,
        request_id: String,
        event_id: Uuid,
    },
    /// `session.input_now`: the owner sends input `event_id` into the running turn at once
    /// (SPEC 0.219).
    InputNow {
        id: String,
        request_id: String,
        event_id: Uuid,
    },
    Kill {
        id: String,
        /// `session.kill.forget`: the session reports its state no more.
        forget: bool,
    },
    /// The mode the session runs in from now on, already decided by the config (T38),
    /// whether its requests go to an approver session (SPEC 0.300) and whether it is one
    /// (SPEC 0.336).
    PermissionMode {
        id: String,
        mode: PermissionMode,
        approver: bool,
        decider: bool,
        /// The hub's switch came during a turn of a runtime that applies a mode from its next
        /// turn: that turn is stopped ([`Session::cut_turn_for_mode`]).
        restart_turn: bool,
    },
    /// The session's model from now on; `None` — the runtime's default.
    Model {
        id: String,
        model: Option<String>,
    },
    /// The session's other agent settings from now on (SPEC 0.281), already checked.
    AgentConfig {
        id: String,
        config: BTreeMap<String, String>,
    },
    Approval {
        id: String,
        request_id: String,
        option_id: String,
        /// The user's text with a deny option (T26).
        message: Option<String>,
    },
    Clarify {
        id: String,
        request_id: String,
        answers: std::collections::BTreeMap<String, hqc_proto::event::ClarifyAnswer>,
        action: Option<hqc_proto::event::ClarifyAction>,
    },
    /// A secret or a key for the running agent (SPEC 0.147).
    Secret {
        id: String,
        put: Box<SecretPut>,
    },
    Resync,
    /// Another writer continues transcript `runtime_session_id`: if it is this session's,
    /// stop after the current turn (SPEC §9.3).
    Release {
        runtime_session_id: Uuid,
    },
    /// A process outside the worker opened transcript `runtime_session_id`: if it is this
    /// session's, stop after the current turn (SPEC §9.3).
    Held {
        runtime_session_id: Uuid,
    },
    Shutdown,
}

impl Supervisor {
    pub fn new(
        cfg: Arc<Config>,
        factory: Arc<dyn AdapterFactory>,
        link: HubLink,
        artifacts: ArtifactClient,
        shutdown_timeout: Duration,
        known: Arc<KnownPaths>,
        created: crate::workspaces::Created,
    ) -> Self {
        let transfers = {
            let (url, token) = artifacts.hub();
            Arc::new(crate::transfer::Transfers::new(url, token.clone()))
        };
        Self {
            transfers,
            workspaces: crate::workspaces::Workspaces::new(cfg.clone(), created, link.clone()),
            skills: Arc::new(crate::hub_skills::HubSkills::new(
                cfg.skills_root.clone(),
                artifacts.clone(),
            )),
            artifacts,
            slots: Arc::new(Semaphore::new(cfg.max_sessions)),
            titler: Arc::new(crate::title::Titler::from_config(&cfg)),
            cfg,
            factory,
            link,
            sessions: HashMap::new(),
            drain: None,
            shutdown_timeout,
            known,
            mirror: None,
            holders: HashMap::new(),
            folders: HashMap::new(),
            claude_dir: crate::adapter::claude_code::paths::default_config_dir(),
            logins: crate::claude_auth::Logins::default(),
        }
    }

    /// The CLI the worker's agents run: `claude_bin`, else `claude` from `PATH`.
    fn claude_bin(&self) -> PathBuf {
        self.cfg
            .claude_bin
            .clone()
            .unwrap_or_else(|| PathBuf::from("claude"))
    }

    /// Serve `mirror.set` and `workspace.list_candidates` with this mirror.
    pub fn with_mirror(mut self, m: MirrorHandle) -> Self {
        self.mirror = Some(m);
        self
    }

    /// On [`Drain::request`]: stop as on `shutdown` once no session's agent works
    /// ([`Session::working`]); a restart then loses nothing an agent was doing (#220). Agents
    /// still working after the drain's longest wait call the stop off (SPEC 0.364).
    pub fn with_drain(mut self, drain: Drain) -> Self {
        self.drain = Some(drain);
        self
    }

    /// Whether any session's agent works.
    fn any_working(&self) -> bool {
        self.sessions
            .values()
            .any(|h| h.busy.load(Ordering::Relaxed))
    }

    /// Runs until `shutdown`, then kills every agent (SPEC §17.3: on worker restart all
    /// agents are `stopped`) and returns once their final events are in the outbox.
    pub async fn run(mut self, mut rx: mpsc::Receiver<Inbound>, shutdown: CancellationToken) {
        let drain = self.drain.clone();
        let mut draining: Option<tokio::time::Instant> = None;
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        loop {
            tokio::select! {
                _ = shutdown.cancelled() => break,
                _ = async { drain.as_ref().expect("a drain").asked.notified().await }, if drain.is_some() => {
                    let max = drain.as_ref().expect("a drain").max;
                    if draining.is_some() {
                        tracing::info!("asked to stop once no agent works: already waiting");
                    } else {
                        tracing::info!("asked to stop once no agent works (at most {max:?})");
                        draining = Some(tokio::time::Instant::now());
                    }
                }
                _ = tick.tick(), if draining.is_some() => {
                    let since = draining.expect("draining");
                    if !self.any_working() {
                        tracing::info!("no agent works: stopping");
                        break;
                    }
                    let max = drain.as_ref().map_or(DRAIN_MAX, |d| d.max);
                    if since.elapsed() >= max {
                        // Stopping now would cut turns and background work (SPEC 0.364): the
                        // restart is called off; another request waits afresh.
                        tracing::warn!("agents still work after {max:?}: restart cancelled, the worker keeps running");
                        draining = None;
                    }
                }
                m = rx.recv() => match m {
                    Some(m) => self.handle(m),
                    None => break,
                },
            }
        }
        tracing::info!(sessions = self.sessions.len(), "stopping all agents");
        let tasks: Vec<_> = self
            .sessions
            .drain()
            .map(|(_, h)| {
                let _ = h.tx.send(Cmd::Shutdown);
                h.task
            })
            .collect();
        let all = futures_util::future::join_all(tasks);
        // The scripts of the live cards end at once and together (SPEC 0.313), each `lost`: one
        // that is deaf to SIGTERM must not make the others wait for it.
        let (agents, ()) = tokio::join!(
            tokio::time::timeout(self.shutdown_timeout, all),
            self.link.cards().stop_all()
        );
        if agents.is_err() {
            tracing::warn!("some agents did not stop in time");
        }
    }

    fn handle(&mut self, m: Inbound) {
        let env = match m {
            Inbound::Connected => {
                for h in self.sessions.values() {
                    let _ = h.tx.send(Cmd::Resync);
                }
                // The hub forgets holders on `hello` (SPEC §9.3).
                for (rid, h) in &self.holders {
                    if let Err(e) = self.link.holder_report(*rid, Some(h.clone())) {
                        tracing::error!("outbox write failed, holder report lost: {e:#}");
                    }
                }
                return;
            }
            Inbound::MirrorQuota { runtime_session_id } => {
                if let Some(m) = &self.mirror {
                    let _ = m.cmds.send(MirrorCmd::Defer { runtime_session_id });
                }
                return;
            }
            Inbound::Holder {
                runtime_session_id,
                held_by,
            } => {
                // The mirror has reported it to the hub.
                match &held_by {
                    Some(h) => self.holders.insert(runtime_session_id, h.clone()),
                    None => self.holders.remove(&runtime_session_id),
                };
                if held_by.is_some() {
                    // The session's own task knows its transcript best (a new session learns
                    // it from the runtime).
                    for h in self.sessions.values() {
                        let _ = h.tx.send(Cmd::Held { runtime_session_id });
                    }
                }
                return;
            }
            Inbound::ForeignWriter { runtime_session_id } => {
                // As for a holder: the session's own task knows its transcript, another one
                // after `/clear` (SPEC §8.1).
                for h in self.sessions.values() {
                    let _ = h.tx.send(Cmd::Release { runtime_session_id });
                }
                return;
            }
            Inbound::Frame(env) => env,
        };
        let id = env.id;
        let (session_id, cmd) = match env.body {
            HubFrame::SessionStart(s) => {
                let mut spec = match self.cfg.check_start(&s) {
                    Ok(spec) if self.factory.supports(spec.runtime) => spec,
                    Ok(spec) => {
                        let msg =
                            format!("runtime {:?} is not available on this worker", spec.runtime);
                        tracing::warn!(session_id = %s.session_id, "session.start rejected: {msg}");
                        self.link
                            .reply(&id, wire_error(error_code::INVALID_FRAME, msg, false));
                        return;
                    }
                    Err(msg) => {
                        tracing::warn!(session_id = %s.session_id, "session.start rejected: {msg}");
                        self.link
                            .reply(&id, wire_error(error_code::INVALID_FRAME, msg, false));
                        return;
                    }
                };
                let sid = spec.session_id;
                // SPEC 0.311: what `hqc_react` lists; the MCP server asks the daemon for it.
                self.link
                    .mcp()
                    .set_reactions(sid, s.agent_reactions.clone());
                // A new session, or one that moves to another folder (SPEC §5.3).
                let new_folder = self
                    .sessions
                    .get(&sid)
                    .is_none_or(|h| h.workspace != spec.workspace);
                if s.workspace_path.is_some() && new_folder {
                    self.remember(&spec.workspace);
                }
                if s.workspace_path.is_some() {
                    let rules = self.folders.entry(spec.workspace.clone()).or_default();
                    rules.set(&s.allow_rules);
                    spec.folder_rules = Some(rules.clone());
                }
                if !self.sessions.contains_key(&sid) {
                    let h = self.spawn_session(&spec);
                    self.sessions.insert(sid, h);
                } else {
                    // The hub's latest token and servers, for the scripts too (SPEC 0.321).
                    self.link.mcp().update_hub_start(sid, HubStart::of(&spec));
                }
                if let Some(h) = self.sessions.get_mut(&sid) {
                    h.workspace = spec.workspace.clone();
                }
                (
                    sid,
                    Cmd::Start {
                        id,
                        spec: Box::new(spec),
                        mode: s.mode,
                        no_wait: s.no_wait,
                    },
                )
            }
            HubFrame::SessionInput(input) => (input.session_id, Cmd::Input { id, input }),
            // SPEC 0.311: no answer; the session's MCP servers list `hqc_react` anew.
            HubFrame::SessionAgentReactions {
                session_id,
                agent_reactions,
            } => {
                if self.sessions.contains_key(&session_id) {
                    self.link.mcp().set_reactions(session_id, agent_reactions);
                }
                return;
            }
            HubFrame::SessionStop { session_id, quiet } => (session_id, Cmd::Stop { id, quiet }),
            HubFrame::SessionBackground {
                session_id,
                call_id,
            } => {
                // Nothing runs, nothing to move; an empty id would move every foreground call
                // of Claude Code's.
                if call_id.is_empty() || !self.sessions.contains_key(&session_id) {
                    self.link.reply(&id, ack(None));
                    return;
                }
                (session_id, Cmd::Background { id, call_id })
            }
            HubFrame::SessionStopTask {
                session_id,
                task_id,
            } => {
                if !self.sessions.contains_key(&session_id) {
                    // Nothing runs, nothing to stop.
                    self.link.reply(&id, ack(None));
                    return;
                }
                (session_id, Cmd::StopTask { id, task_id })
            }
            HubFrame::SessionLongRunNotes {
                session_id,
                task_id,
                on,
            } => {
                if !self.sessions.contains_key(&session_id) {
                    // Nothing runs, no notes to turn on or off.
                    self.link.reply(&id, ack(None));
                    return;
                }
                (session_id, Cmd::LongRunNotes { id, task_id, on })
            }
            HubFrame::SessionMcpReconnect(r) => {
                if !self.sessions.contains_key(&r.session_id) {
                    self.link.reply(&id, not_running());
                    return;
                }
                (
                    r.session_id,
                    Cmd::McpReconnect {
                        id,
                        server: r.server,
                    },
                )
            }
            HubFrame::SessionSideQuestion {
                session_id,
                event_id,
                question,
                history,
            } => (
                session_id,
                Cmd::SideQuestion {
                    id,
                    event_id,
                    question,
                    history,
                },
            ),
            HubFrame::SessionSubagentHistory(r) => {
                // The id names a file: the hub is not trusted with paths (SPEC §2.1).
                if !hqc_proto::frame::valid_history_task_id(&r.task_id) {
                    let max = hqc_proto::frame::MAX_HISTORY_TASK_ID;
                    self.link.reply(
                        &id,
                        wire_error(
                            error_code::INVALID_FRAME,
                            format!("task_id must be 1 to {max} bytes of [A-Za-z0-9_-]"),
                            false,
                        ),
                    );
                    return;
                }
                (
                    r.session_id,
                    Cmd::SubagentHistory {
                        id,
                        request_id: r.request_id,
                        task_id: r.task_id,
                        after: r.after,
                        before: r.before,
                    },
                )
            }
            HubFrame::SessionWithdraw(r) => {
                if !self.sessions.contains_key(&r.session_id) {
                    // This worker holds no input of a session it does not know: nothing will
                    // reach its agent.
                    self.link.reply(
                        &id,
                        WorkerFrame::Result(RequestResult {
                            request_id: r.request_id,
                            body: ResultBody::InputWithdrawn(InputWithdrawnResult {
                                withdrawn: true,
                            }),
                        }),
                    );
                    return;
                }
                (
                    r.session_id,
                    Cmd::Withdraw {
                        id,
                        request_id: r.request_id,
                        event_id: r.event_id,
                    },
                )
            }
            HubFrame::SessionInputNow(r) => {
                if !self.sessions.contains_key(&r.session_id) {
                    self.link.reply(&id, not_now("no agent runs this session"));
                    return;
                }
                (
                    r.session_id,
                    Cmd::InputNow {
                        id,
                        request_id: r.request_id,
                        event_id: r.event_id,
                    },
                )
            }
            HubFrame::SessionKill { session_id, forget } => {
                if forget {
                    self.link.mcp().unregister_hub_session(session_id);
                }
                if !self.sessions.contains_key(&session_id) {
                    // Nothing runs, nothing to kill.
                    self.link.reply(&id, ack(None));
                    return;
                }
                if forget {
                    // The hub deleted the session: with its handle dropped the task ends after
                    // the kill.
                    if let Some(h) = self.sessions.remove(&session_id) {
                        let _ = h.tx.send(Cmd::Kill { id, forget });
                    }
                    return;
                }
                (session_id, Cmd::Kill { id, forget })
            }
            HubFrame::SessionPermissionMode {
                session_id,
                permission_mode,
                approver,
                decider,
                restart_turn,
            } => {
                if !self.sessions.contains_key(&session_id) {
                    // Nothing runs: the next `session.start` carries the mode.
                    self.link.reply(&id, ack(None));
                    return;
                }
                let mode = self.cfg.permission_mode(session_id, Some(permission_mode));
                (
                    session_id,
                    Cmd::PermissionMode {
                        id,
                        mode,
                        approver,
                        decider,
                        restart_turn,
                    },
                )
            }
            // Checked as in `session.start`: the value ends up on the agent's command line.
            HubFrame::SessionModel { session_id, model } => {
                if let Some(m) = model.as_deref().filter(|m| !crate::config::valid_model(m)) {
                    let msg = format!("model {m:?} is not a model name");
                    tracing::warn!(%session_id, "session.model rejected: {msg}");
                    self.link
                        .reply(&id, wire_error(error_code::INVALID_FRAME, msg, false));
                    return;
                }
                if !self.sessions.contains_key(&session_id) {
                    // Nothing runs: the next `session.start` carries the model.
                    self.link.reply(&id, ack(None));
                    return;
                }
                (session_id, Cmd::Model { id, model })
            }
            HubFrame::SessionAgentConfig {
                session_id,
                agent_config,
            } => {
                if !self.sessions.contains_key(&session_id) {
                    // Nothing runs: the next `session.start` carries it.
                    self.link.reply(&id, ack(None));
                    return;
                }
                let config = crate::config::valid_agent_config(&agent_config);
                (session_id, Cmd::AgentConfig { id, config })
            }
            HubFrame::ApprovalResponse {
                session_id,
                request_id,
                option_id,
                message,
                approver,
            } => (
                session_id,
                Cmd::Approval {
                    id,
                    request_id,
                    option_id,
                    // An approver session's reason says whose it is (SPEC 0.300).
                    message: match (approver, message) {
                        (Some(a), Some(m)) => Some(crate::peer::approver_reason(&a, &m)),
                        (_, m) => m,
                    },
                },
            ),
            HubFrame::ClarifyResponse {
                session_id,
                request_id,
                answers,
                action,
            } => (
                session_id,
                Cmd::Clarify {
                    id,
                    request_id,
                    answers,
                    action,
                },
            ),
            HubFrame::WorkerApprovalResponse { .. } => {
                // Nothing of this worker waits for one (SPEC §10.2); acked all the same.
                self.link.reply(&id, ack(None));
                return;
            }
            HubFrame::FsStat(r) => {
                let cfg = self.cfg.clone();
                self.fs_request(id, r.request_id, move || {
                    crate::fs::stat(&cfg, &r.path, r.create).map(ResultBody::FsStat)
                });
                return;
            }
            HubFrame::FsListDirs(r) => {
                let cfg = self.cfg.clone();
                self.fs_request(id, r.request_id, move || {
                    crate::fs::list_dirs(&cfg, r.path.as_deref()).map(ResultBody::FsListDirs)
                });
                return;
            }
            HubFrame::WorkspaceListCandidates(r) => {
                let (cfg, mirror) = (self.cfg.clone(), self.mirror.clone());
                self.fs_request(id, r.request_id, move || {
                    let m = mirror.ok_or("the mirror is not configured on this worker")?;
                    Ok(ResultBody::Candidates(crate::mirror::candidates(
                        &m.projects,
                        &m.store,
                        |p| cfg.inside_roots(p),
                    )))
                });
                return;
            }
            HubFrame::MirrorSet(m) => {
                self.mirror_set(&id, m);
                return;
            }
            HubFrame::SessionCleanup(c) => {
                // Acked at once: the hub does not wait for it (T21).
                self.link.reply(&id, ack(None));
                let cfg = self.cfg.clone();
                tokio::task::spawn_blocking(move || match crate::cleanup::session(&cfg, &c) {
                    Ok(n) => {
                        tracing::info!(session_id = %c.session_id, removed = n, "session cleaned up")
                    }
                    Err(e) => {
                        tracing::warn!(session_id = %c.session_id, "session.cleanup refused: {e:#}")
                    }
                });
                return;
            }
            HubFrame::TitleRequest(r) => {
                self.title_request(id, r);
                return;
            }
            HubFrame::WorkspaceRules(w) => {
                match self.workspace(&w.workspace_path) {
                    Some(path) => {
                        tracing::info!(path = %path.display(), rules = w.allow_rules.len(), "hqc rules of the folder");
                        self.folders
                            .entry(path.clone())
                            .or_default()
                            .set(&w.allow_rules);
                        // The ack carries the folder's repository; git runs off the loop.
                        let (cfg, link) = (self.cfg.clone(), self.link.clone());
                        tokio::spawn(async move {
                            let env = cfg.environment(&path);
                            let repository = crate::workspaces::repository(&env, &path).await;
                            link.reply(
                                &id,
                                WorkerFrame::Ack(Ack {
                                    repository,
                                    ..Ack::default()
                                }),
                            );
                        });
                    }
                    // A folder removed outside hqc: the hub marks the workspace missing and stops
                    // sending it rules (SPEC 0.282); not the owner's concern, so not a warning.
                    None if self.cfg.gone_inside_roots(&w.workspace_path) => {
                        tracing::info!(path = %w.workspace_path, "workspace.rules: the folder is missing");
                        self.link.reply(
                            &id,
                            wire_error(
                                error_code::WORKSPACE_MISSING,
                                "the folder does not exist on this worker",
                                false,
                            ),
                        );
                    }
                    None => {
                        tracing::warn!(path = %w.workspace_path, "workspace.rules refused: not a folder inside allowed_roots");
                        self.link.reply(
                            &id,
                            wire_error(
                                error_code::INVALID_FRAME,
                                "workspace_path is not a folder inside allowed_roots",
                                false,
                            ),
                        );
                    }
                }
                return;
            }
            HubFrame::PermissionsInspect(r) => {
                // Only a workspace the hub told about (rules or a session) and that lies
                // inside `allowed_roots`: the hub is not trusted with paths (SPEC §2.1).
                let folder = self
                    .workspace(&r.path)
                    .and_then(|p| self.folders.get(&p).map(|f| (p, f.list())));
                let env = folder.as_ref().map(|(p, _)| self.cfg.environment(p));
                let (perms, claude_dir) = (self.cfg.permissions.clone(), self.claude_dir.clone());
                self.fs_request(id, r.request_id, move || {
                    let (root, hqc) = folder.ok_or("path is not a workspace of this worker")?;
                    let env = env.ok_or("path is not a workspace of this worker")?;
                    Ok(ResultBody::Inspect(crate::permissions::inspect(
                        &perms,
                        &env.name,
                        &env.rules,
                        env.project_settings,
                        claude_dir.as_deref(),
                        &root,
                        hqc,
                        r.command.as_deref(),
                        r.tool.as_deref(),
                    )))
                });
                return;
            }
            HubFrame::WorkspaceCreate(c) => {
                // The outcome comes as `workspace.created`, also for a repeated request.
                self.link.reply(&id, ack(None));
                let mut known: Vec<PathBuf> = self.folders.keys().cloned().collect();
                known.extend(self.known.paths());
                self.workspaces.create(c, known);
                return;
            }
            HubFrame::WorkspaceInspect(r) => {
                let cfg = self.cfg.clone();
                self.fs_request(id, r.request_id, move || {
                    crate::workspaces::inspect(&cfg, &r.path).map(ResultBody::WorkspaceInspect)
                });
                return;
            }
            HubFrame::WorkspaceDelete(r) => {
                let ws = self.workspaces.clone();
                self.fs_request(id, r.request_id.clone(), move || {
                    ws.delete(&r).map(ResultBody::WorkspaceDelete)
                });
                return;
            }
            // SPEC 0.147: never with `session_secrets` off, whatever the hub sends.
            HubFrame::SecretPut(put) => {
                if !self.cfg.session_secrets {
                    tracing::warn!(session_id = %put.session_id, "secret.put refused: session_secrets is off");
                    self.link.reply(
                        &id,
                        wire_error(error_code::INVALID_FRAME, SECRETS_OFF, false),
                    );
                    return;
                }
                (
                    put.session_id,
                    Cmd::Secret {
                        id,
                        put: Box::new(put),
                    },
                )
            }
            HubFrame::WorkspaceKeys(r) => {
                let keys = self.workspace_keys(&r.path);
                self.fs_request(id, r.request_id, move || {
                    let keys = keys?;
                    keys.list()
                        .map(|keys| ResultBody::WorkspaceKeys(WorkspaceKeysResult { keys }))
                        .map_err(|e| format!("{e:#}"))
                });
                return;
            }
            HubFrame::WorkspaceKeyDelete(r) => {
                let keys = self.workspace_keys(&r.path);
                self.fs_request(id, r.request_id, move || {
                    let deleted = keys?.delete(&r.name).map_err(|e| format!("{e:#}"))?;
                    if deleted {
                        tracing::info!(path = %r.path, name = %r.name, "workspace ssh key forgotten");
                    }
                    Ok(ResultBody::WorkspaceKeyDeleted(WorkspaceKeyDeleteResult {
                        key_deleted: deleted,
                    }))
                });
                return;
            }
            // SPEC 0.185: the worker's own Claude Code signed in from hqc. Off the loop: the CLI
            // takes seconds, a sign-in minutes.
            HubFrame::ClaudeAuth(r) => {
                let (link, bin) = (self.link.clone(), self.claude_bin());
                tokio::spawn(async move {
                    let claude_auth = crate::claude_auth::status(&bin).await;
                    link.reply(
                        &id,
                        WorkerFrame::Result(RequestResult {
                            request_id: r.request_id,
                            body: ResultBody::ClaudeAuth(ClaudeAuthResult { claude_auth }),
                        }),
                    );
                });
                return;
            }
            // SPEC 0.236: what a model endpoint lists, for Settings to fill a provider.
            HubFrame::ProviderProbe(r) => {
                let (link, cfg) = (self.link.clone(), self.cfg.clone());
                tokio::spawn(async move {
                    let provider_probe = crate::provider_probe::probe(&cfg, &r.base_url).await;
                    link.reply(
                        &id,
                        WorkerFrame::Result(RequestResult {
                            request_id: r.request_id,
                            body: ResultBody::ProviderProbe(
                                hqc_proto::frame::ProviderProbeResult { provider_probe },
                            ),
                        }),
                    );
                });
                return;
            }
            // The entries `secret.put` with `vault` can name, listed for the owner to pick one:
            // off the loop, a locked `rbw` waits for the owner to unlock it. Never with
            // `session_secrets` or `vault` off, whatever the hub sends.
            HubFrame::VaultList(r) => {
                let (link, cfg) = (self.link.clone(), self.cfg.clone());
                tokio::spawn(async move {
                    let frame = if !cfg.session_secrets {
                        wire_error(error_code::INVALID_FRAME, SECRETS_OFF, false)
                    } else if !cfg.vault {
                        wire_error(error_code::INVALID_FRAME, VAULT_OFF, false)
                    } else {
                        match crate::vault::list(&cfg.rbw_bin).await {
                            Ok(vault_entries) => WorkerFrame::Result(RequestResult {
                                request_id: r.request_id,
                                body: ResultBody::VaultEntries(VaultListResult { vault_entries }),
                            }),
                            Err(e) => {
                                tracing::info!(request_id = %r.request_id, "vault.list refused: {e:#}");
                                wire_error(error_code::INVALID_FRAME, format!("{e:#}"), false)
                            }
                        }
                    };
                    link.reply(&id, frame);
                });
                return;
            }
            // A conversation file goes to another worker (design: move a session to another
            // worker): off the loop, a file is read or written for minutes.
            HubFrame::SessionTranscriptSize(r) => {
                let (t, env) = (self.transfers.clone(), self.transfer_env());
                tokio::spawn(async move { t.size(env, id, r).await });
                return;
            }
            HubFrame::SessionExport(r) => {
                let (t, env) = (self.transfers.clone(), self.transfer_env());
                let session = self.sessions.get(&r.session_id).map(|h| h.tx.clone());
                tokio::spawn(async move {
                    let running = async move {
                        let Some(tx) = session else {
                            return false;
                        };
                        let (reply, rx) = oneshot::channel();
                        // A session task that is gone runs nothing.
                        tx.send(Cmd::Running { reply }).is_ok() && rx.await.unwrap_or(false)
                    };
                    t.export(env, id, r, running).await
                });
                return;
            }
            HubFrame::SessionImport(r) => {
                let (t, env) = (self.transfers.clone(), self.transfer_env());
                tokio::spawn(async move { t.import(env, id, r).await });
                return;
            }
            HubFrame::SessionDropTranscript(r) => {
                let (t, env) = (self.transfers.clone(), self.transfer_env());
                tokio::spawn(async move { t.drop_copy(env, id, r).await });
                return;
            }
            HubFrame::ClaudeLogin(r) => {
                let (link, bin, logins) =
                    (self.link.clone(), self.claude_bin(), self.logins.clone());
                tokio::spawn(async move {
                    let frame = match logins.start(&bin).await {
                        Ok(login) => WorkerFrame::Result(RequestResult {
                            request_id: r.request_id,
                            body: ResultBody::ClaudeLogin(ClaudeLoginResult { login }),
                        }),
                        Err(e) => {
                            tracing::warn!("Claude Code sign-in not started: {e:#}");
                            wire_error(error_code::INVALID_FRAME, format!("{e:#}"), false)
                        }
                    };
                    link.reply(&id, frame);
                });
                return;
            }
            HubFrame::ClaudeLoginCode(r) => {
                let (link, bin, logins) =
                    (self.link.clone(), self.claude_bin(), self.logins.clone());
                tokio::spawn(async move {
                    let frame = match logins.code(&bin, &r.login_id, &r.code.0).await {
                        Ok(login_done) => WorkerFrame::Result(RequestResult {
                            request_id: r.request_id,
                            body: ResultBody::ClaudeLoginDone(ClaudeLoginDoneResult { login_done }),
                        }),
                        Err(e) => wire_error(error_code::INVALID_FRAME, format!("{e:#}"), false),
                    };
                    link.reply(&id, frame);
                });
                return;
            }
            // SPEC 0.313: the owner's button and ■ of a live card, answered at once with the common
            // `ack`, whether the worker runs the card or not.
            HubFrame::CardPress { card_id, id: press } => {
                self.link.cards().press(card_id, press);
                self.link.reply(&id, ack(None));
                return;
            }
            HubFrame::CardStop { card_id } => {
                self.link.cards().stop(card_id);
                self.link.reply(&id, ack(None));
                return;
            }
            HubFrame::ClaudeLoginCancel(r) => {
                let (link, logins) = (self.link.clone(), self.logins.clone());
                tokio::spawn(async move {
                    logins.cancel(&r.login_id).await;
                    link.reply(&id, ack(None));
                });
                return;
            }
            other => {
                tracing::debug!(?other, "frame not for the supervisor");
                return;
            }
        };
        match self.sessions.get(&session_id) {
            Some(h) => {
                let _ = h.tx.send(cmd);
            }
            None => {
                // After a worker restart the hub must send `session.start` before resending
                // inputs; until then the session is unknown here.
                tracing::warn!(%session_id, "frame for a session that was not started here");
                let err = wire_error(
                    error_code::UNKNOWN_SESSION,
                    "session is not started on this worker; send session.start first",
                    matches!(cmd, Cmd::Input { .. }),
                );
                if matches!(cmd, Cmd::Input { .. }) {
                    self.link.reply_input(session_id, None, &id_of(&cmd), err);
                } else {
                    self.link.reply(&id_of(&cmd), err);
                }
            }
        }
    }

    /// The keys kept for the workspace at hub path `path` (SPEC 0.147): with `session_secrets`
    /// on, and only for a folder inside `allowed_roots`.
    fn workspace_keys(&self, path: &str) -> Result<crate::secrets::WorkspaceKeys, String> {
        if !self.cfg.session_secrets {
            return Err(SECRETS_OFF.into());
        }
        let folder = self
            .workspace(path)
            .ok_or("path is not a folder inside allowed_roots")?;
        Ok(self.cfg.secrets.workspace(&folder))
    }

    /// A hub path as the canonical folder it names, if that is a folder inside
    /// `allowed_roots`.
    fn workspace(&self, path: &str) -> Option<PathBuf> {
        let p = Path::new(path);
        let c = p.canonical().ok()?;
        (p.is_absolute() && c.is_dir() && self.cfg.inside_roots(&c)).then_some(c)
    }

    fn remember(&self, folder: &Path) {
        if self.known.contains(folder) {
            return;
        }
        if let Err(e) = self.known.insert(folder) {
            tracing::error!(folder = %folder.display(), "known folders not saved: {e:#}");
        }
    }

    /// What a transfer frame needs of this worker.
    fn transfer_env(&self) -> crate::transfer::Env {
        crate::transfer::Env {
            link: self.link.clone(),
            mirror: self.mirror.clone(),
            roots: self.cfg.allowed_roots.clone(),
        }
    }

    /// Answer an `fs.*` request off the supervisor loop (a big folder takes a while to read):
    /// `result {request_id, ...}`, or `error {invalid_frame}` with the reason.
    fn fs_request(
        &self,
        id: String,
        request_id: String,
        f: impl FnOnce() -> Result<ResultBody, String> + Send + 'static,
    ) {
        let link = self.link.clone();
        tokio::spawn(async move {
            let r = tokio::task::spawn_blocking(f)
                .await
                .unwrap_or_else(|e| Err(format!("fs request failed: {e}")));
            let frame = match r {
                Ok(body) => WorkerFrame::Result(RequestResult { request_id, body }),
                Err(msg) => {
                    tracing::info!(%request_id, "fs request refused: {msg}");
                    wire_error(error_code::INVALID_FRAME, msg, false)
                }
            };
            link.reply(&id, frame);
        });
    }

    /// `title.request` (T24): a one-off `claude -p` outside every session ([`crate::title`]);
    /// `result {title}` or `error` (`retryable` when [`crate::title::MAX_CONCURRENT`] runs
    /// are busy).
    fn title_request(&self, id: String, r: TitleRequest) {
        let (link, titler) = (self.link.clone(), self.titler.clone());
        tokio::spawn(async move {
            let frame = match titler.title(&r.user_text, &r.agent_text).await {
                Ok(title) => {
                    tracing::info!(session_id = %r.session_id, %title, "session title");
                    WorkerFrame::Result(RequestResult {
                        request_id: r.request_id,
                        body: ResultBody::Title(TitleResult { title }),
                    })
                }
                Err(crate::title::TitleError::Busy) => {
                    tracing::info!(session_id = %r.session_id, "title.request refused: busy");
                    wire_error(error_code::INTERNAL, "title runs are busy", true)
                }
                Err(crate::title::TitleError::Failed(e)) => {
                    tracing::warn!(session_id = %r.session_id, "no session title: {e}");
                    wire_error(error_code::INTERNAL, e, false)
                }
            };
            link.reply(&id, frame);
        });
    }

    /// `mirror.set` (SPEC §9.2): only a folder inside `allowed_roots`; the hub is not
    /// trusted with paths (SPEC §2.1).
    fn mirror_set(&self, id: &str, m: hqc_proto::frame::MirrorSet) {
        let refuse = |msg: &str| {
            tracing::warn!(path = %m.workspace_path, "mirror.set refused: {msg}");
            self.link
                .reply(id, wire_error(error_code::INVALID_FRAME, msg, false));
        };
        let Some(mirror) = &self.mirror else {
            return refuse("the mirror is not configured on this worker");
        };
        let path = std::path::Path::new(&m.workspace_path);
        let canonical = match path.canonical() {
            Ok(p) if path.is_absolute() && p.is_dir() && self.cfg.inside_roots(&p) => p,
            // Stopping needs no check: the folder may be gone already.
            _ if !m.enabled => path.to_path_buf(),
            _ => return refuse("workspace_path is not a folder inside allowed_roots"),
        };
        let since = m
            .sessions
            .iter()
            .filter_map(|s| Some((s.runtime_session_id.parse().ok()?, s.since_ts)))
            .collect();
        let _ = mirror.cmds.send(MirrorCmd::Set {
            path: canonical,
            enabled: m.enabled,
            since,
        });
        self.link.reply(id, ack(None));
    }

    fn spawn_session(&self, spec: &StartSpec) -> SessionHandle {
        let (ev_tx, ev_rx) = mpsc::channel(ADAPTER_EVENT_BUFFER);
        let adapter = self.factory.create(spec, ev_tx);
        let (tx, rx) = mpsc::unbounded_channel();
        let (script_tx, script_asks) = mpsc::unbounded_channel();
        self.link
            .mcp()
            .register_hub_session(spec.session_id, HubStart::of(spec), script_tx);
        let busy = Arc::new(AtomicBool::new(false));
        let s = Session {
            busy: busy.clone(),
            id: spec.session_id,
            spec: spec.clone(),
            adapter,
            events: ev_rx,
            events_open: true,
            link: self.link.clone(),
            worker_artifacts: self.artifacts.clone(),
            skills: self.skills.clone(),
            roots: self.cfg.allowed_roots.clone(),
            mirror: self.mirror.clone(),
            idle_timeout: self.cfg.idle_timeout,
            slots: self.slots.clone(),
            max_sessions: self.cfg.max_sessions,
            slot: None,
            waiting_slot: false,
            forgotten: false,
            state: ProcessState::Stopped,
            runtime_session_id: None,
            title: None,
            commands: None,
            wake_at: None,
            permission_mode: None,
            asked_mode: spec.permission_mode,
            ask_refused: false,
            moving: None,
            process_decider: false,
            released: false,
            started_once: false,
            resume_requested: false,
            queue: VecDeque::new(),
            turn: None,
            injected: Vec::new(),
            subagents: 0,
            live: None,
            live_cleared: false,
            background_tasks: 0,
            background_quiet: false,
            side_pending: Vec::new(),
            mcp_pending: Vec::new(),
            token_rate: 0,
            foreground_calls: Vec::new(),
            activity: None,
            agent_cwd: None,
            agent_options: Vec::new(),
            stop_asked: false,
            stopped_by_move: 0,
            quiet_out: Vec::new(),
            stop_quiet: false,
            mode_cut: false,
            delivered: VecDeque::new(),
            script_asks,
            script_rules: Default::default(),
            claude_dir: self.claude_dir.clone(),
            script_card: None,
            script_waiting: VecDeque::new(),
            last_activity: Instant::now(),
        };
        SessionHandle {
            tx,
            busy,
            task: tokio::spawn(s.run(rx)),
            workspace: spec.workspace.clone(),
        }
    }
}

fn id_of(c: &Cmd) -> String {
    match c {
        Cmd::Start { id, .. }
        | Cmd::Input { id, .. }
        | Cmd::Stop { id, .. }
        | Cmd::Background { id, .. }
        | Cmd::StopTask { id, .. }
        | Cmd::LongRunNotes { id, .. }
        | Cmd::McpReconnect { id, .. }
        | Cmd::SideQuestion { id, .. }
        | Cmd::SubagentHistory { id, .. }
        | Cmd::Withdraw { id, .. }
        | Cmd::InputNow { id, .. }
        | Cmd::Kill { id, .. }
        | Cmd::PermissionMode { id, .. }
        | Cmd::Model { id, .. }
        | Cmd::AgentConfig { id, .. }
        | Cmd::Approval { id, .. }
        | Cmd::Clarify { id, .. }
        | Cmd::Secret { id, .. } => id.clone(),
        Cmd::Resync
        | Cmd::Release { .. }
        | Cmd::Held { .. }
        | Cmd::Running { .. }
        | Cmd::Shutdown => String::new(),
    }
}

/// The most of a subagent's transcript `session.subagent_history` reads, from its end: one runs
/// to 100 MB, and the client asks every 2 s while the history is open.
const SUBAGENT_TRANSCRIPT_TAIL: u64 = 4 * 1024 * 1024;

/// The most of a subagent's transcript read for its task, from its start: the task is the first
/// line of the file, which the tail read of [`SUBAGENT_TRANSCRIPT_TAIL`] does not reach.
const SUBAGENT_TASK_HEAD: u64 = 1024 * 1024;

/// The task of the subagent whose transcript is at `path` (`SubagentHistoryResult.task`): the
/// text blocks of the transcript's first line, when that is a `user` record that is not
/// `isMeta`, joined by a blank line and trimmed, cut at [`MAX_SUBAGENT_TASK`] bytes and then
/// ending "\n…". The file is opened as [`subagent_history`] opens it and read up to the end of
/// its first line, at most [`SUBAGENT_TASK_HEAD`] bytes; a first line that does not end within
/// them is none.
fn subagent_task(path: &Path) -> Option<String> {
    use hqc_claude_jsonl::Record;
    use std::io::{BufRead, BufReader, Read};
    let (f, size) = crate::mcp::attach::open_regular(path, u64::MAX).ok()?;
    let mut head = Vec::new();
    BufReader::new(f.take(SUBAGENT_TASK_HEAD))
        .read_until(b'\n', &mut head)
        .ok()?;
    let end = match head.last() {
        Some(b'\n') => head.len() - 1,
        _ if size <= SUBAGENT_TASK_HEAD => head.len(),
        _ => return None,
    };
    let Ok(Record::User(m)) = hqc_claude_jsonl::parse_line(&String::from_utf8_lossy(&head[..end]))
    else {
        return None;
    };
    if m.is_meta {
        return None;
    }
    let blocks = m.blocks();
    let parts: Vec<&str> = blocks
        .iter()
        .filter(|b| b["type"] == "text")
        .filter_map(|b| b["text"].as_str())
        .collect();
    let task = text(parts.join("\n\n").trim());
    if task.is_empty() {
        return None;
    }
    if task.len() <= MAX_SUBAGENT_TASK {
        return Some(task);
    }
    Some(format!("{}\n…", preview(&task, MAX_SUBAGENT_TASK)))
}

/// The answer to `session.subagent_history` from the subagent's transcript at `path`, its
/// events in session `session` ([`crate::mirror::map::subagent_events`]). The file is opened as
/// `hqc_attach` opens one (no symlink in its last component, a regular file: a FIFO would hang
/// the blocking thread), and only its last [`SUBAGENT_TRANSCRIPT_TAIL`] bytes are read, the
/// line cut at their start left out and `truncated` set. No such file, no events. Only the events
/// before event `before` are taken, none and `truncated` when it is not among them. When event
/// `after` is among the events taken, only the ones after it, with `continues` and not
/// `truncated`. A whole page of a read without `before` carries the subagent's `task`
/// ([`subagent_task`]).
fn subagent_history(
    path: Option<PathBuf>,
    session: Uuid,
    after: Option<Uuid>,
    before: Option<Uuid>,
) -> SubagentHistoryResult {
    use std::io::{Read, Seek, SeekFrom};
    let mut bytes = Vec::new();
    let mut cut = false;
    if let Some(Ok((mut f, size))) = path
        .as_deref()
        .map(|p| crate::mcp::attach::open_regular(p, u64::MAX))
    {
        cut = size > SUBAGENT_TRANSCRIPT_TAIL;
        let read = f
            .seek(SeekFrom::Start(
                size.saturating_sub(SUBAGENT_TRANSCRIPT_TAIL),
            ))
            .and_then(|_| f.take(SUBAGENT_TRANSCRIPT_TAIL).read_to_end(&mut bytes));
        if read.is_err() {
            bytes.clear();
        } else if cut {
            let start = bytes
                .iter()
                .position(|&b| b == b'\n')
                .map_or(bytes.len(), |i| i + 1);
            bytes.drain(..start);
        }
    }
    let (mut events, truncated) =
        crate::mirror::map::subagent_events(&String::from_utf8_lossy(&bytes), before);
    // The client holds the page up to `after`; the ids come from the records' uuids, so the
    // same event has the same id in every read.
    let at = after.and_then(|a| events.iter().rposition(|e| e.event_id == a));
    if let Some(i) = at {
        events.drain(..=i);
    }
    for e in &mut events {
        e.session_id = session;
        e.author = hqc_proto::event::Author::Agent { id: session };
    }
    let task = if at.is_none() && before.is_none() {
        path.as_deref().and_then(subagent_task)
    } else {
        None
    };
    SubagentHistoryResult {
        events,
        truncated: at.is_none() && (truncated || cut),
        continues: at.is_some(),
        task,
    }
}

/// What [`Session::write_into_turn`] did with an input.
enum Injected {
    Written,
    /// The turn ended meanwhile: nothing written, the input is given back.
    Waits(Box<Queued>),
    /// The attachments or the write failed: the hub has the error.
    Failed,
}

struct Queued {
    /// Id of the latest `session.input` frame carrying this input; the ack answers it.
    frame_id: String,
    input: SessionInput,
    /// Times this input ended a turn without being taken and went back to the queue.
    requeued: u8,
    /// A Stop came while it waited, or the hub asked for it (`session.input.quiet`): it is
    /// written into the agent's history without a turn ([`Session::write_quiet`]), never as an
    /// input of a turn.
    quiet: bool,
}

struct Turn {
    frame_id: String,
    input: SessionInput,
    accepted: bool,
    requeued: u8,
    /// An `hqc_ask` that was written into a running turn (it got the header of one that joined,
    /// [`peer::header`]) and became this turn, which the runtime ran next with the input before
    /// it: its ack is `joined` all the same (SPEC 0.302), since the turn's final message answers
    /// the last input the runtime took, not this one.
    joined_ask: bool,
}

/// The input is the `/compact` command, with or without arguments (Claude Code ends the command's
/// name at any whitespace). Only an input with no peer header and no `peer_prefix` reaches the
/// CLI as a command; with either in front of it the text is a plain message.
fn is_compact(input: &SessionInput) -> bool {
    input.peer.is_none()
        && input.peer_prefix.is_empty()
        && input
            .text
            .trim()
            .strip_prefix("/compact")
            .is_some_and(|r| r.is_empty() || r.starts_with(char::is_whitespace))
}

mod script;

struct Session {
    /// [`Session::working`], for a drain of the supervisor.
    busy: Arc<AtomicBool>,
    id: Uuid,
    spec: StartSpec,
    adapter: Box<dyn Adapter>,
    events: mpsc::Receiver<AdapterEvent>,
    events_open: bool,
    link: HubLink,
    /// The worker's client, under no session's limits: [`Session::artifacts`] and
    /// [`inbox::prepare`] put the spec's on.
    worker_artifacts: ArtifactClient,
    skills: Arc<crate::hub_skills::HubSkills>,
    /// `allowed_roots` of the worker config: `.hqc/` is added to a git exclude file only
    /// inside them (SPEC §14).
    roots: Vec<std::path::PathBuf>,
    /// The mirror's projects folder and state: a moved session's transcript is moved there
    /// ([`crate::mirror::relocate`]); `None`: transcripts are not moved.
    mirror: Option<MirrorHandle>,
    idle_timeout: Option<Duration>,
    slots: Arc<Semaphore>,
    max_sessions: usize,
    /// Held while the agent process runs.
    slot: Option<OwnedSemaphorePermit>,
    /// The agent waits for a slot (#41): `max_sessions` agents run, so it starts when one of
    /// them stops, its inputs held until then; nothing is stopped to make room.
    waiting_slot: bool,
    /// The hub deleted the session (`session.kill.forget`).
    forgotten: bool,
    state: ProcessState,
    runtime_session_id: Option<String>,
    /// The runtime's title of the session, repeated in every `session.state`.
    title: Option<String>,
    /// The runtime's slash commands, repeated in every `session.state` like `title`.
    commands: Option<Vec<hqc_proto::frame::SlashCommand>>,
    /// When the wakeup the agent armed is due ([`AdapterEvent::Wakeup`]): idle unload waits
    /// for it.
    wake_at: Option<Instant>,
    /// The permission mode the agent runs in (T38): the one it was started or switched
    /// with, then what the runtime reports; repeated in every `session.state`.
    permission_mode: Option<PermissionMode>,
    /// The mode last asked of the running process: its start flag or our last switch. The
    /// session's own mode is `spec.permission_mode`; they differ after a refused switch.
    asked_mode: PermissionMode,
    /// The last switch was refused: the next ask goes to the process even for `asked_mode`,
    /// since the adapter may have taken the refused mode as the one asked for (SPEC 0.364).
    ask_refused: bool,
    /// A `session.start` with another folder that came while the agent ran (a move, SPEC
    /// §5.3): the next process starts with it.
    moving: Option<Box<StartSpec>>,
    /// The running process was started with the decider's tools alone (SPEC 0.336): what a
    /// decider switch compares with, and what lets the hub's request to an approver in.
    process_decider: bool,
    /// Stopped for that writer: `locked_by: vscode` until the next `session.start`.
    released: bool,
    started_once: bool,
    /// The last `session.start` had `mode: resume` (SPEC §5.3).
    resume_requested: bool,
    queue: VecDeque<Queued>,
    turn: Option<Turn>,
    /// Inputs written into the running turn and not accepted yet, in `seq` order.
    injected: Vec<Queued>,
    /// The runtime's count of running subagents, repeated in every `session.state`.
    subagents: u32,
    /// The last `subagents.live` list sent, unless it was empty, and when: sent again on every
    /// connect, its run times counted then.
    live: Option<(Vec<hqc_proto::event::LiveSubagent>, Instant)>,
    /// The last list sent was empty and came after a non-empty one: sent again on every connect
    /// until a non-empty one or the process's stop, since the hub keeps the last non-empty list
    /// while a background task runs, and one lost with the link would stay.
    live_cleared: bool,
    /// The background tasks the runtime lists ([`AdapterEvent::BackgroundTasks`]), repeated
    /// in every `session.state`.
    background_tasks: u32,
    /// Every subagent and background task has its long-run notes off
    /// ([`AdapterEvent::BackgroundQuiet`]), repeated in every `session.state`.
    background_quiet: bool,
    /// The side questions asked of the process and not answered yet, by the `event_id` of
    /// their `side.question`: idle unload waits for them, and a process that ends answers them
    /// with an error.
    side_pending: Vec<Uuid>,
    /// The hub's requests to reconnect an MCP server that the runtime has not answered, by
    /// their frame id.
    mcp_pending: Vec<String>,
    /// The last `tokens.rate` sent.
    token_rate: u32,
    /// The calls the runtime runs in the foreground ([`AdapterEvent::ForegroundCalls`]),
    /// repeated in every `session.state`.
    foreground_calls: Vec<String>,
    /// What the agent waits on ([`AdapterEvent::Activity`]), repeated in every `session.state`.
    activity: Option<hqc_proto::frame::Activity>,
    /// Where the process works when that is not the session's work directory
    /// ([`AdapterEvent::Cwd`]), repeated in every `session.state`.
    agent_cwd: Option<String>,
    /// What the agent offers for its model and thinking level ([`AdapterEvent::AgentOptions`]),
    /// repeated in every `session.state`.
    agent_options: Vec<hqc_proto::frame::AgentOption>,
    /// A `session.stop` came since the last end of a turn: an input the runtime drops then
    /// was cancelled by the person, not lost ([`Session::end_turn`]).
    stop_asked: bool,
    /// The background tasks a move stopped with the process; told to the agent with its input
    /// until the runtime takes one ([`Session::prepared`]).
    stopped_by_move: u32,
    /// Inputs written quiet ([`Session::write_quiet`]) that the runtime has not taken yet.
    quiet_out: Vec<Queued>,
    /// The owner's Stop is ending the turn that ran (SPEC 0.231): nothing new goes into it, and
    /// what the runtime drops from it is written quiet at its end ([`Session::end_turn`]).
    stop_quiet: bool,
    /// A permission mode switch is stopping the turn that ran ([`Session::cut_turn_for_mode`]):
    /// nothing goes into it or is handed to the runtime before its end, which starts the next
    /// turn in the new mode.
    mode_cut: bool,
    /// Inputs the runtime took, with how.
    delivered: VecDeque<(Uuid, Taken)>,
    /// The calls the session's scripts make to the hub's MCP servers, for it to decide (SPEC
    /// 0.321); the daemon puts them here through [`HubLink::mcp`].
    script_asks: mpsc::UnboundedReceiver<ScriptAsk>,
    /// What the owner allowed for the session on cards of its scripts.
    script_rules: crate::adapter::claude_code::rules::SessionRules,
    /// Claude Code's config folder, for the user's settings a script's call is held to.
    claude_dir: Option<PathBuf>,
    /// The permission card open for a script's call.
    script_card: Option<script::ScriptCard>,
    /// The scripts' calls behind that card.
    script_waiting: VecDeque<ScriptAsk>,
    last_activity: Instant,
}

impl Session {
    async fn run(mut self, mut cmds: mpsc::UnboundedReceiver<Cmd>) {
        loop {
            self.busy.store(self.working(), Ordering::Relaxed);
            let idle_deadline = self.idle_deadline();
            tokio::select! {
                c = cmds.recv() => {
                    // A reconnect and a holder of some transcript (any Claude Code on the
                    // machine) are the worker's news, not this agent's work: a `Held` of its
                    // own transcript releases it anyway.
                    if !matches!(
                        c,
                        Some(Cmd::Resync | Cmd::Held { .. } | Cmd::Running { .. })
                    ) {
                        self.last_activity = Instant::now();
                    }
                    match c {
                        Some(Cmd::Shutdown) | None => {
                            self.kill_process("worker shutdown").await;
                            break;
                        }
                        Some(c) => self.on_cmd(c).await,
                    }
                }
                // `None` only once the session is forgotten, and the branch is off then.
                Some(ask) = self.script_asks.recv() => self.on_script_ask(ask),
                () = script::card_gone(self.script_card.as_mut().map(|c| &mut c.reply)) => {
                    self.script_card_gone();
                }
                ev = self.events.recv(), if self.events_open => {
                    self.last_activity = Instant::now();
                    match ev {
                        Some(ev) => self.on_event(ev).await,
                        None => self.events_open = false,
                    }
                }
                p = self.slots.clone().acquire_owned(), if self.waiting_slot => {
                    if let Ok(p) = p {
                        self.slot = Some(p);
                        self.waiting_slot = false;
                        tracing::info!(session_id = %self.id, "a slot freed up, starting the agent");
                        match self.ensure_running().await {
                            Ok(()) => self.pump().await,
                            Err(e) if waits(&e) => {}
                            Err(e) => self.fail_queue(&e),
                        }
                    }
                }
                _ = sleep_until_opt(idle_deadline), if idle_deadline.is_some() => {
                    tracing::info!(session_id = %self.id, "idle timeout, stopping the agent");
                    self.close_process("idle timeout").await;
                }
            }
        }
        // Events the adapter emitted while being killed.
        while let Ok(ev) = self.events.try_recv() {
            self.on_event(ev).await;
        }
    }

    /// Whether the agent does something a stop would cut: a turn, its own or ours, input that
    /// waits for it, a background subagent or command (they outlive the turn and may be silent
    /// for long, a build), a side question, an MCP server's reconnect, a mode switch under way.
    /// Armed wakeups and cron jobs are not work: they may wait for hours.
    fn working(&self) -> bool {
        !self.queue.is_empty()
            || (self.state == ProcessState::Running
                && (self.turn.is_some()
                    || self.adapter.runs_own_turn()
                    || !self.injected.is_empty()
                    || !self.quiet_out.is_empty()
                    || self.subagents > 0
                    || self.background_tasks > 0
                    || !self.side_pending.is_empty()
                    || !self.mcp_pending.is_empty()))
    }

    fn idle_deadline(&self) -> Option<Instant> {
        let t = self.idle_timeout?;
        // An armed wakeup and a cron job die with the process: the agent is idle from the latest
        // of their times on (a job without a known next fire holds nothing).
        (self.state == ProcessState::Running && !self.working()).then(|| {
            let crons = self.live.iter().flat_map(|(rows, at)| {
                rows.iter()
                    .filter(|r| r.kind == Some(LiveKind::Cron))
                    .filter_map(move |r| r.due_in_ms.map(|d| *at + Duration::from_millis(d)))
            });
            self.wake_at
                .into_iter()
                .chain(crons)
                .fold(self.last_activity, Instant::max)
                + t
        })
    }

    async fn on_cmd(&mut self, c: Cmd) {
        match c {
            Cmd::Start {
                id,
                spec,
                mode,
                no_wait,
            } => {
                if self.state != ProcessState::Stopped {
                    // The hub issued a new token with this start (SPEC §5.3): the running
                    // agent's MCP calls carry it from now on (the frame's handler gave it to
                    // [`McpCalls`](crate::mcp::McpCalls)), and so does its next process.
                    self.spec.session_token = spec.session_token.clone();
                    // Switches the worker missed while it was offline (T38).
                    self.switch_mode(spec.permission_mode, spec.approver).await;
                    // A move below carries the flag (`take_move`).
                    let decider = spec.decider;
                    self.switch_model(spec.model.clone()).await;
                    self.switch_agent_config(spec.agent_config.clone()).await;
                    // Another folder is a move (SPEC §5.3): the agent goes there once no turn
                    // and no subagent runs; the same folder again cancels a move still waiting.
                    let moving = spec.workdir != self.spec.workdir;
                    if moving {
                        tracing::info!(session_id = %self.id, workdir = %spec.workdir.display(), "session.start with another folder; the agent moves there after its turn and subagents");
                    } else if *spec != self.spec {
                        tracing::warn!(session_id = %self.id, "session.start for a running agent; keeping the running one");
                    }
                    self.moving = moving.then_some(spec);
                    self.switch_decider(decider);
                    self.link.reply(&id, ack(None));
                    self.restart_for_move().await;
                    // What waited for the move goes to the new process, or, the move
                    // cancelled, to this one.
                    self.pump().await;
                    return;
                }
                self.moving = None;
                self.spec = *spec;
                self.resume_requested = mode == StartMode::Resume;
                // A takeover (SPEC §9.3): the hub decided this worker runs the session again.
                self.released = false;
                // A start nothing waits on (a side question, SPEC 0.232; a prepared session) is not
                // worth a line: with no free slot the session is not put in one and the feed says
                // nothing; its settings are kept for the next start, and a side question that
                // follows is answered with an error.
                if no_wait && self.slot.is_none() && self.slots.available_permits() == 0 {
                    tracing::info!(session_id = %self.id, max_sessions = self.max_sessions, "no free slot for a start that does not wait; the agent is not started");
                    self.link.reply(&id, ack(None));
                    return;
                }
                match self.ensure_running().await {
                    Ok(()) => {
                        self.link.reply(&id, ack(None));
                        self.pump().await;
                    }
                    // Taken: the agent starts when a slot frees up (#41).
                    Err(e) if waits(&e) => self.link.reply(&id, ack(None)),
                    Err(e) => {
                        self.link.reply(&id, start_failed(&e));
                        self.fail_queue(&e);
                    }
                }
            }
            Cmd::Input { id, input } => self.on_input(id, input).await,
            Cmd::Stop { id, quiet } => {
                // Also with no turn of ours: the runtime may run one it started by itself
                // (Claude Code after a background task's end); the adapter knows.
                let turn = self.turn.is_some() || self.adapter.runs_own_turn();
                if self.state == ProcessState::Running {
                    // The owner's Stop of a turn writes what waits into the history (SPEC
                    // 0.231); any other stop is the plain one.
                    let quiet = quiet && turn;
                    // With no turn the flag would outlive the Stop and make the end of a later
                    // turn treat its dropped inputs as cancelled.
                    self.stop_asked = turn;
                    let r = if quiet {
                        self.adapter.stop_quiet().await
                    } else {
                        self.adapter.stop().await
                    };
                    if let Err(e) = r {
                        tracing::warn!(session_id = %self.id, "stop failed: {e:#}");
                        self.link.reply(
                            &id,
                            wire_error(error_code::INTERNAL, format!("{e:#}"), true),
                        );
                        return;
                    }
                    if quiet {
                        // What waits now is what the Stop is for; what comes later is not.
                        self.stop_quiet = true;
                        for q in std::mem::take(&mut self.queue) {
                            self.mark_quiet(q);
                        }
                    } else if turn {
                        // The hub ends the process once the turn has ended (a pause, a move to
                        // another worker). An input handed over at that end would stand in the
                        // agent's history and, still `pending` in the hub, come again: it is the
                        // hub's to send after the resume. A quiet one (an owner's Stop marked it,
                        // or the hub sent it so) is no input of a turn and stays.
                        self.queue.retain(|q| q.quiet);
                    }
                }
                self.link.reply(&id, ack(None));
            }
            Cmd::Background { id, call_id } => {
                if self.state == ProcessState::Running {
                    if let Err(e) = self.adapter.background(&call_id).await {
                        tracing::warn!(session_id = %self.id, "background failed: {e:#}");
                        self.link.reply(
                            &id,
                            wire_error(error_code::INTERNAL, format!("{e:#}"), false),
                        );
                        return;
                    }
                }
                self.link.reply(&id, ack(None));
            }
            Cmd::StopTask { id, task_id } => {
                if self.state == ProcessState::Running {
                    if let Err(e) = self.adapter.stop_task(&task_id).await {
                        tracing::warn!(session_id = %self.id, "stop_task failed: {e:#}");
                        self.link.reply(
                            &id,
                            wire_error(error_code::INTERNAL, format!("{e:#}"), false),
                        );
                        return;
                    }
                }
                self.link.reply(&id, ack(None));
            }
            Cmd::LongRunNotes { id, task_id, on } => {
                if self.state == ProcessState::Running {
                    if let Err(e) = self.adapter.long_run_notes(&task_id, on).await {
                        tracing::warn!(session_id = %self.id, "long_run_notes failed: {e:#}");
                        self.link.reply(
                            &id,
                            wire_error(error_code::INTERNAL, format!("{e:#}"), false),
                        );
                        return;
                    }
                }
                self.link.reply(&id, ack(None));
            }
            Cmd::McpReconnect { id, server } => {
                if self.state != ProcessState::Running {
                    self.link.reply(&id, not_running());
                    return;
                }
                // The answer comes as `AdapterEvent::McpReconnected`: the session's loop does
                // not wait for it.
                self.mcp_pending.push(id.clone());
                if let Err(e) = self.adapter.mcp_reconnect(&id, &server).await {
                    tracing::warn!(session_id = %self.id, "mcp_reconnect failed: {e:#}");
                    self.mcp_pending.retain(|p| *p != id);
                    self.link.reply(
                        &id,
                        wire_error(error_code::INTERNAL, format!("{e:#}"), false),
                    );
                }
            }
            Cmd::SideQuestion {
                id,
                event_id,
                question,
                history,
            } => {
                self.on_side_question(event_id, &question, &history).await;
                self.link.reply(&id, ack(None));
            }
            Cmd::SubagentHistory {
                id,
                request_id,
                task_id,
                after,
                before,
            } => {
                // Off the session's loop: a subagent's transcript runs to megabytes.
                let path = self.adapter.subagent_transcript(&task_id);
                let (link, session) = (self.link.clone(), self.id);
                tokio::spawn(async move {
                    let history = tokio::task::spawn_blocking(move || {
                        subagent_history(path, session, after, before)
                    })
                    .await
                    .unwrap_or_else(|_| SubagentHistoryResult {
                        events: vec![],
                        truncated: false,
                        continues: false,
                        task: None,
                    });
                    link.reply(
                        &id,
                        WorkerFrame::Result(RequestResult {
                            request_id,
                            body: ResultBody::SubagentHistory(history),
                        }),
                    );
                });
            }
            Cmd::Withdraw {
                id,
                request_id,
                event_id,
            } => match self.withdraw(event_id).await {
                Ok(withdrawn) => self.link.reply(
                    &id,
                    WorkerFrame::Result(RequestResult {
                        request_id,
                        body: ResultBody::InputWithdrawn(InputWithdrawnResult { withdrawn }),
                    }),
                ),
                Err(e) => {
                    tracing::warn!(session_id = %self.id, %event_id, "withdraw failed: {e:#}");
                    self.link.reply(
                        &id,
                        wire_error(error_code::INTERNAL, format!("{e:#}"), false),
                    );
                }
            },
            Cmd::InputNow {
                id,
                request_id,
                event_id,
            } => {
                match self.input_now(event_id).await {
                    Ok(Some(sent_now)) => self.link.reply(
                        &id,
                        WorkerFrame::Result(RequestResult {
                            request_id,
                            body: ResultBody::InputNow(InputNowResult { sent_now }),
                        }),
                    ),
                    Ok(None) => self.link.reply(
                        &id,
                        not_now("no turn takes input now, or the agent waits for an answer"),
                    ),
                    Err(e) => {
                        tracing::warn!(session_id = %self.id, %event_id, "input_now failed: {e:#}");
                        self.link.reply(
                            &id,
                            wire_error(error_code::INTERNAL, format!("{e:#}"), false),
                        );
                    }
                }
                // A question of the agent that came while the message was out of the runtime
                // refuses it at once, not in the turn: the message answers the question.
                self.pump().await;
            }
            Cmd::Kill { id, forget } => {
                // The hub would answer a state of a session it deleted with another kill.
                self.forgotten = forget;
                // Queued inputs stay `pending` in the hub and come again after `hello`.
                self.queue.clear();
                // Nothing running: the process may exit by itself and report what it could
                // not write; with work going on it is killed.
                if self.quiet() {
                    self.close_process("session.kill").await;
                } else {
                    self.kill_process("session.kill").await;
                }
                self.link.reply(&id, ack(None));
            }
            Cmd::PermissionMode {
                id,
                mode,
                approver,
                decider,
                restart_turn,
            } => {
                self.switch_mode(mode, approver).await;
                let cut = restart_turn && self.cut_turn_for_mode().await;
                self.switch_decider(decider);
                self.restart_for_move().await;
                self.link
                    .reply(&id, if cut { turn_cut_ack() } else { ack(None) });
            }
            Cmd::Model { id, model } => {
                self.switch_model(model).await;
                self.link.reply(&id, ack(None));
            }
            Cmd::AgentConfig { id, config } => {
                self.switch_agent_config(config).await;
                self.link.reply(&id, ack(None));
            }
            Cmd::Approval {
                id,
                request_id,
                option_id,
                message,
            } => {
                // A script's call asked (SPEC 0.321): the runtime knows no such request.
                let r = match self.script_answer(&request_id, &option_id, message.as_deref()) {
                    Some(r) => r,
                    None => {
                        self.adapter
                            .answer_approval(&request_id, &option_id, message.as_deref())
                            .await
                    }
                };
                self.reply_result(&id, r);
                // The runtime asks nothing more: what waits may go into the turn.
                self.pump().await;
            }
            Cmd::Clarify {
                id,
                request_id,
                answers,
                action,
            } => {
                let r = self
                    .adapter
                    .answer_clarify(&request_id, &answers, action)
                    .await;
                self.reply_result(&id, r);
                self.pump().await;
            }
            Cmd::Secret { id, put } => {
                let frame = match self.put_secret(&put).await {
                    Ok(secret) => {
                        let what = if put.kind == hqc_proto::frame::SecretKind::Share {
                            "secret shared with the owner"
                        } else {
                            "secret given to the agent"
                        };
                        tracing::info!(session_id = %self.id, kind = ?put.kind, name = %put.name, remembered = secret.remembered, "{what}");
                        WorkerFrame::Result(RequestResult {
                            request_id: put.request_id.clone(),
                            body: ResultBody::Secret(SecretPutResult { secret }),
                        })
                    }
                    Err(e) => {
                        tracing::info!(session_id = %self.id, kind = ?put.kind, name = %put.name, "secret.put refused: {e:#}");
                        wire_error(error_code::INVALID_FRAME, format!("{e:#}"), false)
                    }
                };
                self.link.reply(&id, frame);
            }
            Cmd::Resync => {
                self.send_state();
                // A list sent while disconnected was lost; the next one may come only with
                // the subagent's next step. Its age is added to the run times, those of a
                // Workflow's running agents too, and taken off the time to a fire.
                if let Some((agents, at)) = &self.live {
                    let age = u64::try_from(at.elapsed().as_millis()).unwrap_or(u64::MAX);
                    let mut agents = agents.clone();
                    for a in &mut agents {
                        a.duration_ms = a.duration_ms.saturating_add(age);
                        a.due_in_ms = a.due_in_ms.map(|d| d.saturating_sub(age));
                        for g in a.workflow.iter_mut().flat_map(|w| &mut w.agents) {
                            if g.state == WorkflowAgentState::Running {
                                g.duration_ms = g.duration_ms.map(|d| d.saturating_add(age));
                            }
                        }
                    }
                    self.live_subagents(agents);
                } else if self.live_cleared {
                    self.live_subagents(vec![]);
                }
                // So was a rate; the hub dropped the session's rate when the link went, so a
                // rate above 0 is sent again.
                if self.token_rate != 0 {
                    self.tokens_rate(self.token_rate);
                }
            }
            Cmd::Release { runtime_session_id } => {
                if self.runs(runtime_session_id) {
                    tracing::info!(session_id = %self.id, %runtime_session_id, "session continued elsewhere; releasing it now");
                    self.release().await;
                }
            }
            Cmd::Held { runtime_session_id } => {
                if self.runs(runtime_session_id) && self.state != ProcessState::Stopped {
                    tracing::info!(session_id = %self.id, %runtime_session_id, "the session was opened outside hqc; releasing it now");
                    self.release().await;
                }
            }
            Cmd::Running { reply } => {
                let _ = reply.send(
                    self.state != ProcessState::Stopped
                        || !self.queue.is_empty()
                        || self.waiting_slot,
                );
            }
            Cmd::Shutdown => unreachable!("handled in run"),
        }
    }

    /// Whether `runtime_session_id` is the transcript this session runs.
    fn runs(&self, runtime_session_id: Uuid) -> bool {
        self.runtime_session_id
            .as_deref()
            .or(self.spec.runtime_session_id.as_deref())
            == Some(runtime_session_id.to_string().as_str())
    }

    /// Run in `mode` from now on (T38): the next start takes it from the spec, a running
    /// agent switches at once, mid-turn too (Claude Code applies it to its next permission
    /// check; a runtime that applies it only from its next turn has that turn stopped,
    /// [`Session::cut_turn_for_mode`]). A runtime that refuses keeps its mode until its next start;
    /// `session.state` says which mode it runs.
    ///
    /// With `approver` (SPEC 0.300) the session's requests go to an approver session: the
    /// runtime runs in `mode` as ever; the flag decides where a forwarded request goes
    /// (`approver_mode`).
    async fn switch_mode(&mut self, mode: PermissionMode, approver: bool) {
        let mode = crate::config::auto_off_provider(self.id, mode, self.spec.provider.is_some());
        if self.spec.permission_mode == mode && self.spec.approver == approver {
            return;
        }
        tracing::info!(session_id = %self.id, mode = mode.as_str(), approver, "permission mode switched");
        self.spec.permission_mode = mode;
        self.spec.approver = approver;
        if self.state == ProcessState::Stopped {
            return;
        }
        // A runtime that cannot switch now runs a new process in the mode: at once when it is
        // idle (no turn of ours, none of the runtime's own), else once the turn is over (`pump`
        // asks again then and restarts on a refusal).
        if !self.ask_runtime(mode).await && self.turn.is_none() && !self.adapter.runs_own_turn() {
            self.restart_in_mode("the runtime cannot switch").await;
            self.pump().await;
        }
    }

    /// The mode just switched does not reach the turn that runs (the runtime applies it from
    /// its next turn: [`Adapter::turn_keeps_mode`]): that turn is stopped as by a plain Stop,
    /// and the hub's note, which the ack with `turn_cut` makes it send, starts the next one in
    /// the new mode. Until the stop ends the turn nothing is written into it or handed over
    /// ([`Session::mode_cut`]). `true`: the turn was stopped.
    async fn cut_turn_for_mode(&mut self) -> bool {
        if self.state != ProcessState::Running
            || !(self.turn.is_some() || self.adapter.runs_own_turn())
            || self.mode_cut
            || self.stop_quiet
            || self.stop_asked
            || !self.adapter.turn_keeps_mode(self.spec.permission_mode)
        {
            return false;
        }
        match self.adapter.stop().await {
            Ok(()) => {
                self.mode_cut = true;
                true
            }
            Err(e) => {
                tracing::warn!(session_id = %self.id, "the turn was not stopped for a mode switch: {e:#}");
                false
            }
        }
    }

    /// Become an approver or stop being one (SPEC 0.336). The agent's tools are fixed at its
    /// start, so a running process is restarted with them as a move is
    /// ([`Session::restart_for_move`], in the same folder): once no turn and no subagent runs,
    /// and no request to an approver reaches the old process meanwhile. The caller restarts. Compared with what
    /// the running process started with, so a `session.start` that cancels a waiting move does
    /// not cancel the switch with it. Only Claude Code's tools can be cut down.
    fn switch_decider(&mut self, decider: bool) {
        if decider && self.spec.runtime != Runtime::ClaudeCode {
            tracing::warn!(session_id = %self.id, "decider asked for a runtime that cannot be one; ignored");
            return;
        }
        if self.spec.decider != decider {
            tracing::info!(session_id = %self.id, decider, "approver's tools switched");
            self.spec.decider = decider;
        }
        if self.state != ProcessState::Stopped
            && self.process_decider != decider
            && self.moving.is_none()
        {
            tracing::info!(session_id = %self.id, decider, "the agent restarts with the approver's tools switched once idle");
            self.moving = Some(Box::new(self.spec.clone()));
        }
    }

    /// SPEC 0.336: the hub's request to an approver goes only into a process started with the
    /// decider's tools. `true`: queued input `at` is such a request and may not go now — the
    /// session becomes a decider and its process restarts once idle (the input keeps its place
    /// and waits for that, [`Session::waits_for_move`]), or, on a runtime that cannot be one, the
    /// input is refused, and the hub gives the request to the owner.
    fn approval_held(&mut self, at: usize) -> bool {
        if self.queue[at].input.approval.is_none() || self.process_decider {
            return false;
        }
        if self.spec.runtime != Runtime::ClaudeCode {
            if let Some(q) = self.queue.remove(at) {
                tracing::warn!(session_id = %self.id, event_id = %q.input.event_id, "approval request refused: the runtime cannot be a decider");
                self.reply_input(
                    &q.frame_id,
                    wire_error(
                        error_code::INVALID_FRAME,
                        "an approver must be a Claude Code session: this runtime's tools cannot be cut down to the decider's",
                        false,
                    ),
                );
            }
            return true;
        }
        self.switch_decider(true);
        true
    }

    /// Run `model` from now on: the next start takes it from the spec, a running agent
    /// switches at once, mid-turn too. `None`, the runtime's default, has no name to switch
    /// to: a running agent takes it at its next start. A runtime that refuses keeps its model
    /// until then too.
    /// `secret.put` for this session's running agent (SPEC §14, since 0.147). The error is
    /// what the hub shows the owner; it never carries the value, the key or the passphrase.
    async fn put_secret(&mut self, put: &SecretPut) -> anyhow::Result<SecretOutcome> {
        use hqc_proto::frame::SecretKind;
        let Some(allowed) = self.spec.secrets.clone() else {
            anyhow::bail!(
                "this session takes no secrets: session_secrets is off or it is not a Claude Code session"
            );
        };
        let Some(proc) = self.adapter.secrets() else {
            anyhow::bail!("the agent is not running: give it once it runs");
        };
        if put.vault_field.is_some() && put.vault.is_none() {
            anyhow::bail!("vault_field needs a vault entry");
        }
        // A vault entry is read here, by this machine's `rbw`: the value never came from the hub.
        let vaulted = match put.vault.as_deref() {
            None => None,
            Some(entry) => {
                let Some(rbw) = &allowed.rbw else {
                    anyhow::bail!(VAULT_OFF);
                };
                if put.kind == SecretKind::SshKeygen {
                    anyhow::bail!("ssh_keygen takes no vault entry");
                }
                if put.kind == SecretKind::Share {
                    anyhow::bail!("share takes no vault entry");
                }
                if put.value.is_some() {
                    anyhow::bail!("give the value or the vault entry, not both");
                }
                hqc_proto::frame::check_vault_entry(entry).map_err(anyhow::Error::msg)?;
                let field = put.vault_field.as_deref();
                if let Some(f) = field {
                    hqc_proto::frame::check_vault_field(f).map_err(anyhow::Error::msg)?;
                }
                tracing::info!(session_id = %self.id, %entry, ?field, "reading a secret from Vaultwarden");
                Some(
                    crate::vault::read_for(rbw, entry, field, put.kind == SecretKind::SshKey)
                        .await
                        .map_err(|e| {
                            // Typing the value does not get past a refusal of the entry itself.
                            if e.is::<crate::vault::Refused>() {
                                e
                            } else {
                                anyhow::anyhow!("{e}, or type the value")
                            }
                        })?,
                )
            }
        };
        if put.vault.is_none()
            && put.value.is_none()
            && !matches!(put.kind, SecretKind::SshKeygen | SecretKind::Share)
        {
            anyhow::bail!("give the value or a vault entry");
        }
        let value = || -> anyhow::Result<&str> {
            match vaulted
                .as_deref()
                .or_else(|| put.value.as_ref().map(|v| v.0.as_str()))
            {
                Some(v) if v.len() > hqc_proto::frame::MAX_SECRET => anyhow::bail!(
                    "the value is longer than {} KiB",
                    hqc_proto::frame::MAX_SECRET / 1024
                ),
                Some(v) if !v.is_empty() => Ok(v),
                _ => anyhow::bail!("the value is empty"),
            }
        };
        let workspace = || {
            allowed
                .workspace
                .clone()
                .ok_or_else(|| anyhow::anyhow!("the session has no workspace to keep a key for"))
        };
        let name = &put.name;
        match put.kind {
            SecretKind::Secret => {
                if put.remember {
                    anyhow::bail!("only an ssh key is kept for the workspace");
                }
                let path = proc.put(name, value()?)?;
                Ok(SecretOutcome {
                    note: format!(
                        "The secret {name} is in the file \"{path}\" for as long as your process runs: read it in a command, as \"$(cat \"{path}\")\", and do not print it."
                    ),
                    path: Some(path),
                    fingerprint: None,
                    public_key: None,
                    remembered: false,
                    value: None,
                })
            }
            SecretKind::SshKey => {
                let key = crate::secrets::read_key(
                    value()?,
                    put.passphrase.as_ref().map(|p| p.0.as_str()),
                )?;
                let fp = crate::secrets::fingerprint(&key);
                let kept = if put.remember {
                    Some(workspace()?)
                } else {
                    None
                };
                if let Some(w) = &kept {
                    w.add(name, &key)?;
                }
                if let Err(e) = proc.add_key(&key).await {
                    if let Some(w) = &kept {
                        let _ = w.delete(name);
                    }
                    return Err(e);
                }
                let also = if put.remember {
                    " and remembered for this workspace"
                } else {
                    ""
                };
                Ok(SecretOutcome {
                    note: format!(
                        "The ssh key {name} ({fp}) is loaded in your ssh-agent{also}: ssh and git use it."
                    ),
                    path: None,
                    fingerprint: Some(fp),
                    public_key: None,
                    remembered: put.remember,
                    value: None,
                })
            }
            SecretKind::Share => {
                if put.value.is_some() {
                    anyhow::bail!("share reads the agent's own file: it takes no value");
                }
                if put.remember {
                    anyhow::bail!("share keeps nothing for the workspace");
                }
                let value = proc.read(name)?;
                Ok(SecretOutcome {
                    note: format!(
                        "The user got a card with a Copy button for the secret {name}; its value was not shown to you."
                    ),
                    path: None,
                    fingerprint: None,
                    public_key: None,
                    remembered: false,
                    value: Some(SecretValue(value)),
                })
            }
            SecretKind::SshKeygen => {
                let comment = match put.comment.as_deref().map(str::trim) {
                    Some(c) if c.chars().count() > 100 || c.chars().any(|c| c.is_control()) => {
                        anyhow::bail!("the comment is one line of at most 100 characters")
                    }
                    Some(c) if !c.is_empty() => c.to_string(),
                    _ => format!("hqc {name}"),
                };
                let w = workspace()?;
                let key = crate::secrets::generate(&comment)?;
                w.add(name, &key)?;
                if let Err(e) = proc.add_key(&key).await {
                    let _ = w.delete(name);
                    return Err(e);
                }
                let fp = crate::secrets::fingerprint(&key);
                Ok(SecretOutcome {
                    note: format!(
                        "The ssh key {name} ({fp}) is made, remembered for this workspace and loaded in your ssh-agent; its public key is public_key."
                    ),
                    path: None,
                    fingerprint: Some(fp),
                    public_key: Some(crate::secrets::public_line(&key)?),
                    remembered: true,
                    value: None,
                })
            }
        }
    }

    /// The agent's other settings (SPEC 0.281): a running agent takes each changed value at once;
    /// a category dropped goes back to the agent's default at its next start.
    async fn switch_agent_config(&mut self, config: BTreeMap<String, String>) {
        if self.spec.agent_config == config {
            return;
        }
        tracing::info!(session_id = %self.id, ?config, "agent settings switched");
        let changed: Vec<(String, String)> = config
            .iter()
            .filter(|(k, v)| self.spec.agent_config.get(*k) != Some(*v))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        self.spec.agent_config = config;
        if self.state == ProcessState::Stopped {
            return;
        }
        for (k, v) in changed {
            if let Err(e) = self.adapter.set_agent_config(&k, &v).await {
                tracing::warn!(session_id = %self.id, category = %k, value = %v, "agent setting not switched until the next start: {e:#}");
            }
        }
    }

    async fn switch_model(&mut self, model: Option<String>) {
        if self.spec.model == model {
            return;
        }
        // A provider has one model (SPEC §8.1): a Claude model name would go to its endpoint.
        if let Some(p) = &self.spec.provider {
            tracing::info!(session_id = %self.id, ?model, provider = %p.name, "session.model ignored: the session runs on a provider");
            self.spec.model = model;
            return;
        }
        tracing::info!(session_id = %self.id, ?model, "model switched");
        self.spec.model = model;
        let Some(m) = self.spec.model.clone() else {
            return;
        };
        if self.state == ProcessState::Stopped {
            return;
        }
        if let Err(e) = self.adapter.set_model(&m).await {
            tracing::warn!(session_id = %self.id, model = %m, "model not switched until the next start: {e:#}");
        }
    }

    /// A move waits (SPEC §5.3): the running process is stopped and started again in the new
    /// folder, its transcript moved there ([`Session::ensure_running`]), once no turn runs (a
    /// turn the runtime started by itself included: [`Adapter::runs_own_turn`]) and no
    /// subagent and nothing is written into a turn; the end of a turn calls this again. Not the end of a background subagent: the runtime then
    /// runs a turn of its own on its result, and the end of that turn moves; a queued input
    /// moves the agent once nothing runs ([`Session::pump`]), in case no such turn comes.
    /// Background commands of the agent itself die with the process; its next input says so.
    async fn restart_for_move(&mut self) {
        if self.moving.is_none()
            || self.state != ProcessState::Running
            || self.turn.is_some()
            || self.adapter.runs_own_turn()
            || self.subagents > 0
            || !self.injected.is_empty()
            || !self.quiet_out.is_empty()
        {
            return;
        }
        // In the same folder it is a switch of the approver's tools (SPEC 0.336): a session that
        // becomes an approver cannot start its background tasks again, and one that stops being
        // one had none, so the agent is told only of a move.
        let moved = self
            .moving
            .as_ref()
            .is_some_and(|m| m.workdir != self.spec.workdir);
        if moved {
            self.stopped_by_move += self.background_tasks;
        }
        // A Stop the old process got cancels nothing the new one drops (`end_turn`).
        self.stop_asked = false;
        // A process with background tasks is killed (they die with it); any other lets its
        // transcript be written out before it is moved.
        let why = if moved {
            "moved to another folder"
        } else {
            "restarted with the approver's tools switched"
        };
        if self.quiet() {
            self.close_process(why).await;
        } else {
            self.kill_process(why).await;
        }
        if let Err(e) = self.ensure_running().await {
            if !waits(&e) {
                self.fail_queue(&e);
            }
        }
    }

    /// The artifact client under the file limits of the session's current spec.
    fn artifacts(&self) -> ArtifactClient {
        self.worker_artifacts.for_session(&self.spec.file_limits)
    }

    /// The spec of a waiting move becomes the session's, with what changed since that start
    /// (token, mode, model, agent settings) kept.
    fn take_move(&mut self) {
        let Some(next) = self.moving.take() else {
            return;
        };
        self.spec = StartSpec {
            session_token: self.spec.session_token.clone(),
            permission_mode: self.spec.permission_mode,
            approver: self.spec.approver,
            decider: self.spec.decider,
            model: self.spec.model.clone(),
            agent_config: self.spec.agent_config.clone(),
            ..*next
        };
    }

    /// A Claude Code transcript that is not where the working directory puts it is moved
    /// there from wherever it is ([`crate::mirror::relocate`]): the session moved. (`&mut`: as
    /// in [`Session::prepared`].)
    async fn relocate(&mut self) -> anyhow::Result<()> {
        let (Some(m), Runtime::ClaudeCode) = (&self.mirror, self.spec.runtime) else {
            return Ok(());
        };
        let Some(uuid) = self
            .runtime_session_id
            .as_deref()
            .or(self.spec.runtime_session_id.as_deref())
            .and_then(|r| r.parse::<Uuid>().ok())
        else {
            return Ok(());
        };
        let (projects, store, roots, workdir, sessions, own) = (
            m.projects.clone(),
            m.store.clone(),
            self.roots.clone(),
            self.spec.workdir.clone(),
            m.sessions.clone(),
            m.own.clone(),
        );
        tokio::task::spawn_blocking(move || {
            // A fresh read: a holder outside hqc keeps the transcript where it is (SPEC §9.3).
            let registry = sessions
                .as_deref()
                .map(|dir| crate::mirror::relocate::Registry {
                    dir,
                    own: &own,
                    procs: &crate::mirror::holders::System,
                });
            crate::mirror::relocate::relocate(&projects, &store, &roots, uuid, &workdir, registry)
        })
        .await??;
        Ok(())
    }

    /// Asks the running process for `mode` unless it was asked for it last and took it. A
    /// refusal or a runtime that cannot switch leaves it in its mode; `session.state` says
    /// which.
    async fn ask_runtime(&mut self, mode: PermissionMode) -> bool {
        if self.asked_mode == mode && !self.ask_refused {
            return true;
        }
        let before = self.asked_mode;
        self.asked_mode = mode;
        match self.adapter.set_permission_mode(mode).await {
            Ok(()) => {
                self.ask_refused = false;
                true
            }
            Err(e) => {
                // The process is still in the mode it was asked for before: the next ask
                // tries again, and a refusal there restarts it. The next ask goes to the
                // process even for that mode: a switch back to it after the refusal is how the
                // adapter learns the mode hqc asks for (SPEC 0.364).
                self.asked_mode = before;
                self.ask_refused = true;
                tracing::warn!(session_id = %self.id, mode = mode.as_str(), "permission mode not switched: {e:#}");
                false
            }
        }
    }

    /// A reply to the `session.input` frame `id` of this session (SPEC §5.2).
    fn reply_input(&self, id: &str, frame: WorkerFrame) {
        self.link
            .reply_input(self.id, self.transcript().as_deref(), id, frame);
    }

    /// The transcript this session runs: what `session.state` reports as its
    /// `runtime_session_id`.
    fn transcript(&self) -> Option<String> {
        self.runtime_session_id
            .clone()
            .or_else(|| self.spec.runtime_session_id.clone())
    }

    fn reply_result(&self, id: &str, r: anyhow::Result<()>) {
        match r {
            Ok(()) => self.link.reply(id, ack(None)),
            Err(e) => {
                tracing::warn!(session_id = %self.id, "adapter call failed: {e:#}");
                self.link.reply(
                    id,
                    wire_error(error_code::INTERNAL, format!("{e:#}"), false),
                );
            }
        }
    }

    async fn on_input(&mut self, id: String, input: SessionInput) {
        let eid = input.event_id;
        if self.released {
            // The hub refuses input while VS Code drives the session; input sent anyway
            // must not take the session back silently (SPEC §9.3).
            self.reply_input(
                &id,
                wire_error(
                    LOCKED_VSCODE,
                    "the session continues in VS Code; take it over first",
                    false,
                ),
            );
            return;
        }
        if let Some(&(_, taken)) = self.delivered.iter().find(|(e, _)| *e == eid) {
            // The same ack again: a plain one for a joined or a quiet input would open a turn
            // in the hub that nothing closes.
            self.reply_input(&id, taken.ack(eid));
            return;
        }
        if let Some(t) = self.turn.as_mut().filter(|t| t.input.event_id == eid) {
            // Resent after a reconnect while still in flight; answer the new frame.
            t.frame_id = id;
            return;
        }
        if let Some(q) = self.injected.iter_mut().find(|q| q.input.event_id == eid) {
            q.frame_id = id;
            return;
        }
        if let Some(q) = self.quiet_out.iter_mut().find(|q| q.input.event_id == eid) {
            q.frame_id = id;
            return;
        }
        if let Some(q) = self.queue.iter_mut().find(|q| q.input.event_id == eid) {
            q.frame_id = id;
            // The hub's latest frame: its `peer_prefix` is what the hub clears on the ack.
            q.input = input;
            return;
        }
        self.queue.push_back(Queued {
            frame_id: id,
            quiet: input.quiet,
            input,
            requeued: 0,
        });
        if self.state == ProcessState::Stopped {
            if let Err(e) = self.ensure_running().await {
                // Waiting for a slot, the input waits in the queue with it (#41).
                if !waits(&e) {
                    self.fail_queue(&e);
                }
                return;
            }
        }
        self.pump().await;
    }

    /// Hands the next queued input to the adapter if no turn is running, or writes it into
    /// the running turn ([`Session::inject_next`]). A waiting move goes first
    /// ([`Session::restart_for_move`]); while something holds it, the agent takes in the old
    /// folder what is not for the new one ([`Session::waits_for_move`]). Every input runs in
    /// the session's own mode.
    async fn pump(&mut self) {
        while self.state == ProcessState::Running {
            // The stopped turn has not ended: what the owner's Stop marks is not complete yet,
            // and nothing new goes into that turn (SPEC 0.231). Likewise after a mode switch
            // cut it: the runtime would run the input in the old mode or drop it with the turn,
            // so it waits for the end, and the next turn takes it in the new mode.
            if self.stop_quiet || self.mode_cut {
                return;
            }
            if self.turn.is_some() {
                if !self.inject_next().await {
                    return;
                }
                continue;
            }
            if self.moving.is_some() {
                if self.queue.is_empty() {
                    return;
                }
                self.restart_for_move().await;
                // Moved, or stopped for it and waiting for a free slot to start in.
                if self.moving.is_none() || self.state != ProcessState::Running {
                    continue;
                }
                if !self
                    .queue
                    .iter()
                    .any(|q| !q.quiet && !self.waits_for_move(q))
                {
                    return;
                }
            }
            // No turn runs and the process refused the session's mode: it is started again in
            // it now, not with the next input, as a runtime can begin a turn of its own before
            // any input comes, and that turn would run in the old mode.
            if !self.adapter.runs_own_turn() && !self.ask_runtime(self.spec.permission_mode).await {
                self.restart_in_mode("the runtime cannot switch").await;
                continue;
            }
            // What waited at a Stop goes first, also while the runtime runs a turn of its own:
            // a quiet line is written with `priority: "later"`, which the CLI never folds into a
            // running turn. An input the hub sent quiet (SPEC 0.303) is no such line: while the
            // runtime runs a turn of its own it waits in the queue, as during a turn of ours,
            // so the inputs after it still join that turn.
            if self.write_quiet().await {
                continue;
            }
            // The CLI takes a "next" line before a "later" one that is in its queue too, so a
            // normal input written now would run before the quiet lines (the agent would answer
            // it unaware of them): it waits for their acks, which pump again. So no turn of
            // ours runs while quiet lines are out.
            if !self.quiet_out.is_empty() {
                return;
            }
            // A runtime that cannot take input into a turn it runs by itself (ACP without
            // `steer`): the input waits for that turn's end, `OwnTurnEnded`, which pumps again.
            if self.adapter.runs_own_turn() && !self.adapter.own_turn_takes_input() {
                return;
            }
            // What is quiet and still queued now waits for the end of the turn of the runtime's
            // own, and so does what the owner sent for after the turn, which written now would go
            // into that turn: the first other input goes.
            let own_turn = self.adapter.runs_own_turn();
            let next = |q: &Queued| {
                !q.quiet && !self.waits_for_move(q) && !(own_turn && q.input.after_turn)
            };
            let Some(at) = self.queue.iter().position(next) else {
                return;
            };
            if self.approval_held(at) {
                continue;
            }
            let q = self.queue.remove(at).expect("position is in the queue");
            let Some((input, files)) = self.prepared(&q, false).await else {
                continue;
            };
            // An input into a turn the runtime runs by itself (one that takes input there): a
            // process that refused the session's mode is started again in it first.
            if !self.ask_runtime(self.spec.permission_mode).await {
                self.queue.push_front(q);
                self.restart_in_mode("the runtime cannot switch").await;
                continue;
            }
            self.hand(q, input, files).await;
        }
    }

    /// Writes the inputs a Stop marked, and those the hub sent `quiet` (an owner's reaction without a turn,
    /// SPEC 0.303; not while the runtime runs a turn of its own: they wait for its end), into
    /// the agent's history without a turn, in `event_id` order (the hub's creation order), to
    /// wait in [`Session::quiet_out`] for the runtime to take them; one whose attachments or
    /// write fail gets the error as any input. One that waits for a move stays queued
    /// ([`Session::waits_for_move`]). `true`: there were some.
    async fn write_quiet(&mut self) -> bool {
        // The hub's quiet input waits for the end of a turn the runtime runs by itself.
        let own_turn = self.adapter.runs_own_turn();
        let (mut marked, rest): (Vec<Queued>, Vec<Queued>) =
            std::mem::take(&mut self.queue).into_iter().partition(|q| {
                q.quiet
                    && !(own_turn && q.input.quiet)
                    // SPEC 0.336: never into a process with all its tools.
                    && !(q.input.approval.is_some() && !self.process_decider)
                    && !self.waits_for_move(q)
            });
        self.queue = rest.into();
        if marked.is_empty() {
            return false;
        }
        marked.sort_by_key(|q| q.input.event_id);
        for q in marked {
            let Some((input, files)) = self.prepared(&q, false).await else {
                continue;
            };
            match self.adapter.input_quiet_with(&input, &files).await {
                Ok(()) => {
                    tracing::info!(session_id = %self.id, event_id = %q.input.event_id, "input written without a turn");
                    self.quiet_out.push(q);
                }
                Err(e) => {
                    tracing::warn!(session_id = %self.id, event_id = %q.input.event_id, "input failed: {e:#}");
                    self.reply_input(
                        &q.frame_id,
                        wire_error(error_code::INTERNAL, format!("{e:#}"), true),
                    );
                }
            }
        }
        true
    }

    /// Whether `q` waits for a move that waits (SPEC §5.3): the hub's note of the move is for the
    /// agent in the new folder, and a request to an approver for a process with the decider's
    /// tools ([`Session::approval_held`]). Every other input is for the agent that works now,
    /// however long its turn or its subagents hold the move.
    fn waits_for_move(&self, q: &Queued) -> bool {
        let undecided = q.input.approval.is_some() && !self.process_decider;
        self.moving.is_some() && (q.input.moved || undecided)
    }

    /// Input `q` as the runtime gets it: attachments in `.hqc/inbox` and their paths in the
    /// text (SPEC §12), messages from other sessions with headers and escaping (SPEC §7.1).
    /// `None`: the attachments failed, the hub has the error. (`&mut`: a `&Session` held
    /// across the await would need the adapter to be `Sync`.)
    /// `joined`: it is written into the running turn, not as a turn of its own (the header of
    /// an `hqc_ask` tells the agent how to reply, [`peer::header`]).
    async fn prepared(
        &mut self,
        q: &Queued,
        joined: bool,
    ) -> Option<(SessionInput, Vec<InboxFile>)> {
        match inbox::prepare(&self.worker_artifacts, &self.spec, &q.input, &self.roots).await {
            Ok((input, files)) => {
                let mut input = crate::peer::runtime_input(&input, joined);
                // An input that is no slash command (the runtime would not read it as one)
                // tells the agent, until the runtime takes one (`InputAccepted`); not one
                // written into a turn whose input tells it already (nothing was in flight at
                // the move).
                let told = self
                    .turn
                    .iter()
                    .map(|t| &t.input)
                    .chain(self.injected.iter().map(|q| &q.input))
                    .any(|i| !is_slash_command(&i.text));
                if self.stopped_by_move > 0 && !is_slash_command(&q.input.text) && !told {
                    input.text = format!(
                        "[hqc] Moving this session to {} stopped {} background task(s) you had \
                         running (commands or monitors started in the background); start again \
                         the ones you still need.\n---\n\n{}",
                        self.spec.workdir.display(),
                        self.stopped_by_move,
                        input.text
                    );
                }
                Some((input, files))
            }
            Err(e) => {
                tracing::warn!(session_id = %self.id, event_id = %q.input.event_id, "attachments: {e:#}");
                self.reply_input(
                    &q.frame_id,
                    wire_error(
                        error_code::INTERNAL,
                        format!("attachments: {e:#}"),
                        e.retryable(),
                    ),
                );
                None
            }
        }
    }

    /// Writes the first waiting input that may join into the running turn (SPEC §17.2), as
    /// the VS Code tab does with what the user types meanwhile. May join: a person's input
    /// (no `peer`, no `schedule_id` or `trigger_id`) that is no slash command, and a message of
    /// another session (`peer.mode` `send` or `ask`, no `schedule_id`); an `hqc_ask` that joins is
    /// answered by the agent's first `hqc_send` to its sender (SPEC 0.302, [`peer::header`]).
    /// It goes past the waiting inputs in front of it that are no person's and cannot join (a
    /// run of a schedule, a trigger's message) and past those the owner sent for after the turn
    /// ([`SessionInput::after_turn`]), which all keep their places for after the turn; a
    /// person's input that cannot join (a slash command) stops the search, so a person's own inputs keep their order. A quiet one (the
    /// owner's reaction without a turn, SPEC §5.3, or one a Stop marked) is passed: it goes into the history after
    /// the turn, and the inputs behind it still join; so is one that waits for a move
    /// ([`Session::waits_for_move`]). The turn takes nothing if its own input
    /// is an `hqc_ask` (its result is the answer to its sender) or the runtime cannot take input
    /// now ([`Adapter::can_inject`]: a request other than the main agent's question is open).
    /// False: nothing goes, what waits waits for the end of the turn.
    async fn inject_next(&mut self) -> bool {
        if self.turn.as_ref().is_some_and(|t| {
            t.input
                .peer
                .as_ref()
                .is_some_and(|p| p.mode != PeerMode::Send)
        }) || !self.adapter.can_inject()
        {
            return false;
        }
        let mut at = None;
        for (i, q) in self.queue.iter().enumerate() {
            let input = &q.input;
            // Quiet (a Stop marked it, or an owner's reaction without a turn): goes into the history, not into a
            // turn.
            if q.quiet || input.is_hub_run() || input.after_turn || self.waits_for_move(q) {
                continue;
            }
            match &input.peer {
                None if is_slash_command(&input.text) => break,
                None => {
                    at = Some(i);
                    break;
                }
                Some(p) if matches!(p.mode, PeerMode::Send | PeerMode::Ask) => {
                    at = Some(i);
                    break;
                }
                Some(_) => {}
            }
        }
        let Some(i) = at else {
            return false;
        };
        if self.approval_held(i) {
            return false;
        }
        let Some(q) = self.queue.remove(i) else {
            return false;
        };
        match self.write_into_turn(q, false).await {
            Injected::Written | Injected::Failed => true,
            // The turn ended meanwhile: the input goes once its end is handled, from its
            // own place.
            Injected::Waits(q) => {
                self.queue.insert(i.min(self.queue.len()), *q);
                false
            }
        }
    }

    /// Writes input `q`, out of every list, into the running turn; `now` with priority now,
    /// as the runtime moves the call the agent is in to the background for it (SPEC 0.219).
    async fn write_into_turn(&mut self, q: Queued, now: bool) -> Injected {
        let Some((input, files)) = self.prepared(&q, true).await else {
            return Injected::Failed;
        };
        let written = if now {
            self.adapter.inject_now_with(&input, &files).await
        } else {
            self.adapter.inject_with(&input, &files).await
        };
        match written {
            Ok(true) => {
                tracing::info!(session_id = %self.id, event_id = %q.input.event_id, now, "input written into the running turn");
                self.injected.push(q);
                Injected::Written
            }
            Ok(false) => Injected::Waits(Box::new(q)),
            Err(e) => {
                tracing::warn!(session_id = %self.id, event_id = %q.input.event_id, "input failed: {e:#}");
                self.reply_input(
                    &q.frame_id,
                    wire_error(error_code::INTERNAL, format!("{e:#}"), true),
                );
                Injected::Failed
            }
        }
    }

    /// `session.withdraw` (SPEC 0.219): the owner takes input `event_id` back. `true`: the
    /// agent will never see it and it is out of this session's books, with no `ack` and no
    /// error to the hub. One that waits here (the queue, the wait for a mode switch, the wait
    /// for a slot) just leaves, and a session that waited for a slot for it alone leaves the line;
    /// one written to the runtime goes by its own word
    /// ([`Adapter::withdraw_input`]), and is out only if the runtime had not taken it;
    /// one taken already, `false`. Nothing here holds an input the hub believes in flight
    /// after a worker restart: gone, `true`. The turn a withdrawn input kept running ends by
    /// the adapter's [`AdapterEvent::TurnEnded`], which also goes on with the queue.
    async fn withdraw(&mut self, event_id: Uuid) -> anyhow::Result<bool> {
        if let Some(i) = self.queue.iter().position(|q| q.input.event_id == event_id) {
            self.queue.remove(i);
            // The input a session waited for a slot for may have been the last one.
            if self.queue.is_empty() && self.state == ProcessState::Stopped {
                self.waiting_slot = false;
            }
            return Ok(true);
        }
        if self.delivered.iter().any(|(e, _)| *e == event_id)
            || self.quiet_out.iter().any(|q| q.input.event_id == event_id)
        {
            return Ok(false);
        }
        if let Some(i) = self
            .injected
            .iter()
            .position(|q| q.input.event_id == event_id)
        {
            if !self.adapter.withdraw_input(event_id).await? {
                return Ok(false);
            }
            self.injected.remove(i);
            return Ok(true);
        }
        if self
            .turn
            .as_ref()
            .is_some_and(|t| t.input.event_id == event_id)
        {
            if self.turn.as_ref().is_some_and(|t| t.accepted)
                || !self.adapter.withdraw_input(event_id).await?
            {
                return Ok(false);
            }
            self.turn = None;
        }
        Ok(true)
    }

    /// `session.input_now` (SPEC 0.219): the owner sends input `event_id`, which has not
    /// reached the agent, into the running turn at once. `Some(true)`: written with priority
    /// now; `Some(false)`: nothing to do, the agent took it already, the turn ended
    /// meanwhile (the input waits as before) or a question of the agent came meanwhile (the
    /// input is written as usual and answers it); `None`: the turn cannot take input now (none
    /// runs, the runtime asks for an answer, the turn answers an `hqc_ask`), or
    /// the input is no person's plain message (a slash command, one of another
    /// session, a quiet one that goes into the history without a turn), or this input is the
    /// turn's own, which the runtime starts by itself, or the running turn is a `/compact`
    /// (SPEC 0.316: an input written into it with priority now aborts the compaction,
    /// "Compaction canceled", and runs on the whole conversation, which is what "Compact and
    /// send" is there to avoid; written as usual it stays in the runtime's queue, a slash
    /// command takes no other line, and it runs as the turn after the compaction). An
    /// input the runtime holds back is taken out of its queue first ([`Session::withdraw`]) and
    /// written again as it was, with a new `uuid` of the runtime's.
    ///
    /// An input held for after the turn ([`SessionInput::after_turn`]) while only a turn of the
    /// runtime's own runs is handed over by [`Session::pump`] as any other input is then, without
    /// priority now: `Some(true)`, and that turn takes it at its next step. One `pump` cannot
    /// hand over now stays held: `None`.
    async fn input_now(&mut self, event_id: Uuid) -> anyhow::Result<Option<bool>> {
        // Never the hub's request to an approver (it has `peer` too): that goes as a turn of a
        // decider's process ([`Session::approval_held`]).
        let may = |i: &SessionInput| {
            i.peer.is_none()
                && i.approval.is_none()
                && !i.is_hub_run()
                && !is_slash_command(&i.text)
        };
        // Not into the turn the owner's Stop is ending: what came after it goes after the quiet
        // lines (SPEC 0.231); nor into one a mode switch is ending, which would run it in the
        // old mode or drop it with the turn.
        let turn_takes = self.turn.is_some()
            && !self.stop_quiet
            && !self.mode_cut
            && !self.turn.as_ref().is_some_and(|t| is_compact(&t.input))
            && !self.turn.as_ref().is_some_and(|t| {
                t.input
                    .peer
                    .as_ref()
                    .is_some_and(|p| p.mode != PeerMode::Send)
            })
            && self.adapter.can_inject_now();
        if let Some(i) = self.queue.iter().position(|q| q.input.event_id == event_id) {
            if self.queue[i].input.after_turn && self.turn.is_none() && self.adapter.runs_own_turn()
            {
                if self.queue[i].quiet || !may(&self.queue[i].input) {
                    return Ok(None);
                }
                self.queue[i].input.after_turn = false;
                self.pump().await;
                if let Some(q) = self.queue.iter_mut().find(|q| q.input.event_id == event_id) {
                    q.input.after_turn = true;
                    return Ok(None);
                }
                // Neither queued nor handed over: its attachments or the write failed, and the
                // hub has the error.
                let handed = self.turn.as_ref().map(|t| t.input.event_id) == Some(event_id);
                return Ok(Some(handed));
            }
            if !turn_takes || self.queue[i].quiet || !may(&self.queue[i].input) {
                return Ok(None);
            }
            let Some(q) = self.queue.remove(i) else {
                return Ok(None);
            };
            return Ok(match self.write_into_turn(q, true).await {
                Injected::Written => Some(true),
                Injected::Failed => Some(false),
                Injected::Waits(q) => {
                    self.queue.insert(i.min(self.queue.len()), *q);
                    None
                }
            });
        }
        if self.delivered.iter().any(|(e, _)| *e == event_id) {
            return Ok(Some(false));
        }
        let Some(i) = self
            .injected
            .iter()
            .position(|q| q.input.event_id == event_id)
        else {
            return Ok(None);
        };
        if !turn_takes || !may(&self.injected[i].input) {
            return Ok(None);
        }
        if !self.adapter.withdraw_input(event_id).await? {
            return Ok(Some(false));
        }
        let q = self.injected.remove(i);
        Ok(match self.write_into_turn(q, true).await {
            Injected::Written => Some(true),
            Injected::Failed => Some(false),
            // The turn ended while the message was out, or a question of the agent came: it
            // goes next, from the head.
            Injected::Waits(q) => {
                self.queue.push_front(*q);
                Some(false)
            }
        })
    }

    /// Gives input `q` (`input` as the runtime gets it) to the adapter: its turn begins.
    async fn hand(&mut self, q: Queued, input: SessionInput, files: Vec<InboxFile>) {
        // Before the runtime has it: its first tool call may come at once.
        self.link.mcp().set_turn(self.id, q.input.event_id);
        match self.adapter.input_with(&input, &files).await {
            Ok(()) => {
                self.turn = Some(Turn {
                    frame_id: q.frame_id,
                    input: q.input,
                    accepted: false,
                    requeued: q.requeued,
                    joined_ask: false,
                });
            }
            // The process is gone and its `Exited` is on its way: the input waits for it at the
            // head of the queue, and the new process it starts gets it (SPEC §8.2). Bounded as
            // any requeue: a process that dies at every input does not loop.
            Err(e) if e.is::<AgentGone>() && q.requeued < MAX_REQUEUES => {
                tracing::warn!(session_id = %self.id, event_id = %q.input.event_id, "input not delivered, the agent's process is gone: it waits for the restart ({e:#})");
                self.queue.push_front(Queued {
                    requeued: q.requeued + 1,
                    ..q
                });
                if self.state == ProcessState::Running {
                    self.set_state(ProcessState::Stopping);
                }
            }
            Err(e) => {
                tracing::warn!(session_id = %self.id, event_id = %q.input.event_id, "input failed: {e:#}");
                self.reply_input(
                    &q.frame_id,
                    wire_error(error_code::INTERNAL, format!("{e:#}"), true),
                );
            }
        }
    }

    /// Kills the process and starts it again, which makes it start in the session's own mode:
    /// for a runtime that cannot switch a running process.
    async fn restart_in_mode(&mut self, why: &str) {
        tracing::warn!(session_id = %self.id, "restarting the agent in the session's mode: {why}");
        self.kill_process("permission mode").await;
        if let Err(e) = self.ensure_running().await {
            if !waits(&e) {
                self.fail_queue(&e);
            }
        }
    }

    /// Asks the agent a side question, starting its process first when none runs (it answers
    /// outside any turn). One that cannot be asked is answered with the reason at once, as the
    /// owner's block waits for `side.answer`.
    async fn on_side_question(
        &mut self,
        event_id: Uuid,
        question: &str,
        history: &[hqc_proto::frame::SideExchange],
    ) {
        if self.released {
            return self.side_answer(event_id, None, Some("The session continues in VS Code"));
        }
        if self.state == ProcessState::Stopped {
            // The agent starts only for a free slot: waiting for one would start it later for
            // nobody.
            if self.slot.is_none() && self.slots.available_permits() == 0 {
                return self.side_answer(
                    event_id,
                    None,
                    Some("All the agent slots of this worker are in use"),
                );
            }
            if let Err(e) = self.ensure_running().await {
                return self.side_answer(event_id, None, Some(&format!("{e:#}")));
            }
        }
        self.side_pending.push(event_id);
        if let Err(e) = self
            .adapter
            .side_question(event_id, question, history)
            .await
        {
            tracing::warn!(session_id = %self.id, "side question failed: {e:#}");
            self.side_answer(event_id, None, Some(&format!("{e:#}")));
        }
    }

    /// The stored `side.answer` to side question `event_id`, which is pending no more.
    fn side_answer(&mut self, event_id: Uuid, text: Option<String>, error: Option<&str>) {
        self.side_pending.retain(|e| *e != event_id);
        self.send_event(crate::adapter::new_event(
            self.id,
            hqc_proto::event::Author::Agent { id: self.id },
            EventKind::SideAnswer {
                question: event_id,
                text,
                error: error.map(str::to_owned),
            },
        ));
    }

    fn send_event(&self, e: hqc_proto::event::Event) {
        if e.session_id != self.id {
            tracing::warn!(session_id = %self.id, other = %e.session_id, "adapter event for another session dropped");
            return;
        }
        if let Err(err) = self.link.event(e) {
            tracing::error!(session_id = %self.id, "outbox write failed, event lost: {err:#}");
        }
    }

    /// Uploads what a tool result carries beyond its preview as artifacts of the session (SPEC
    /// §8.1): its whole text into `artifact_id`, its images into `artifact_ids`. One that fails
    /// is logged and left out.
    async fn upload_result(&mut self, event: &mut hqc_proto::event::Event, files: ResultFiles) {
        let EventKind::ToolResult {
            artifact_id,
            artifact_ids,
            ..
        } = &mut event.kind
        else {
            return;
        };
        if let Some(text) = files.text {
            match self
                .artifacts()
                .upload_bytes(
                    self.id,
                    text.into_bytes(),
                    "result.txt",
                    "text/plain; charset=utf-8",
                    ArtifactKind::Text,
                )
                .await
            {
                Ok(id) => *artifact_id = Some(id),
                Err(e) => {
                    tracing::warn!(session_id = %self.id, code = %e.code, "upload of a tool result: {}", e.message)
                }
            }
        }
        for img in files.images {
            let name = format!(
                "image.{}",
                img.media_type.rsplit('/').next().unwrap_or_default()
            );
            match self
                .artifacts()
                .upload_bytes(
                    self.id,
                    img.data,
                    &name,
                    &img.media_type,
                    ArtifactKind::Image,
                )
                .await
            {
                Ok(id) => artifact_ids.push(id),
                Err(e) => {
                    tracing::warn!(session_id = %self.id, code = %e.code, "upload of a tool result's image: {}", e.message)
                }
            }
        }
    }

    async fn on_event(&mut self, ev: AdapterEvent) {
        match ev {
            AdapterEvent::Event(mut e) => {
                // A request the approver may decide (SPEC 0.300): whether the session has an
                // approver now.
                if let EventKind::ApprovalRequest { approver_mode, .. } = &mut e.kind {
                    *approver_mode = self.spec.approver;
                }
                // The runtime's own reply that it is signed out (SPEC 0.185): the feed says how
                // to sign it in again.
                let signed_out = matches!(&e.kind, EventKind::AgentMessage { runtime: true, text, .. } if crate::claude_auth::says_signed_out(text));
                self.send_event(e);
                if signed_out {
                    self.system_event(
                        "Claude Code on this worker is signed out: sign it in again from Settings → Workers",
                        CLAUDE_SIGNED_OUT,
                    );
                }
            }
            AdapterEvent::ToolResult { mut event, files } => {
                // Here, before the next event of the adapter: the feed keeps its order.
                if event.session_id == self.id {
                    self.upload_result(&mut event, files).await;
                }
                self.send_event(event);
            }
            AdapterEvent::McpReconnected { request_id, error } => {
                self.mcp_pending.retain(|p| *p != request_id);
                let frame = match error {
                    None => WorkerFrame::Result(RequestResult {
                        request_id: request_id.clone(),
                        body: ResultBody::McpReconnect(McpReconnectResult {
                            mcp_status: "connected".into(),
                        }),
                    }),
                    Some(e) => wire_error(error_code::MCP_RECONNECT_FAILED, e, false),
                };
                self.link.reply(&request_id, frame);
            }
            AdapterEvent::SideAnswer {
                event_id,
                text,
                error,
            } => {
                // One answer per question: a pending one only.
                if self.side_pending.contains(&event_id) {
                    self.side_answer(event_id, text, error.as_deref());
                }
            }
            AdapterEvent::InputAccepted {
                event_id,
                joined: into_running,
            } => {
                let transcript = self.transcript();
                let (joined, slash) = if let Some(t) =
                    self.turn.as_mut().filter(|t| t.input.event_id == event_id)
                {
                    t.accepted = true;
                    // Written as our turn while the runtime ran one of its own, it went into
                    // that turn: an input that is no hub run and has no `peer`, or a `send`, is
                    // `joined` (SPEC 0.251), where the runtime took it. An `hqc_ask` taken so
                    // keeps a plain ack: its header says to reply with the final message, which
                    // answers it by `in_reply_to`, and the hub opens its turn as before. One
                    // that went into a running turn first (`joined_ask`) and runs as the next
                    // turn the runtime begins is acked `joined`: its header says to reply with
                    // `hqc_send`, and the final message names the last input the runtime
                    // carried, which may be another. The engine sends no `status running` for
                    // a turn of carried inputs and a `joined` ack opens no turn on the hub, so
                    // the worker sends that status first (the ack follows the session's
                    // outbox entries): the hub then sees the turn open and the ask joined it.
                    if t.joined_ask {
                        let running = crate::adapter::new_event(
                            self.id,
                            hqc_proto::event::Author::Agent { id: self.id },
                            EventKind::Status {
                                state: hqc_proto::event::SessionState::Running,
                                detail: None,
                                in_reply_to: None,
                            },
                        );
                        if let Err(e) = self.link.event(running) {
                            tracing::error!(session_id = %self.id, "outbox write failed, status running lost: {e:#}");
                        }
                    }
                    let input = &t.input;
                    let joined = t.joined_ask
                        || (into_running
                            && !input.is_hub_run()
                            && input.peer.as_ref().is_none_or(|p| p.mode == PeerMode::Send));
                    self.link.reply_input(
                        self.id,
                        transcript.as_deref(),
                        &t.frame_id,
                        if joined {
                            joined_ack(event_id)
                        } else {
                            ack(Some(event_id))
                        },
                    );
                    (joined, is_slash_command(&t.input.text))
                } else if let Some(i) = self
                    .injected
                    .iter()
                    .position(|q| q.input.event_id == event_id)
                {
                    // Taken into the running turn: delivered, no turn of its own.
                    let q = self.injected.remove(i);
                    self.reply_input(&q.frame_id, joined_ack(event_id));
                    (true, is_slash_command(&q.input.text))
                } else {
                    tracing::warn!(session_id = %self.id, %event_id, "adapter accepted an input that is not in flight");
                    return;
                };
                // It carried the note of a move that stopped background tasks (`prepared`).
                if !slash {
                    self.stopped_by_move = 0;
                }
                self.remember_delivered(event_id, if joined { Taken::Joined } else { Taken::Turn });
            }
            AdapterEvent::QuietTaken { event_ids } => {
                for event_id in event_ids {
                    let Some(i) = self
                        .quiet_out
                        .iter()
                        .position(|q| q.input.event_id == event_id)
                    else {
                        tracing::warn!(session_id = %self.id, %event_id, "adapter took a quiet input that is not in flight");
                        continue;
                    };
                    let q = self.quiet_out.remove(i);
                    self.reply_input(&q.frame_id, quiet_ack(event_id));
                    self.remember_delivered(event_id, Taken::Quiet);
                    // It carried the note of a move that stopped background tasks (`prepared`).
                    self.stopped_by_move = 0;
                }
                if self.quiet_out.is_empty() {
                    // A move that waited for the acks goes, and what came meanwhile runs.
                    self.restart_for_move().await;
                    self.pump().await;
                }
            }
            AdapterEvent::QuietCancelled { event_id } => {
                let Some(i) = self
                    .quiet_out
                    .iter()
                    .position(|q| q.input.event_id == event_id)
                else {
                    tracing::warn!(session_id = %self.id, %event_id, "adapter dropped a quiet input that is not in flight");
                    return;
                };
                // Still marked quiet: it is written again (up to the limit of any input the
                // runtime ends turns without taking).
                let q = self.quiet_out.remove(i);
                self.requeue(q);
                self.pump().await;
            }
            AdapterEvent::TurnEnded { carried, dropped } => {
                self.end_turn(&carried, &dropped);
                self.restart_for_move().await;
                self.pump().await;
            }
            // The runtime's own turn is over: a turn of ours handed meanwhile goes on, and what
            // waited for the end (a move, input that could not join it) goes.
            AdapterEvent::OwnTurnEnded => {
                // A Stop of that turn is complete, as `end_turn` takes it at a turn of ours.
                if self.turn.is_none() {
                    self.stop_asked = false;
                    self.stop_quiet = false;
                    self.mode_cut = false;
                }
                self.restart_for_move().await;
                self.pump().await;
            }
            // A count read from a process already stopped would outlive it.
            AdapterEvent::Subagents(n) => {
                if self.state != ProcessState::Stopped && self.subagents != n {
                    self.subagents = n;
                    self.send_state();
                }
            }
            // As the count: a list read from a process already stopped would outlive it.
            AdapterEvent::LiveSubagents(agents) => {
                if self.state != ProcessState::Stopped {
                    self.live_cleared =
                        agents.is_empty() && (self.live_cleared || self.live.is_some());
                    self.live = (!agents.is_empty()).then(|| (agents.clone(), Instant::now()));
                    self.live_subagents(agents);
                }
            }
            AdapterEvent::BackgroundTasks(n) => {
                if self.state != ProcessState::Stopped && self.background_tasks != n {
                    self.background_tasks = n;
                    self.send_state();
                }
            }
            AdapterEvent::BackgroundQuiet(q) => {
                if self.state != ProcessState::Stopped && self.background_quiet != q {
                    self.background_quiet = q;
                    self.send_state();
                }
            }
            // As the count: a rate read from a process already stopped would outlive it.
            AdapterEvent::TokenRate(r) => {
                if self.state != ProcessState::Stopped && self.token_rate != r {
                    self.token_rate = r;
                    self.tokens_rate(r);
                }
            }
            AdapterEvent::ForegroundCalls(calls) => {
                if self.state != ProcessState::Stopped && self.foreground_calls != calls {
                    self.foreground_calls = calls;
                    self.send_state();
                }
            }
            AdapterEvent::Activity(a) => {
                if self.state != ProcessState::Stopped && self.activity != a {
                    self.activity = a;
                    self.send_state();
                }
            }
            // The rate as it is: any event keeps the hub's turn watchdog off (SPEC §17.3).
            AdapterEvent::Heartbeat => {
                if self.state != ProcessState::Stopped {
                    self.tokens_rate(self.token_rate);
                }
            }
            // The hub makes it the session's model too, by the `system model_not_switched`
            // the adapter sends with it (SPEC §8.1).
            AdapterEvent::ModelKept(m) => self.spec.model = Some(m),
            AdapterEvent::Limits(l) => self.link.send(WorkerFrame::WorkerLimits(l)),
            // Uploaded beside the session's loop, which goes on meanwhile.
            AdapterEvent::TaskOutput(path) => {
                let (link, artifacts, id) = (self.link.clone(), self.artifacts(), self.id);
                tokio::spawn(async move { attach_task_output(&link, &artifacts, id, &path).await });
            }
            // As the count: the commands of a process already stopped stopped with it.
            AdapterEvent::SubagentLeftovers {
                subagent,
                ended_s,
                commands,
            } => {
                if self.state != ProcessState::Stopped {
                    self.link
                        .send(WorkerFrame::SubagentLeftovers(SubagentLeftovers {
                            session_id: self.id,
                            subagent,
                            ended_s,
                            commands,
                        }));
                }
            }
            // As the leftovers: the tasks of a process already stopped stopped with it.
            AdapterEvent::LongRuns { tasks } => {
                if self.state != ProcessState::Stopped {
                    self.link.send(WorkerFrame::LongRuns(LongRuns {
                        session_id: self.id,
                        tasks,
                    }));
                }
            }
            AdapterEvent::RuntimeSessionId(r) => {
                // A start of this task resumes it, as the hub's next `session.start` will
                // (after `/clear` the transcript is another one, SPEC §8.1).
                self.spec.runtime_session_id = Some(r.clone());
                self.runtime_session_id = Some(r);
                self.send_state();
            }
            // As the count: a wakeup of a process already stopped died with it.
            AdapterEvent::Wakeup(at) if self.state != ProcessState::Stopped => {
                self.wake_at = at.map(|at| {
                    let after = (at - chrono::Utc::now()).to_std().unwrap_or_default();
                    Instant::now() + after
                });
            }
            AdapterEvent::Wakeup(_) => {}
            AdapterEvent::Title(t) => {
                if self.title.as_deref() != Some(t.as_str()) {
                    self.title = Some(t);
                    self.send_state();
                }
            }
            AdapterEvent::Cwd(c) => {
                let w = &self.spec.workdir;
                let home = std::path::Path::new(&c) == w.as_path()
                    || crate::sys::canonical(w).is_ok_and(|w| std::path::Path::new(&c) == w);
                let c = (!home).then_some(c);
                if self.agent_cwd != c {
                    self.agent_cwd = c;
                    self.send_state();
                }
            }
            AdapterEvent::AgentOptions(o) => {
                if self.agent_options != o {
                    self.agent_options = o;
                    self.send_state();
                }
            }
            AdapterEvent::Commands(c) => {
                if self.commands.as_ref() != Some(&c) {
                    self.commands = Some(c);
                    self.send_state();
                }
            }
            AdapterEvent::PermissionMode(m) => {
                if self.permission_mode != Some(m) {
                    self.permission_mode = Some(m);
                    self.send_state();
                }
            }
            AdapterEvent::Tools(tools) => self.check_decider_tools(tools).await,
            AdapterEvent::Exited { error } => {
                if self.state == ProcessState::Stopped {
                    return;
                }
                let in_turn = self.turn.is_some();
                tracing::warn!(session_id = %self.id, ?error, in_turn, "agent process exited");
                // Nothing written to the gone process is on its way any more.
                let lost: Vec<Uuid> = self.injected.iter().map(|q| q.input.event_id).collect();
                // The Stop that wrote them still holds: the next process gets them quiet.
                for q in std::mem::take(&mut self.quiet_out).into_iter().rev() {
                    self.queue.push_front(q);
                }
                self.end_turn(&[], &lost);
                self.set_state(ProcessState::Stopped);
                if error.is_some() || in_turn {
                    let text = match &error {
                        Some(e) => format!("Agent process exited: {e}"),
                        None => "Agent process exited during a turn".into(),
                    };
                    self.system_event(&text, "agent_exited");
                }
                if !self.queue.is_empty() {
                    match self.ensure_running().await {
                        Ok(()) => self.pump().await,
                        Err(e) if waits(&e) => {}
                        Err(e) => self.fail_queue(&e),
                    }
                }
            }
        }
    }

    /// Closes the current turn. `carried`: inputs written during it that the runtime runs
    /// next by itself (SPEC §17.2). The turn's own input, carried (it was written during a
    /// turn the runtime began by itself), stays the turn; else the first carried input written
    /// into the turn becomes it, the other carried ones stay written. The turn's own input
    /// neither accepted nor carried goes back to the head of the queue, as does a written one
    /// in `dropped` (the runtime will not take it), in the order they were written (an input
    /// written past a waiting one stands before it), unless a Stop came since the last end
    /// (then it fails: the person cancelled it; after the owner's Stop (SPEC 0.231) it goes
    /// into the agent's history without a turn instead, [`Session::stopped_input`]). Any other
    /// written input stays written: it went into the turn the runtime runs next before this
    /// end reached the session.
    fn end_turn(&mut self, carried: &[Uuid], dropped: &[Uuid]) {
        let stopped = std::mem::take(&mut self.stop_asked);
        let quiet = std::mem::take(&mut self.stop_quiet);
        self.mode_cut = false;
        let mut back = Vec::new();
        let mut next = None;
        if let Some(t) = self.turn.take() {
            if !t.accepted && carried.contains(&t.input.event_id) {
                next = Some(t);
            } else if !t.accepted && stopped && dropped.contains(&t.input.event_id) {
                self.stopped_input(
                    quiet,
                    Queued {
                        frame_id: t.frame_id,
                        input: t.input,
                        requeued: t.requeued,
                        quiet: false,
                    },
                );
            } else if !t.accepted {
                back.push(Queued {
                    frame_id: t.frame_id,
                    input: t.input,
                    requeued: t.requeued,
                    quiet: false,
                });
            }
        }
        let mut still = Vec::new();
        for q in std::mem::take(&mut self.injected) {
            if dropped.contains(&q.input.event_id) && stopped {
                self.stopped_input(quiet, q);
            } else if dropped.contains(&q.input.event_id) {
                back.push(q);
            } else if !carried.contains(&q.input.event_id) {
                still.push(q);
            } else if next.is_none() {
                tracing::info!(session_id = %self.id, event_id = %q.input.event_id, "an input written during the turn starts the next one");
                self.link.mcp().set_turn(self.id, q.input.event_id);
                let joined_ask = q
                    .input
                    .peer
                    .as_ref()
                    .is_some_and(|p| p.mode == PeerMode::Ask);
                next = Some(Turn {
                    frame_id: q.frame_id,
                    input: q.input,
                    accepted: false,
                    requeued: q.requeued,
                    joined_ask,
                });
            } else {
                still.push(q);
            }
        }
        self.injected = still;
        self.turn = next;
        for q in back.into_iter().rev() {
            self.requeue(q);
        }
    }

    /// An input the runtime cancelled on a Stop (SPEC §17.2): after the owner's Stop (`quiet`,
    /// SPEC 0.231) it is written into the agent's history without a turn
    /// ([`Session::mark_quiet`]), after any other it fails instead of running again.
    fn stopped_input(&mut self, quiet: bool, q: Queued) {
        if quiet {
            self.mark_quiet(q);
        } else {
            self.cancelled_by_stop(&q.frame_id, q.input.event_id);
        }
    }

    /// Marks input `q` of the owner's Stop (SPEC 0.231) to be written into the agent's history
    /// without a turn ([`Session::write_quiet`], in `event_id` order): the agent knows it next
    /// time and does not act on it now. A slash command fails: it runs or it does not, it is not
    /// text for the history.
    fn mark_quiet(&mut self, mut q: Queued) {
        // What the runtime gets decides: a message of another session that starts with a path
        // carries a header first and is no command.
        // The hub's request to an approver is no line for the history either: never decided
        // there, and written later perhaps into a process with all its tools (SPEC 0.336). It
        // fails, and the hub gives the request to the owner.
        if q.input.approval.is_some()
            || is_slash_command(&crate::peer::runtime_input(&q.input, false).text)
        {
            self.cancelled_by_stop(&q.frame_id, q.input.event_id);
        } else {
            q.quiet = true;
            self.queue.push_back(q);
        }
    }

    /// Remembers that the runtime took input `event_id` as `taken`, to ack it again as it
    /// was when the hub resends it.
    fn remember_delivered(&mut self, event_id: Uuid, taken: Taken) {
        self.delivered.push_back((event_id, taken));
        if self.delivered.len() > DELIVERED_MEMORY {
            self.delivered.pop_front();
        }
    }

    /// A slash command that waited when the person pressed Stop (SPEC §17.2, 0.231): it fails
    /// instead of running later, since they wanted it gone.
    fn cancelled_by_stop(&self, frame_id: &str, event_id: Uuid) {
        tracing::info!(session_id = %self.id, %event_id, "input cancelled by stop");
        self.reply_input(
            frame_id,
            wire_error(error_code::INTERNAL, "cancelled by Stop".to_string(), false),
        );
    }

    /// Input `q` ended a turn without being taken: back to the head of the queue.
    fn requeue(&mut self, q: Queued) {
        if q.requeued >= MAX_REQUEUES {
            // The runtime keeps ending turns without taking this input: give it up instead of
            // resending it forever (the hub marks it failed after the retries of SPEC §5.2).
            tracing::error!(session_id = %self.id, event_id = %q.input.event_id, "input never taken by the runtime; giving up");
            self.reply_input(
                &q.frame_id,
                wire_error(
                    error_code::INTERNAL,
                    "the runtime ended its turns without taking this input".to_string(),
                    false,
                ),
            );
            return;
        }
        tracing::warn!(session_id = %self.id, event_id = %q.input.event_id, "turn ended before the input was accepted; requeued");
        self.queue.push_front(Queued {
            requeued: q.requeued + 1,
            ..q
        });
    }

    async fn ensure_running(&mut self) -> anyhow::Result<()> {
        if self.slot.is_none() {
            match self.slots.clone().try_acquire_owned() {
                Ok(p) => self.slot = Some(p),
                // Not a failed start (#41): the session waits in the line for a slot and starts
                // when another agent stops (`run`), its inputs held here meanwhile.
                Err(_) => {
                    if !self.waiting_slot {
                        self.waiting_slot = true;
                        tracing::info!(session_id = %self.id, max_sessions = self.max_sessions, "no free slot, the agent waits for one");
                        self.system_event(
                            &format!(
                                "{} agents already run on this worker (max_sessions): this session starts when one of them stops",
                                self.max_sessions
                            ),
                            WAITING_FOR_SLOT,
                        );
                    }
                    return Err(anyhow::Error::new(NoSlot));
                }
            }
        }
        self.take_move();
        self.process_decider = self.spec.decider && self.spec.runtime == Runtime::ClaudeCode;
        self.set_state(ProcessState::Starting);
        if let Err(e) = self.relocate().await {
            tracing::warn!(session_id = %self.id, "agent start failed: {e:#}");
            self.set_state(ProcessState::Stopped);
            return Err(e);
        }
        // Its MCP server may connect as soon as the process runs (SPEC §7.2).
        self.link.mcp().bind(
            self.id,
            &self.spec.session_token,
            crate::mcp::attach::Folders {
                workspace: self.spec.workspace.clone(),
                workdir: self.spec.workdir.clone(),
                limits: self.spec.file_limits,
            },
            crate::mcp::card::CardHome {
                environment: self.spec.environment.clone(),
                provider: self.spec.provider.is_some(),
            },
        );
        // SPEC 0.235: the relays of the hub's MCP servers may ask for these only.
        self.link
            .mcp()
            .set_upstreams(self.id, self.spec.mcp_servers.clone());
        // Iteration 9: the launchers of the machine's servers may ask for these only.
        self.link
            .mcp()
            .set_local(self.id, self.spec.local_mcp.clone());
        // SPEC §8.2: an ACP agent may start its servers with the env it stored with the
        // conversation, the token of an earlier start; the daemon then goes by the process.
        if self.spec.runtime == Runtime::Acp {
            self.link.mcp().set_by_ancestry(self.id);
        }
        // An agent may wait for its MCP servers before the start returns (SPEC §7.2).
        let (mcp, id) = (self.link.mcp.clone(), self.id);
        self.adapter.on_spawn(Arc::new(move |pid| {
            mcp.set_pid(id, crate::mcp::procs::Proc::of(pid))
        }));
        // `mode: resume` from the hub, or this process ran the agent before (kill, idle
        // timeout, crash). The Claude Code adapter checks for the transcript either way.
        let mode = self.spec.permission_mode;
        // SPEC 0.245: the hub's skills, and since 0.315 its agents, as they are now, in a
        // plugin folder; those that could not be had are left out of this start.
        let (skill_dir, skills, agents) = match self
            .skills
            .prepare(self.id, &self.spec.skills, &self.spec.agents)
            .await
        {
            Some((dir, skills, agents)) => (Some(dir), skills, agents),
            None => (None, vec![], vec![]),
        };
        let mut spec = StartSpec {
            skill_dir,
            skills,
            agents,
            ..self.spec.clone()
        };
        // A provider key kept in Vaultwarden is read at every start, into this copy only: a key
        // changed there is the next start's, and the session's own spec never holds it.
        if let Some(p) = spec.provider.as_mut() {
            if let Some(k) = p.api_key_vault.take() {
                tracing::info!(session_id = %self.id, provider = %p.name, entry = %k.entry, "reading a provider key from Vaultwarden");
                match crate::vault::read_for(&k.rbw, &k.entry, k.field.as_deref(), false).await {
                    Ok(v) => p.api_key = Some(crate::token::Secret::new(v)),
                    Err(e) => {
                        let e = anyhow::Error::new(ProviderKeyUnreadable(format!(
                            "the key of the provider {} could not be read from Vaultwarden: {e}",
                            p.name
                        )));
                        tracing::warn!(session_id = %self.id, "agent start failed: {e:#}");
                        self.set_state(ProcessState::Stopped);
                        return Err(e);
                    }
                }
            }
        }
        let r = if self.started_once || self.resume_requested {
            self.adapter.resume(&spec).await
        } else {
            self.adapter.start(&spec).await
        };
        match r {
            Ok(()) => {
                self.started_once = true;
                // What the process was started with, until it reports otherwise.
                self.permission_mode = Some(mode);
                self.asked_mode = mode;
                self.ask_refused = false;
                // Its MCP server is accepted only from inside this process (SPEC §7.2).
                // With its start stamp: its number after it exits proves nothing.
                let agent = self.adapter.pid().and_then(crate::mcp::procs::Proc::of);
                self.link.mcp().set_pid(self.id, agent);
                self.set_state(ProcessState::Running);
                Ok(())
            }
            Err(e) => {
                tracing::warn!(session_id = %self.id, "agent start failed: {e:#}");
                self.set_state(ProcessState::Stopped);
                Err(e)
            }
        }
    }

    /// Hands the session to the other writer or holder (SPEC §9.3): the process stops at
    /// once, a turn in progress included. The other process continues the transcript from
    /// what it read when it opened it, so whatever this agent did afterwards would land on a
    /// branch nobody continues. Queued input stays `pending` in the hub, `session.state`
    /// says `locked_by: vscode`.
    async fn release(&mut self) {
        // One that waits for a slot leaves the line: no agent of hqc starts on a transcript
        // VS Code goes on with (#41).
        if self.waiting_slot {
            self.waiting_slot = false;
            self.released = true;
            self.queue.clear();
            tracing::info!(session_id = %self.id, "the session continues elsewhere (VS Code); it no longer waits for a slot");
            return;
        }
        if self.state == ProcessState::Stopped {
            return;
        }
        self.released = true;
        self.queue.clear();
        tracing::info!(session_id = %self.id, in_turn = self.turn.is_some(), "the session continues elsewhere (VS Code); stopping the agent");
        self.kill_process("continued in VS Code").await;
    }

    /// Nothing runs in the process: no turn (the runtime's own included), no subagent, no
    /// background task. Such a process may exit by itself ([`Adapter::close`]); any other is
    /// killed.
    fn quiet(&self) -> bool {
        self.turn.is_none()
            && !self.adapter.runs_own_turn()
            && self.subagents == 0
            && self.background_tasks == 0
    }

    /// SPEC 0.336: a process started as a decider whose runtime lists any tool but the
    /// decider's (a CLI that reads `--tools ""` otherwise, a plugin's MCP server) is killed
    /// before it can call one: the list comes with `system init`, before the model's first
    /// answer. Everything written into it or waiting for it fails, not to be sent again, so the
    /// hub gives the approvals among them to the owner at once; the session's feed says why.
    async fn check_decider_tools(&mut self, tools: Vec<String>) {
        if !self.process_decider || self.state == ProcessState::Stopped {
            return;
        }
        let allowed: Vec<String> = hqc_proto::mcp::DECIDER_TOOLS
            .iter()
            .map(|t| format!("mcp__hqc__{t}"))
            .collect();
        let extra: Vec<String> = tools.into_iter().filter(|t| !allowed.contains(t)).collect();
        if extra.is_empty() {
            return;
        }
        let why = format!(
            "The approver's agent started with tools beyond hqc_read and hqc_decide ({}): it was stopped, and the requests it had go to the owner",
            extra.join(", ")
        );
        tracing::error!(session_id = %self.id, "{why}");
        let mut frames: Vec<String> = self.turn.take().map(|t| t.frame_id).into_iter().collect();
        frames.extend(
            std::mem::take(&mut self.injected)
                .into_iter()
                .map(|q| q.frame_id),
        );
        frames.extend(
            std::mem::take(&mut self.quiet_out)
                .into_iter()
                .map(|q| q.frame_id),
        );
        frames.extend(self.queue.drain(..).map(|q| q.frame_id));
        self.kill_process("the decider's tools were not cut down")
            .await;
        for f in frames {
            self.reply_input(&f, wire_error(error_code::INTERNAL, why.clone(), false));
        }
        self.system_event(&why, "decider_tools");
    }

    async fn kill_process(&mut self, why: &str) {
        self.end_process(why, false).await;
    }

    /// [`Session::kill_process`] for a process with nothing running: it is let to exit by
    /// itself ([`Adapter::close`]).
    async fn close_process(&mut self, why: &str) {
        self.end_process(why, true).await;
    }

    async fn end_process(&mut self, why: &str, close: bool) {
        // A session that waits for a slot leaves the line: a restart that needs one again
        // joins it at its end.
        self.waiting_slot = false;
        if self.state == ProcessState::Stopped {
            return;
        }
        self.set_state(ProcessState::Stopping);
        let ended = if close {
            self.adapter.close().await
        } else {
            self.adapter.kill().await
        };
        if let Err(e) = ended {
            tracing::warn!(session_id = %self.id, "kill ({why}) failed: {e:#}");
        }
        if let Some(t) = self.turn.take() {
            tracing::info!(session_id = %self.id, event_id = %t.input.event_id, "turn lost: {why}");
        }
        // Not given to the runtime, or not taken: still `pending` in the hub, which sends
        // them again.
        self.injected.clear();
        self.quiet_out.clear();
        // The turn a Stop was meant for ended with the process.
        self.stop_asked = false;
        self.stop_quiet = false;
        self.mode_cut = false;
        self.set_state(ProcessState::Stopped);
    }

    /// Every queued input gets the start failure; the hub counts them (SPEC §5.2).
    fn fail_queue(&mut self, e: &anyhow::Error) {
        let transcript = self.transcript();
        for q in self.queue.drain(..) {
            self.link
                .reply_input(self.id, transcript.as_deref(), &q.frame_id, start_failed(e));
        }
    }

    fn set_state(&mut self, s: ProcessState) {
        if s == ProcessState::Stopped {
            self.slot = None;
            // Its MCP server is gone with it; a call still open fails.
            self.link.mcp().unbind(self.id);
            // And its subagents, background tasks, foreground calls and wakeup; the next
            // process counts its own.
            self.subagents = 0;
            self.wake_at = None;
            self.live = None;
            // Its `session.state` counts nothing, which drops the hub's list.
            self.live_cleared = false;
            self.live_subagents(vec![]);
            self.background_tasks = 0;
            self.background_quiet = false;
            if self.token_rate != 0 {
                self.token_rate = 0;
                self.tokens_rate(0);
            }
            self.foreground_calls.clear();
            self.activity = None;
            // The next process starts in the work directory.
            self.agent_cwd = None;
            self.agent_options.clear();
            for id in std::mem::take(&mut self.mcp_pending) {
                self.link.reply(&id, not_running());
            }
            for q in std::mem::take(&mut self.side_pending) {
                self.side_answer(q, None, Some(SIDE_PROCESS_ENDED));
            }
        }
        if self.state != s {
            self.state = s;
            self.send_state();
        }
    }

    fn send_state(&self) {
        if self.forgotten {
            return;
        }
        self.link.send(WorkerFrame::SessionState {
            session_id: self.id,
            process_state: self.state,
            runtime_session_id: self.transcript(),
            locked_by: if self.released {
                LockedBy::Vscode
            } else if self.state == ProcessState::Stopped {
                LockedBy::None
            } else {
                LockedBy::Hqc
            },
            title: self.title.clone(),
            held_by: None,
            commands: self
                .commands
                .as_ref()
                .map(|c| c.iter().map(|c| c.name.clone()).collect()),
            command_info: self.commands.clone(),
            permission_mode: self.permission_mode,
            subagents: self.subagents,
            background_tasks: self.background_tasks,
            background_quiet: self.background_quiet,
            foreground_calls: self.foreground_calls.clone(),
            activity: self.activity.clone(),
            agent_cwd: self.agent_cwd.clone(),
            agent_options: self.agent_options.clone(),
        });
    }

    /// `subagents.live` with `agents`: sent directly, never stored (SPEC §4).
    fn live_subagents(&self, agents: Vec<hqc_proto::event::LiveSubagent>) {
        let ev = crate::adapter::new_event(
            self.id,
            hqc_proto::event::Author::Agent { id: self.id },
            EventKind::SubagentsLive { agents },
        );
        if let Err(e) = self.link.event(ev) {
            tracing::error!(session_id = %self.id, "subagents.live not sent: {e:#}");
        }
    }

    /// `tokens.rate` with `output_per_s`: sent directly, never stored (SPEC §4).
    fn tokens_rate(&self, output_per_s: u32) {
        let ev = crate::adapter::new_event(
            self.id,
            hqc_proto::event::Author::Agent { id: self.id },
            EventKind::TokensRate { output_per_s },
        );
        if let Err(e) = self.link.event(ev) {
            tracing::error!(session_id = %self.id, "tokens.rate not sent: {e:#}");
        }
    }

    fn system_event(&self, text: &str, code: &str) {
        let ev = crate::adapter::new_event(
            self.id,
            hqc_proto::event::Author::System,
            EventKind::System {
                level: None,
                text: text.into(),
                code: code.into(),
                call_id: None,
                status: None,
                task_id: None,
                from_session_id: None,
                usage: None,
                workflow: None,
                fork: None,
                compaction: None,
                model: None,
                goal: None,
                shared_secret: None,
                mcp_servers: None,
            },
        );
        if let Err(e) = self.link.event(ev) {
            tracing::error!(session_id = %self.id, "outbox write failed: {e:#}");
        }
    }
}

/// `system.code` of a turn that failed because the worker's Claude Code is signed out (SPEC
/// 0.185).
pub const CLAUDE_SIGNED_OUT: &str = "claude_signed_out";

/// The error of a side question whose process ended before it answered.
pub const SIDE_PROCESS_ENDED: &str = "The agent's process ended before the answer";

/// [`Session::ensure_running`] found no free slot: the session waits for one, which is no
/// failed start.
#[derive(Debug)]
struct NoSlot;

impl std::fmt::Display for NoSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("waiting for a free slot (max_sessions)")
    }
}

impl std::error::Error for NoSlot {}

/// The session waits for a slot: not a failure to report.
fn waits(e: &anyhow::Error) -> bool {
    e.is::<NoSlot>()
}

/// The key of the session's provider could not be read from Vaultwarden. Not retryable: a
/// pinentry window the read left open stays open on this machine, and the hub's retries (three,
/// seconds apart) would only stack more of them; the owner unlocks `rbw` and sends again.
#[derive(Debug)]
struct ProviderKeyUnreadable(String);

impl std::fmt::Display for ProviderKeyUnreadable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ProviderKeyUnreadable {}

fn start_failed(e: &anyhow::Error) -> WorkerFrame {
    wire_error(
        error_code::AGENT_START_FAILED,
        format!("{e:#}"),
        !e.is::<ProviderKeyUnreadable>(),
    )
}

/// The most of a background task's output uploaded: 2 MB, what "Open" of a text shows in the
/// client (SPEC §8.1).
const MAX_TASK_OUTPUT: u64 = 2 * 1024 * 1024;

/// The output file `path` of a background task that ended ([`AdapterEvent::TaskOutput`]) as an
/// `attachment` of session `id` (SPEC §8.1): a regular file, opened as `hqc_attach` opens one
/// (no symlink in its last component), is uploaded as `hqc_attach` uploads, its last
/// [`MAX_TASK_OUTPUT`] bytes, or the session's artifact limit if that is lower, when it is
/// larger (where a failed build says why; the CLI gives the model the tail too), which the
/// caption then says; the event is the agent's, `text`,
/// named as the file. A file that is not there, not regular or empty, or an upload the hub
/// refuses, gives no event.
async fn attach_task_output(link: &HubLink, artifacts: &ArtifactClient, id: Uuid, path: &Path) {
    use hqc_proto::event::{ArtifactKind, Author};
    use std::io::{Seek, SeekFrom};
    let (mut file, size) = match crate::mcp::attach::open_regular(path, u64::MAX) {
        Ok(f) => f,
        Err(e) => {
            tracing::info!(session_id = %id, path = %path.display(), "task output not attached: {}", e.message);
            return;
        }
    };
    if size == 0 {
        tracing::info!(session_id = %id, path = %path.display(), "task output empty, not attached");
        return;
    }
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    // The session's artifact limit can be lower than the tail (`HQC_ARTIFACT_MAX_MB=1`).
    let sent = size.min(MAX_TASK_OUTPUT).min(artifacts.max_artifact());
    if let Err(e) = file.seek(SeekFrom::Start(size - sent)) {
        tracing::warn!(session_id = %id, path = %path.display(), "task output not attached: {e}");
        return;
    }
    let artifact_id = match artifacts
        .upload(id, file, sent, &name, Some(ArtifactKind::Text))
        .await
    {
        Ok(a) => a,
        Err(e) => {
            tracing::warn!(session_id = %id, path = %path.display(), code = %e.code, "task output upload: {}", e.message);
            return;
        }
    };
    tracing::info!(session_id = %id, path = %path.display(), %artifact_id, size, "task output attached");
    let ev = crate::adapter::new_event(
        id,
        Author::Agent { id },
        EventKind::Attachment {
            artifact_id,
            kind: ArtifactKind::Text,
            name,
            caption: (sent < size).then(|| format!("The last {sent} of {size} bytes")),
        },
    );
    if let Err(e) = link.event(ev) {
        tracing::error!(session_id = %id, "outbox write failed: {e:#}");
    }
}

async fn sleep_until_opt(t: Option<Instant>) {
    match t {
        Some(t) => tokio::time::sleep_until(t).await,
        None => std::future::pending().await,
    }
}
