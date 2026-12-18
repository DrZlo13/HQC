//! The generic ACP adapter (SPEC §8.2, iteration 10): one agent process per session that speaks
//! the Agent Client Protocol v1 over stdio (JSON-RPC, one message per line).
//!
//! Nothing here knows an agent by name: what is particular to one is its `[acp_agents.<name>]`
//! table of `worker.toml` ([`AcpAgent`]): the command, its own ids of hqc's modes and the config option that may carry them, a start flag for Allow all,
//! a warning.
//!
//! - `start`/`resume`: the process in the session's working folder with its environment (§14),
//!   `initialize` (no `fs`, no `terminal`: the agent uses its own tools), then `session/resume`
//!   (no replay: hqc has the history) or `session/load` (its replay is dropped) of the session's
//!   `runtime_session_id`, else `session/new`; hqc's MCP servers go in `mcpServers`; the mode and
//!   the model are set through the agent's modes or config options. ACP has no system prompt:
//!   a session's (an agent's role in a room) goes in front of the first prompt of a session
//!   made by `session/new`, whose id is reported only once that prompt is sent.
//! - `input`: `session/prompt`; the reply ends the turn ([`AdapterEvent::TurnEnded`]).
//! - A turn the agent begins by itself (an update with no turn running: Antigravity CLI after a
//!   daemon command it started ends) is held as a turn of its own ([`Adapter::runs_own_turn`],
//!   `status running` with no input); it ends once the agent is quiet
//!   ([`AcpOptions::own_turn_settle`] after a `usage_update`, else
//!   [`AcpOptions::own_turn_quiet`]) with its final message, `usage` and
//!   [`AdapterEvent::OwnTurnEnded`]. Daemon commands not yet ended count as background tasks.
//! - With `steer = "prompt"` (an agent known to take it), input goes into a running turn as
//!   another `session/prompt`: the earlier one's answer then ends nothing, the turn goes on
//!   under the new one; so does input given during a turn of the agent's own.
//! - `stop`: `session/cancel`; an agent that does not end the turn within
//!   [`AcpOptions::stop_grace`] is ended.
//! - `session/request_permission`: the worker's `deny` (a reject without a card), its allow
//!   rules and hqc's folder rules (allowed once without a card), else `approval.request` with
//!   the agent's own options. The worker sees only what the agent asks (SPEC §8.2).
//! - `elicitation/create` (form mode, offered in `clientCapabilities.elicitation`): the agent
//!   asks the person → `clarify.request` with the agent's name as `server`, the questions of
//!   its form, answered with the elicitation's action, as an MCP server's form is.
//! - An auth-required error (`-32000`) is `system agent_signed_out`: the agent is signed in on the
//!   machine (RUNBOOK).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{bail, Context};
use async_trait::async_trait;
use hqc_proto::event::{
    AgentTask, ApprovalCanonical, ApprovalOption, Author, CancelReason, ClarifyAction,
    ClarifyAnswer, EventKind, SessionState, TaskStatus,
};
use hqc_proto::frame::{
    AgentOption, AgentOptionValue, PermissionMode, Runtime, SessionInput, SlashCommand,
    AGENT_OPTION_CATEGORIES,
};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, BufReader};
use uuid::Uuid;

use super::claude_code::engine::{
    elicitation_answer, form_fields, preview, Fields, ELICITATION_LIMIT, ELICITATION_UNSUPPORTED,
    PREVIEW_LIMIT,
};
use super::claude_code::process::{CommandSpec, OsSpawner, Sig, SignalFn, Spawner};
use super::claude_code::McpLaunch;
use super::jsonrpc::{answer_of, read_loop, Handler, NoHandler, Rpc, RpcError, METHOD_NOT_FOUND};
use super::{
    new_event, Adapter, AdapterEvent, AdapterFactory, AgentGone, EventSink, ResultFiles, SpawnHook,
};
use crate::config::{AcpAgent, AcpSteer, Config, StartSpec};
use crate::permissions::Policy;

/// `system.code` of a turn or start the agent refused because it is not signed in on the
/// machine (SPEC §4, §8.2).
pub const AGENT_SIGNED_OUT: &str = "agent_signed_out";
/// `system.code` of a session whose agent could not continue its earlier conversation and
/// started a new one (SPEC §4, §8.2).
pub const CONVERSATION_LOST: &str = "acp_conversation_lost";
/// `system.code` of a permission request the worker's `deny` refused (SPEC §4).
pub const POLICY_DENIED: &str = "policy_denied";

/// The factory's settings.
#[derive(Clone)]
pub struct AcpOptions {
    /// How the agents start hqc's MCP servers (SPEC §7.2); `None`: they get none.
    pub mcp: Option<McpLaunch>,
    /// The key store and the agents' sockets, for an environment with `ssh_keys` (T44).
    pub ssh: crate::ssh::Store,
    /// How long `initialize` and the session's setup may take.
    pub setup_timeout: Duration,
    /// How long an agent has to end its turn after `session/cancel`.
    pub stop_grace: Duration,
    /// How long a process has after SIGTERM before SIGKILL.
    pub kill_grace: Duration,
    /// How long a turn of the agent's own lasts after its last update that is no
    /// `usage_update`, with no tool call of it running and nothing asked.
    pub own_turn_quiet: Duration,
    /// The same after a `usage_update`, which the agent sends when a step of the model ends.
    pub own_turn_settle: Duration,
}

impl AcpOptions {
    pub fn from_config(cfg: &Config) -> Self {
        Self {
            mcp: None,
            ssh: cfg.ssh.clone(),
            setup_timeout: Duration::from_secs(60),
            stop_grace: Duration::from_secs(10),
            kill_grace: Duration::from_secs(5),
            own_turn_quiet: Duration::from_secs(30),
            own_turn_settle: Duration::from_secs(3),
        }
    }
}

/// The factory of [`AcpAdapter`]s, for the agents of `worker.toml`.
#[derive(Clone)]
pub struct AcpAdapters {
    opts: Arc<AcpOptions>,
    spawner: Arc<dyn Spawner>,
}

impl AcpAdapters {
    pub fn new(opts: AcpOptions, spawner: Arc<dyn Spawner>) -> Self {
        Self {
            opts: Arc::new(opts),
            spawner,
        }
    }

    pub fn from_config(cfg: &Config) -> Self {
        Self::new(AcpOptions::from_config(cfg), Arc::new(OsSpawner))
    }

    /// Give every session hqc's MCP servers (SPEC §7.2).
    pub fn with_mcp(mut self, mcp: McpLaunch) -> Self {
        Arc::make_mut(&mut self.opts).mcp = Some(mcp);
        self
    }

    pub fn supports(&self, runtime: Runtime) -> bool {
        runtime == Runtime::Acp
    }

    pub fn create(&self, spec: &StartSpec, events: EventSink) -> Box<dyn Adapter> {
        Box::new(AcpAdapter {
            session_id: spec.session_id,
            opts: self.opts.clone(),
            spawner: self.spawner.clone(),
            events,
            run: None,
            on_spawn: None,
        })
    }
}

/// What `initialize` told about an agent, for `hello` (SPEC §5.4).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Probe {
    pub version: Option<String>,
    pub load_session: bool,
    pub resume: bool,
    pub image: bool,
}

/// Starts `agent` in `cwd` with no session, asks `initialize` and ends it: what `hello` says
/// of the agent. `Err`: the binary is missing or does not speak ACP.
pub async fn probe(agent: &AcpAgent, cwd: PathBuf, timeout: Duration) -> anyhow::Result<Probe> {
    probe_with(&OsSpawner, agent, cwd, timeout).await
}

pub async fn probe_with(
    spawner: &dyn Spawner,
    agent: &AcpAgent,
    cwd: PathBuf,
    timeout: Duration,
) -> anyhow::Result<Probe> {
    let mut env = crate::adapter::claude_code::child_env(std::env::vars());
    for (k, v) in agent.env.iter() {
        env.retain(|(x, _)| x != k);
        env.push((k.into(), v.into()));
    }
    let cmd = CommandSpec {
        program: agent.command.clone(),
        args: agent.args.clone(),
        cwd,
        env,
    };
    let spawned = spawner
        .spawn(&cmd)
        .with_context(|| format!("spawning {}", cmd.program.display()))?;
    let signal = spawned.signal;
    let rpc = Rpc::new(spawned.stdin, true);
    let reader = tokio::spawn(read_loop(spawned.stdout, rpc.clone(), Arc::new(NoHandler)));
    let r = tokio::time::timeout(timeout, rpc.request("initialize", initialize_params())).await;
    let _ = signal(Sig::Terminate);
    reader.abort();
    let v = match r {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => bail!("initialize: {e}"),
        Err(_) => bail!("no answer to initialize in {} s", timeout.as_secs()),
    };
    let caps = Caps::of(&v);
    Ok(Probe {
        version: v["agentInfo"]["version"].as_str().map(str::to_owned),
        load_session: caps.load_session,
        resume: caps.resume,
        image: v["agentCapabilities"]["promptCapabilities"]["image"] == true,
    })
}

/// What the answer to `initialize` offers for sessions.
#[derive(Debug, Clone, Copy, Default)]
struct Caps {
    load_session: bool,
    resume: bool,
    close: bool,
}

impl Caps {
    fn of(init: &Value) -> Self {
        let a = &init["agentCapabilities"];
        let s = &a["sessionCapabilities"];
        Self {
            load_session: a["loadSession"] == true,
            resume: s["resume"].is_object(),
            close: s["close"].is_object(),
        }
    }
}

fn initialize_params() -> Value {
    json!({
        "protocolVersion": 1,
        // The worker reads and writes no file and runs no terminal for the agent (SPEC §8.2);
        // the agent's questions come as forms (`elicitation/create`), not links.
        "clientCapabilities": {
            "fs": {"readTextFile": false, "writeTextFile": false},
            "terminal": false,
            "elicitation": {"form": {}},
        },
        "clientInfo": {"name": "hqc", "version": env!("CARGO_PKG_VERSION")},
    })
}

// ----------------------------------------------------------------------------------------------
// The session.

/// A request of the agent's waiting for the person.
struct Asked {
    rpc_id: Value,
    kind: AskedKind,
}

enum AskedKind {
    /// `session/request_permission` with the agent's options.
    Permission { options: Vec<Value> },
    /// `elicitation/create`: the properties of its form by position, as the questions.
    Elicitation { fields: Fields },
}

impl Asked {
    /// The answer when the request is closed without one: a permission request `cancelled`, a
    /// form `cancel`.
    fn cancelled(&self) -> Value {
        match self.kind {
            AskedKind::Permission { .. } => json!({"outcome": {"outcome": "cancelled"}}),
            AskedKind::Elicitation { .. } => json!({"action": "cancel"}),
        }
    }
}

/// What the reader and the adapter share.
struct Shared {
    session_id: Uuid,
    agent: Arc<AcpAgent>,
    events: EventSink,
    policy: Policy,
    folder_rules: Option<crate::permissions::FolderRules>,
    workspace: PathBuf,
    /// The MCP servers given in `mcpServers` ([`mcp_tool`]).
    mcp_names: Vec<String>,
    /// The agent's session id.
    acp_session: Option<String>,
    /// `session/load` replays the conversation: dropped, hqc has it.
    replaying: bool,
    turn: Option<Turn>,
    asked: BTreeMap<String, Asked>,
    /// Forms the end of a turn closed ([`Shared::end_turn`]): their JSON-RPC ids and answers,
    /// sent by the handler that ended it.
    unanswered: Vec<(Value, Value)>,
    /// The agent's modes (`session/set_mode`) and config options as last told.
    mode_ids: Vec<String>,
    config_options: Vec<Value>,
    /// The mode the session runs in, as last set or told.
    mode: PermissionMode,
    /// The mode hqc asked for last (the session's, as the agent's table can run it); after a
    /// refused switch or a start that fell back, the lower of it and the one before: the worker
    /// answers permission requests itself only while both are Allow all
    /// ([`Shared::allow_all`]), so a switch down stops that at once, refused or not.
    wanted: PermissionMode,
    /// `mode` comes from an id of the agent its table does not name (taken as Allow all): never
    /// one the worker answers requests in.
    unknown_mode: bool,
    /// The process started with the agent's `allow_all_args`: it runs Allow all whatever the
    /// agent says it is in (Antigravity CLI reports `default`) and leaves it only by a restart.
    allow_all_flag: bool,
    /// The agent took the mode hqc last set and has not moved since: a switch to the same
    /// mode may be skipped only then.
    confirmed: bool,
    /// Context use as the last `usage_update` said it.
    context: Option<(u64, u64)>,
    cost: Option<f64>,
    /// The number of the last `session/prompt` sent ([`Turn::prompt`]).
    prompt_seq: u64,
    /// The prompts not answered yet: their number by their JSON-RPC id. Their answers are
    /// handled where they come among the updates ([`SessionHandler::response`]): an update
    /// after the answer is not part of the turn it ended.
    prompt_ids: HashMap<u64, u64>,
    /// The daemon commands the agent started and has not reported ended (`rawInput.IsDaemon`,
    /// Antigravity CLI): they outlive the turn, and the agent goes on by itself when one ends.
    daemons: BTreeSet<String>,
    /// When the last update came, and whether it was a `usage_update`: when a turn of the
    /// agent's own is over ([`Shared::quiet_end`]).
    last_update: Instant,
    settled: bool,
    /// The session's system prompt (an agent's role in a room, SPEC §8.2) and the id of the
    /// new agent session it has not reached yet: it goes in front of that session's first
    /// prompt, and the id is reported only once that prompt is sent ([`Run::prompt`]), so a
    /// session the agent continues has it in its history and never gets it again.
    role: Option<(String, String)>,
}

/// The text of the first prompt of a new agent session whose session has the system prompt
/// `role` (SPEC §8.2): ACP has no field for it.
fn with_role(role: &str, text: &str) -> String {
    format!(
        "[hqc system prompt | your instructions for this whole conversation]\n{role}\n\n---\n\n{text}"
    )
}

/// The running turn.
#[derive(Default)]
struct Turn {
    /// The input it runs for; `None`: the agent began it by itself.
    input: Option<Uuid>,
    /// The `session/prompt` whose answer ends it, by [`Shared::prompt_seq`]: the last one sent
    /// in it. `None`: a turn of the agent's own, which ends when the agent is quiet.
    prompt: Option<u64>,
    /// The text since the last tool call: the final message at the end.
    text: String,
    thinking: String,
    tools: HashMap<String, Instant>,
    /// The tokens of the answers of earlier prompts of the turn (steering).
    tokens: Tokens,
    /// The mode the turn began in: the agent applies a mode set during a turn only from the
    /// next one ([`Adapter::turn_keeps_mode`]).
    mode: PermissionMode,
}

/// The tokens of a turn where the agent reports them (`usage` of the answer to
/// `session/prompt`, not yet part of ACP v1).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Tokens {
    input: Option<u64>,
    output: Option<u64>,
    cache_read: Option<u64>,
    cache_write: Option<u64>,
}

impl Tokens {
    fn of(answer: &Value) -> Self {
        let usage = &answer["usage"];
        let tok = |k: &str| usage[k].as_u64();
        let (input, output) = (tok("inputTokens"), tok("outputTokens"));
        // Agents differ on whether `inputTokens` holds the cache: when it and the output add
        // up to `totalTokens`, it does (the check the Strands SDK documents), and
        // `input_tokens` is the part outside the cache, as for every runtime.
        let input = match (input, output, tok("totalTokens")) {
            (Some(i), Some(o), Some(t)) if i.saturating_add(o) == t => Some(
                i.saturating_sub(tok("cachedReadTokens").unwrap_or(0))
                    .saturating_sub(tok("cachedWriteTokens").unwrap_or(0)),
            ),
            (i, _, _) => i,
        };
        Self {
            input,
            output,
            cache_read: tok("cachedReadTokens"),
            cache_write: tok("cachedWriteTokens"),
        }
    }

    fn add(self, o: Self) -> Self {
        let sum = |a: Option<u64>, b: Option<u64>| match (a, b) {
            (None, None) => None,
            (a, b) => Some(a.unwrap_or(0).saturating_add(b.unwrap_or(0))),
        };
        Self {
            input: sum(self.input, o.input),
            output: sum(self.output, o.output),
            cache_read: sum(self.cache_read, o.cache_read),
            cache_write: sum(self.cache_write, o.cache_write),
        }
    }
}

impl Shared {
    fn event(&self, kind: EventKind) -> AdapterEvent {
        let author = match &kind {
            EventKind::System { .. } => Author::System,
            _ => Author::Agent {
                id: self.session_id,
            },
        };
        AdapterEvent::Event(new_event(self.session_id, author, kind))
    }

    fn system(&self, code: &str, text: String) -> AdapterEvent {
        self.event(EventKind::System {
            level: None,
            text,
            code: code.into(),
            call_id: None,
            status: None,
            task_id: None,
            from_session_id: None,
            usage: None,
            fork: None,
            compaction: None,
            model: None,
            goal: None,
            shared_secret: None,
        })
    }

    fn signed_out(&self) -> AdapterEvent {
        self.system(
            AGENT_SIGNED_OUT,
            format!(
                "The agent {} is not signed in on this machine: sign it in there (RUNBOOK)",
                self.agent.name
            ),
        )
    }

    /// The thinking written so far, as one event.
    fn flush_thinking(&mut self, out: &mut Vec<AdapterEvent>) {
        let Some(t) = self.turn.as_mut() else {
            return;
        };
        let text = std::mem::take(&mut t.thinking);
        if !text.trim().is_empty() {
            out.push(self.event(EventKind::AgentThinking { text }));
        }
    }

    /// The text written so far, as a message that is not the final one: a tool call follows.
    fn flush_text(&mut self, out: &mut Vec<AdapterEvent>) {
        self.flush_thinking(out);
        let Some(t) = self.turn.as_mut() else {
            return;
        };
        let text = std::mem::take(&mut t.text);
        let input = t.input;
        if !text.trim().is_empty() {
            out.push(self.event(EventKind::AgentMessage {
                text,
                r#final: false,
                in_reply_to: input,
                runtime: false,
                interrupted: false,
                refusal: false,
                approval_turn: false,
            }));
        }
    }

    /// A `session/update` notification (`params.update`).
    fn update(&mut self, u: &Value) -> Vec<AdapterEvent> {
        let mut out = Vec::new();
        if self.replaying {
            return out;
        }
        let kind = u["sessionUpdate"].as_str().unwrap_or("");
        self.last_update = Instant::now();
        self.settled = kind == "usage_update";
        // The agent works with no turn running: a turn of its own (Antigravity CLI goes on by
        // itself when a daemon command it started ends, with no `session/prompt` open). Not on
        // the end of any other call, which an agent may report late.
        let id = u["toolCallId"].as_str();
        let ended = matches!(u["status"].as_str(), Some("completed" | "failed"));
        let own = self.turn.is_none()
            && match kind {
                "agent_message_chunk" | "agent_thought_chunk" | "tool_call" | "plan" => true,
                "tool_call_update" => ended && id.is_some_and(|id| self.daemons.contains(id)),
                _ => false,
            };
        if let (Some(id), "tool_call" | "tool_call_update") = (id, kind) {
            let before = self.daemons.len();
            if ended {
                self.daemons.remove(id);
            } else if u["rawInput"]["IsDaemon"] == true {
                self.daemons.insert(id.to_owned());
            }
            if self.daemons.len() != before {
                out.push(AdapterEvent::BackgroundTasks(self.daemons.len() as u32));
            }
        }
        if own {
            tracing::info!(session_id = %self.session_id, update = kind, "the ACP agent began a turn by itself");
            self.turn = Some(Turn {
                mode: self.mode,
                ..Turn::default()
            });
            out.push(self.event(EventKind::Status {
                state: SessionState::Running,
                detail: None,
                in_reply_to: None,
            }));
        }
        match kind {
            "agent_message_chunk" => {
                if let Some(text) = chunk_text(&u["content"]) {
                    self.flush_thinking(&mut out);
                    if let Some(t) = self.turn.as_mut() {
                        t.text.push_str(&text);
                    }
                    out.push(self.event(EventKind::AgentDelta {
                        text,
                        reset: false,
                        thinking: false,
                    }));
                }
            }
            "agent_thought_chunk" => {
                if let Some(text) = chunk_text(&u["content"]) {
                    if let Some(t) = self.turn.as_mut() {
                        t.thinking.push_str(&text);
                    }
                    out.push(self.event(EventKind::AgentDelta {
                        text,
                        reset: false,
                        thinking: true,
                    }));
                }
            }
            "tool_call" => {
                let Some(id) = u["toolCallId"].as_str().map(str::to_owned) else {
                    return out;
                };
                self.flush_text(&mut out);
                if let Some(t) = self.turn.as_mut() {
                    t.tools.insert(id.clone(), std::time::Instant::now());
                }
                let title = u["title"].as_str().unwrap_or("");
                // A tool of a server the worker gave the agent goes by its name as Claude
                // Code's does, so the client draws hqc's own tools as their blocks (SPEC §8.2).
                let (tool, args_preview) = match mcp_tool(u, &self.mcp_names) {
                    Some((server, tool)) => {
                        let args = mcp_args(&server, &tool, &u["rawInput"]);
                        let preview = super::claude_code::engine::args_preview(&tool, &args);
                        (tool, preview)
                    }
                    None => (
                        tool_name(title, u["kind"].as_str()),
                        execute_preview(u["kind"].as_str(), u.get("rawInput"))
                            .unwrap_or_else(|| args_preview(title, u.get("rawInput"))),
                    ),
                };
                out.push(self.event(EventKind::ToolCall {
                    call_id: id.clone(),
                    tool,
                    args_preview,
                }));
                if let s @ ("completed" | "failed") = u["status"].as_str().unwrap_or("") {
                    out.push(self.tool_result(
                        &id,
                        s == "failed",
                        &u["content"],
                        u.get("rawOutput"),
                    ));
                }
            }
            "tool_call_update" => {
                let Some(id) = u["toolCallId"].as_str() else {
                    return out;
                };
                if let s @ ("completed" | "failed") = u["status"].as_str().unwrap_or("") {
                    out.push(self.tool_result(
                        id,
                        s == "failed",
                        &u["content"],
                        u.get("rawOutput"),
                    ));
                }
            }
            "plan" => {
                let items = u["entries"]
                    .as_array()
                    .map(Vec::as_slice)
                    .unwrap_or_default()
                    .iter()
                    .map(|e| AgentTask {
                        subject: preview(e["content"].as_str().unwrap_or(""), PREVIEW_LIMIT),
                        status: match e["status"].as_str() {
                            Some("pending") => TaskStatus::Pending,
                            Some("in_progress") => TaskStatus::InProgress,
                            Some("completed") => TaskStatus::Completed,
                            _ => TaskStatus::Unknown,
                        },
                        active_form: None,
                    })
                    .collect();
                out.push(self.event(EventKind::Tasks { items }));
            }
            "available_commands_update" => {
                let list = u["availableCommands"]
                    .as_array()
                    .map(Vec::as_slice)
                    .unwrap_or_default();
                out.push(AdapterEvent::Commands(
                    list.iter()
                        .filter_map(|c| {
                            let name = c["name"].as_str()?.trim_start_matches('/');
                            Some(SlashCommand {
                                name: preview(name, 64),
                                description: Some(first_line(
                                    c["description"].as_str().unwrap_or(""),
                                ))
                                .filter(|d| !d.is_empty()),
                                argument_hint: None,
                            })
                        })
                        .collect(),
                ));
            }
            "current_mode_update" => {
                // An agent whose table names the config option that carries the mode has
                // session modes of its own (a plan mode): they are not hqc's.
                if self.agent.mode_option.is_none() {
                    if let Some(id) = u["currentModeId"].as_str() {
                        self.agent_moved(id, &mut out);
                    }
                }
            }
            "config_option_update" => {
                if let Some(o) = u["configOptions"].as_array() {
                    self.config_options = o.clone();
                    out.push(AdapterEvent::AgentOptions(agent_options(
                        &self.config_options,
                    )));
                }
                if let Some(id) =
                    mode_option_value(&self.config_options, self.agent.mode_option.as_deref())
                {
                    if self.hqc_mode(&id) != Some(self.mode) {
                        self.agent_moved(&id, &mut out);
                    }
                }
            }
            "session_info_update" => {
                if let Some(title) = u["title"].as_str() {
                    let title = first_line(title);
                    if !title.is_empty() {
                        out.push(AdapterEvent::Title(title));
                    }
                }
            }
            "usage_update" => {
                if let (Some(used), Some(size)) = (u["used"].as_u64(), u["size"].as_u64()) {
                    self.context = Some((used, size));
                }
                if u["cost"]["currency"] == "USD" {
                    self.cost = u["cost"]["amount"].as_f64();
                }
            }
            _ => {}
        }
        out
    }

    fn tool_result(
        &mut self,
        id: &str,
        error: bool,
        content: &Value,
        raw_output: Option<&Value>,
    ) -> AdapterEvent {
        let started = self.turn.as_mut().and_then(|t| t.tools.remove(id));
        let mut text = String::new();
        for c in content.as_array().map(Vec::as_slice).unwrap_or_default() {
            match c["type"].as_str() {
                Some("content") => {
                    if let Some(t) = chunk_text(&c["content"]) {
                        text.push_str(&t);
                        text.push('\n');
                    }
                }
                Some("diff") => text.push_str(&diff_text(c)),
                _ => {}
            }
        }
        if text.is_empty() {
            if let Some(v) = raw_output {
                text = raw_output_text(v);
            }
        }
        let full = (text.len() > PREVIEW_LIMIT).then(|| preview(&text, super::FULL_RESULT_LIMIT));
        let event = new_event(
            self.session_id,
            Author::Agent {
                id: self.session_id,
            },
            EventKind::ToolResult {
                call_id: id.to_string(),
                result_preview: preview(&text, PREVIEW_LIMIT),
                error,
                error_text: None,
                duration_ms: started.map(|s| s.elapsed().as_millis() as u64),
                artifact_id: None,
                artifact_ids: vec![],
            },
        );
        AdapterEvent::ToolResult {
            event,
            files: ResultFiles {
                text: full,
                images: vec![],
            },
        }
    }

    /// hqc's mode of the agent's mode or config value `id`, by the agent's table; an id the
    /// table does not name counts as Allow all (an unknown mode is taken as the highest).
    /// `None` for an agent whose table names no mode: it is assumed to run Ask, and hqc cannot
    /// read its own modes (SPEC §8.2).
    fn hqc_mode(&self, id: &str) -> Option<PermissionMode> {
        let m = &self.agent.modes;
        if m.ask.is_none() && m.auto.is_none() && m.allow_all.is_none() {
            return None;
        }
        if m.ask_also.iter().any(|a| a == id) {
            return Some(PermissionMode::Ask);
        }
        Some(
            [
                PermissionMode::AllowAll,
                PermissionMode::Auto,
                PermissionMode::Ask,
            ]
            .into_iter()
            .find(|x| m.id(*x) == Some(id))
            .unwrap_or(PermissionMode::AllowAll),
        )
    }

    /// The mode the agent says it is in (`current_mode_update`, a mode config option's value):
    /// kept and reported; one hqc did not set ends the confirmation of the last switch.
    fn agent_moved(&mut self, id: &str, out: &mut Vec<AdapterEvent>) {
        let Some(mode) = self.hqc_mode(id) else {
            return;
        };
        if self.allow_all_flag {
            return;
        }
        if mode != self.mode {
            self.confirmed = false;
        }
        self.mode = mode;
        self.unknown_mode = !self.names_mode(id);
        out.push(AdapterEvent::PermissionMode(mode));
    }

    /// The agent answered `session/prompt` number `seq` with `r`: the end of the turn when
    /// it is the turn's last prompt. An earlier one of a turn that took another since
    /// (steering) ends nothing: Antigravity CLI answers it at once and goes on with both under
    /// the new one, which also carries the answer to the first.
    fn answered(&mut self, seq: u64, r: Result<Value, RpcError>) -> Vec<AdapterEvent> {
        match self.turn.as_mut() {
            Some(t) if t.prompt == Some(seq) => self.end_turn(r),
            Some(t) => {
                if let Ok(v) = &r {
                    t.tokens = t.tokens.add(Tokens::of(v));
                }
                let stop = match &r {
                    Ok(v) => v["stopReason"].as_str().unwrap_or("-").to_string(),
                    Err(e) => e.message.clone(),
                };
                tracing::info!(session_id = %self.session_id, seq, %stop, "an earlier prompt of the turn answered: the turn goes on");
                vec![]
            }
            None => vec![],
        }
    }

    /// A turn of the agent's own is over when it is quiet: no update for
    /// [`AcpOptions::own_turn_settle`] after a `usage_update` (the end of a step of the model),
    /// else for [`AcpOptions::own_turn_quiet`], with no call of it running (a daemon command
    /// runs on) and nothing asked.
    fn quiet_end(&mut self, settle: Duration, quiet: Duration) -> Vec<AdapterEvent> {
        let Some(t) = &self.turn else {
            return vec![];
        };
        if t.prompt.is_some()
            || !self.asked.is_empty()
            || t.tools.keys().any(|k| !self.daemons.contains(k))
            || self.last_update.elapsed() < if self.settled { settle } else { quiet }
        {
            return vec![];
        }
        self.end_turn(Ok(json!({"stopReason": "end_turn"})))
    }

    /// The end of the running turn with `r`, the answer to its last `session/prompt` (a turn
    /// of the agent's own: what its end counts as).
    fn end_turn(&mut self, r: Result<Value, RpcError>) -> Vec<AdapterEvent> {
        let mut out = Vec::new();
        self.flush_thinking(&mut out);
        let Some(turn) = self.turn.take() else {
            return out;
        };
        let own = turn.prompt.is_none();
        let stop = match &r {
            Ok(v) => v["stopReason"].as_str().unwrap_or("end_turn").to_string(),
            Err(_) => "error".into(),
        };
        match &r {
            Err(e) if e.auth_required() => out.push(self.signed_out()),
            Err(e) => out.push(self.event(EventKind::AgentMessage {
                text: format!("The agent failed the turn: {}", e.message),
                r#final: true,
                in_reply_to: turn.input,
                runtime: true,
                interrupted: false,
                refusal: false,
                approval_turn: false,
            })),
            // SPEC §8.2: a cancelled turn has no final message.
            Ok(_) if stop == "cancelled" => {
                if !turn.text.trim().is_empty() {
                    out.push(self.event(EventKind::AgentMessage {
                        text: turn.text.clone(),
                        r#final: false,
                        in_reply_to: turn.input,
                        runtime: false,
                        interrupted: true,
                        refusal: false,
                        approval_turn: false,
                    }));
                }
            }
            // A turn of the agent's own that wrote nothing answers nothing.
            Ok(_) if own && turn.text.trim().is_empty() => {}
            Ok(_) => out.push(self.event(EventKind::AgentMessage {
                text: turn.text.clone(),
                r#final: true,
                in_reply_to: turn.input,
                runtime: false,
                interrupted: false,
                refusal: stop == "refusal",
                approval_turn: false,
            })),
        }
        // The turn's tokens, those of earlier prompts of it included, the context as
        // `usage_update` last told it.
        let tokens = turn
            .tokens
            .add(r.as_ref().ok().map(Tokens::of).unwrap_or_default());
        if tokens.input.is_some() || tokens.output.is_some() || self.context.is_some() {
            out.push(self.event(EventKind::Usage {
                input_tokens: tokens.input.unwrap_or(0),
                output_tokens: tokens.output.unwrap_or(0),
                cache_read: tokens.cache_read,
                cache_write: tokens.cache_write,
                cost_usd: None,
                cost_tokens: None,
                session_cost_usd: self.cost,
                session_tokens: None,
                model: None,
                context_tokens: self.context.map(|c| c.0),
                context_limit: self.context.map(|c| c.1),
                cache_ttl_s: None,
            }));
        }
        // A form outlives the agent's prompt (MiniMax Code ends one after 10 minutes with its
        // questionnaire open): it is answered `cancel`, as its card closes. A permission
        // request is left as it was.
        let (asked, cancels) = self.cancel_asked(CancelReason::Stopped);
        self.unanswered.extend(
            asked
                .into_iter()
                .filter(|a| matches!(a.kind, AskedKind::Elicitation { .. }))
                .map(|a| {
                    let answer = a.cancelled();
                    (a.rpc_id, answer)
                }),
        );
        out.extend(cancels);
        out.push(self.event(EventKind::Status {
            state: SessionState::Idle,
            detail: None,
            in_reply_to: turn.input,
        }));
        out.push(if own {
            AdapterEvent::OwnTurnEnded
        } else {
            AdapterEvent::TurnEnded {
                carried: vec![],
                dropped: vec![],
            }
        });
        out
    }

    /// The open requests, closed: the requests, to answer ([`Asked::cancelled`]), and the
    /// `approval.cancel` and `clarify.cancel` events.
    fn cancel_asked(&mut self, reason: CancelReason) -> (Vec<Asked>, Vec<AdapterEvent>) {
        let asked = std::mem::take(&mut self.asked);
        let mut closed = Vec::new();
        let mut out = Vec::new();
        for (request_id, a) in asked {
            out.push(self.event(match a.kind {
                AskedKind::Permission { .. } => EventKind::ApprovalCancel { request_id, reason },
                AskedKind::Elicitation { .. } => EventKind::ClarifyCancel { request_id, reason },
            }));
            closed.push(a);
        }
        (closed, out)
    }

    /// `elicitation/create`: the agent asks the person (MiniMax Code's questionnaire) →
    /// `clarify.request` with the agent's name as `server`, the questions of its form
    /// ([`form_fields`]) and its `message`. A form the card cannot ask (a link, a property that
    /// is an object), or one too large, is answered `cancel` with a `system
    /// elicitation_unsupported` line.
    fn elicitation(&mut self, rpc_id: Value, p: &Value) -> (Option<Value>, Vec<AdapterEvent>) {
        let agent = self.agent.name.clone();
        let form = match p["mode"].as_str() {
            Some("form") | None => form_fields(&json!({"requested_schema": p["requestedSchema"]})),
            _ => None,
        };
        let cancelled = |s: &Self, why: &str| {
            tracing::warn!(session_id = %s.session_id, %agent, "agent's question {why}; cancelled");
            (
                Some(json!({"action": "cancel"})),
                vec![s.system(
                    ELICITATION_UNSUPPORTED,
                    format!("The agent {agent} asked a question {why}; it was cancelled."),
                )],
            )
        };
        let Some((questions, fields)) = form.filter(|(q, _)| !q.is_empty()) else {
            return cancelled(self, "that hqc cannot show");
        };
        let request_id = Uuid::now_v7().to_string();
        let kind = EventKind::ClarifyRequest {
            request_id: request_id.clone(),
            questions,
            server: Some(agent.clone()),
            message: p["message"]
                .as_str()
                .filter(|m| !m.trim().is_empty())
                .map(|m| {
                    // The person answers in their own name: a cut text says it was cut.
                    let shown = preview(m, PREVIEW_LIMIT);
                    if shown.len() < hqc_proto::replace_nul(m).len() {
                        format!("{shown}…")
                    } else {
                        shown
                    }
                }),
            url: None,
            subagent: None,
        };
        if serde_json::to_vec(&kind).map_or(0, |v| v.len()) > ELICITATION_LIMIT {
            return cancelled(self, "too large for hqc to show");
        }
        tracing::info!(session_id = %self.session_id, %agent, questions = fields.len(), "agent's question");
        let ev = self.event(kind);
        self.asked.insert(
            request_id,
            Asked {
                rpc_id,
                kind: AskedKind::Elicitation { fields },
            },
        );
        (None, vec![ev])
    }

    /// The session runs Allow all: hqc asked for it and the agent is in it
    /// ([`Shared::wanted`]).
    fn allow_all(&self) -> bool {
        self.mode == PermissionMode::AllowAll
            && self.wanted == PermissionMode::AllowAll
            && !self.unknown_mode
    }

    /// Whether the agent's table names `id` for a mode.
    fn names_mode(&self, id: &str) -> bool {
        let m = &self.agent.modes;
        m.ask_also.iter().any(|a| a == id)
            || [
                PermissionMode::Ask,
                PermissionMode::Auto,
                PermissionMode::AllowAll,
            ]
            .into_iter()
            .any(|x| m.id(x) == Some(id))
    }

    /// `session/request_permission`: answered here when the worker's rules decide it (the
    /// answer), else an `approval.request` for the person (the events).
    fn permission(&mut self, rpc_id: Value, req: &Value) -> (Option<Value>, Vec<AdapterEvent>) {
        let tc = &req["toolCall"];
        let keys = |v: &Value| {
            v.as_object()
                .map(|o| o.keys().cloned().collect::<Vec<_>>().join(","))
                .unwrap_or_default()
        };
        // What the agent asks, without values: its shape for a live check (SPEC §8.2).
        tracing::info!(
            session_id = %self.session_id,
            kind = tc["kind"].as_str().unwrap_or("-"),
            title = %preview(tc["title"].as_str().unwrap_or(""), 200),
            raw_input_keys = %keys(&tc["rawInput"]),
            meta_keys = %keys(&tc["_meta"]),
            "ACP permission request"
        );
        let title = tc["title"].as_str().unwrap_or("").to_string();
        let raw = tc.get("rawInput").filter(|v| !v.is_null()).cloned();
        let kind = tc["kind"].as_str();
        // An `execute` call's command; a request that names no kind is ACP's `other`: a card.
        let execute = kind == Some("execute");
        let command = raw.as_ref().filter(|_| execute).and_then(execute_command);
        let options: Vec<Value> = req["options"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter(|o| o["optionId"].is_string())
            .collect();
        let pick = |kinds: &[&str]| {
            kinds.iter().find_map(|k| {
                options
                    .iter()
                    .find(|o| o["kind"] == *k)
                    .and_then(|o| o["optionId"].as_str().map(str::to_owned))
            })
        };
        let mut out = Vec::new();
        let reject = || match pick(&["reject_once", "reject_always"]) {
            Some(id) => json!({"outcome": {"outcome": "selected", "optionId": id}}),
            None => json!({"outcome": {"outcome": "cancelled"}}),
        };
        // The worker's `deny` (SPEC §8.2, §14): the command of an `execute` call, as a `Bash`
        // call of Claude Code is checked.
        if let Some(cmd) = &command {
            let input = json!({ "command": cmd });
            if let Some(rule) = self.policy.denied_by("Bash", &input) {
                out.push(self.system(
                    POLICY_DENIED,
                    format!("Denied by the worker's rule {rule}: {}", preview(cmd, 200)),
                ));
                return (Some(reject()), out);
            }
            // The worker's allow rules and hqc's of the folder: once, without a card. A call
            // whose command cannot be read, or whose `rawInput` says more than the command
            // (where or how it runs: `cwd`, `env`, a shell), is never allowed so.
            let plain = raw.as_ref().is_some_and(only_harmless_keys);
            let allowed = plain
                && (self.policy.allowed_by("Bash", &input).is_some()
                    || self.folder_rules.as_ref().is_some_and(|f| {
                        self.policy
                            .folder_allows(f, &self.workspace, "Bash", &input)
                            .is_some()
                    }));
            if allowed {
                if let Some(id) = pick(&["allow_once"]) {
                    return (
                        Some(json!({"outcome": {"outcome": "selected", "optionId": id}})),
                        out,
                    );
                }
            }
        }
        // A tool of one of the MCP servers the worker gave the agent, by its name as
        // `mcp__<server>__<tool>` (SPEC §8.2): hqc's own server runs without a card, since an
        // ACP agent has no classifier to give `hqc_card` and the like to (SPEC 0.333); any
        // server's tool goes through the worker's deny and allow rules and hqc's of the folder.
        // So does a tool of a server of the agent's own, by its name as the agent gives it
        // (`mcp_chrome_devtools_evaluate_script`, SPEC 0.364).
        let mcp = command
            .is_none()
            .then(|| mcp_tool(tc, &self.mcp_names))
            .flatten();
        let own_mcp = (command.is_none() && mcp.is_none())
            .then(|| own_mcp_tool(tc, &self.mcp_names))
            .flatten();
        if let Some(tool) = mcp.as_ref().map(|(_, t)| t).or(own_mcp.as_ref()) {
            let input = json!({});
            if let Some(rule) = self.policy.denied_by(tool, &input) {
                out.push(self.system(
                    POLICY_DENIED,
                    format!("Denied by the worker's rule {rule}: {tool}"),
                ));
                return (Some(reject()), out);
            }
            let allowed = mcp.as_ref().is_some_and(|(server, _)| server == HQC_SERVER)
                || self.policy.allowed_by(tool, &input).is_some()
                || self.folder_rules.as_ref().is_some_and(|f| {
                    self.policy
                        .folder_allows(f, &self.workspace, tool, &input)
                        .is_some()
                });
            if allowed {
                if let Some(id) = pick(&["allow_once"]) {
                    return (
                        Some(json!({"outcome": {"outcome": "selected", "optionId": id}})),
                        out,
                    );
                }
            }
        }
        // Allow all (SPEC 0.364): the worker answers, past the deny rules above, whatever the
        // agent asks: an agent may ask in Allow all all the same (Antigravity's browser
        // subagent asks for every step). Not an `execute` call whose command cannot be read:
        // no deny rule could be checked on it. Only `allow_once`: an "always" of the agent's
        // would outlive a switch down.
        if self.allow_all() && !(execute && command.is_none() && mcp.is_none()) {
            if let Some(id) = pick(&["allow_once"]) {
                tracing::info!(session_id = %self.session_id, option = %id, "ACP permission request allowed: Allow all");
                return (
                    Some(json!({"outcome": {"outcome": "selected", "optionId": id}})),
                    out,
                );
            }
        }
        let request_id = Uuid::now_v7().to_string();
        let card_options = options
            .iter()
            .map(|o| ApprovalOption {
                id: o["optionId"].as_str().unwrap_or("").to_string(),
                label: o["name"].as_str().unwrap_or("").to_string(),
                // For the card's look only: agents disagree on what "always" keeps, so hqc
                // writes no rule from it.
                canonical: match o["kind"].as_str() {
                    Some("allow_once") => ApprovalCanonical::Once,
                    Some("allow_always") => ApprovalCanonical::Session,
                    Some("reject_once") => ApprovalCanonical::Deny,
                    Some("reject_always") => ApprovalCanonical::DenyAlways,
                    _ => ApprovalCanonical::Unknown,
                },
                grant: None,
            })
            .collect();
        let (tool, args) = match mcp {
            Some((server, tool)) => {
                let a = mcp_args(&server, &tool, raw.as_ref().unwrap_or(&Value::Null));
                let args = super::claude_code::engine::args_preview(&tool, &a);
                (tool, args)
            }
            None => (
                own_mcp.unwrap_or_else(|| tool_name(&title, kind)),
                execute_preview(kind, raw.as_ref())
                    .unwrap_or_else(|| args_preview(&title, raw.as_ref())),
            ),
        };
        out.push(self.event(EventKind::ApprovalRequest {
            request_id: request_id.clone(),
            tool,
            description: if title.is_empty() {
                "The agent asks to run a tool".into()
            } else {
                preview(&title, PREVIEW_LIMIT)
            },
            args_preview: Some(args),
            options: card_options,
            expires_at: None,
            policy_hint: None,
            rule_suggestions: None,
            secret: None,
            reason: None,
            display_name: None,
            human_only: false,
            subagent: None,
            approver_mode: false,
            ask_rule: false,
            safety_check: false,
            approver: None,
            handover: None,
        }));
        self.asked.insert(
            request_id,
            Asked {
                rpc_id,
                kind: AskedKind::Permission { options },
            },
        );
        (None, out)
    }
}

/// hqc's own MCP server: its tools run without a card (SPEC §8.2).
const HQC_SERVER: &str = "hqc";

/// The names of `mcpServers` entries.
fn mcp_server_names(servers: &[Value]) -> Vec<String> {
    servers
        .iter()
        .filter_map(|s| s["name"].as_str().map(str::to_owned))
        .collect()
}

/// The MCP tool a `tool_call` or a permission request's `toolCall` names, of one of `servers`,
/// as `(server, "mcp__<server>__<tool>")` (security review of 0.289). Only a call of kind
/// `other` or none is one: an `execute`, `fetch`, `read`, `search`, `edit`, `delete` or `move`
/// call carries commands, queries and paths the model wrote. The name is taken from a precise
/// place only: the whole title, or a title of a verb and the name (`Run mcp_hqc_hqc_read`), or
/// `_meta.toolName` / `_meta.tool_name`; each read as `mcp__<server>__<tool>` or
/// `mcp_<server>_<tool>`. When the request mentions more than one such name anywhere (the
/// title, `_meta`, `rawInput`), or a name reads as a tool of more than one server
/// ([`mcp_name`]), it is none: a card.
///
/// Antigravity 1.5.30 names the tool in `rawInput` instead, of any kind (`execute` too):
/// `{"ServerName": "hqc", "ToolName": "hqc_attach", "Arguments": {..}}` with the title
/// `MCP Tool hqc_attach` (SPEC §8.2). Such a call is one when the server is one of `servers`
/// exactly, the tool's name is plain, and the title, when there is one, ends in that name (or
/// in its `mcp__<server>__<tool>` / `mcp_<server>_<tool>` form) after words only; the same
/// one-tool check over the whole request applies.
fn mcp_tool(tc: &Value, servers: &[String]) -> Option<(String, String)> {
    let title = tc["title"].as_str().unwrap_or("").trim();
    let words: Vec<&str> = title.split_whitespace().collect();
    let meta = &tc["_meta"];
    let found = match rawinput_mcp(&tc["rawInput"]) {
        Some((server, name)) => {
            let server = servers.iter().find(|s| s.as_str() == server)?;
            if !plain_tool_name(name) {
                return None;
            }
            let found = (server.clone(), format!("mcp__{server}__{name}"));
            let agrees = |w: &str| w == name || mcp_name(w, servers).is_some_and(|f| f == found);
            let title_ok = match words.split_last() {
                None => true,
                Some((last, verbs)) => {
                    agrees(last)
                        && verbs
                            .iter()
                            .all(|v| v.chars().all(|c| c.is_ascii_alphabetic()))
                }
            };
            let meta_ok = ["toolName", "tool_name"]
                .iter()
                .all(|k| meta[*k].as_str().is_none_or(|n| agrees(n.trim())));
            (title_ok && meta_ok).then_some(found)?
        }
        None => {
            if !matches!(tc["kind"].as_str(), None | Some("other")) {
                return None;
            }
            let from_title = match words.as_slice() {
                [name] => mcp_name(name, servers),
                [verb, name] if verb.chars().all(|c| c.is_ascii_alphabetic()) => {
                    mcp_name(name, servers)
                }
                _ => None,
            };
            let from_meta = ["toolName", "tool_name"]
                .iter()
                .find_map(|k| meta[*k].as_str().and_then(|n| mcp_name(n.trim(), servers)));
            from_title.or(from_meta)?
        }
    };
    // Every name of a known server the request mentions anywhere: one tool, or a card.
    let distinct = request_words(tc)
        .into_iter()
        .flat_map(|w| mcp_names(w, servers))
        .all(|(_, n)| n == found.1);
    distinct.then_some(found)
}

/// The words of a request's title, `_meta` and `rawInput`: runs of ASCII letters, digits, `_`
/// and `-`.
fn request_words(tc: &Value) -> Vec<&str> {
    fn strings<'a>(v: &'a Value, depth: u8, out: &mut Vec<&'a str>) {
        match v {
            Value::String(s) => out.push(s),
            Value::Object(o) if depth > 0 => o.values().for_each(|v| strings(v, depth - 1, out)),
            Value::Array(a) if depth > 0 => a.iter().for_each(|v| strings(v, depth - 1, out)),
            _ => {}
        }
    }
    let mut texts = vec![tc["title"].as_str().unwrap_or("")];
    strings(&tc["_meta"], 8, &mut texts);
    strings(&tc["rawInput"], 8, &mut texts);
    texts
        .into_iter()
        .flat_map(|t| t.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-')))
        .filter(|w| !w.is_empty())
        .collect()
}

/// A tool of an MCP server of the agent's own, none of `servers` (Antigravity 1.5.30's
/// built-in browser: kind `other`, title `Run mcp_chrome_devtools_evaluate_script`), by its
/// name as the agent gives it, `mcp_<server>_<tool>` (SPEC §8.2, 0.364). Where the server's
/// name ends is not told; the worker's rules read it as `mcp__<server>` rules say
/// (`permissions::tool_matches`). Only a call of kind `other` or none whose title is the name,
/// or a verb and the name, without `rawInput.ServerName`; the name has no `__`, reads as no
/// tool of `servers`, and is the only `mcp_` word of the request; a `_meta` tool name, when
/// there is one, is the same.
fn own_mcp_tool(tc: &Value, servers: &[String]) -> Option<String> {
    if !matches!(tc["kind"].as_str(), None | Some("other"))
        || rawinput_mcp(&tc["rawInput"]).is_some()
    {
        return None;
    }
    let words: Vec<&str> = tc["title"]
        .as_str()
        .unwrap_or("")
        .split_whitespace()
        .collect();
    let name = match words.as_slice() {
        [name] => *name,
        [verb, name] if verb.chars().all(|c| c.is_ascii_alphabetic()) => *name,
        _ => return None,
    };
    let rest = name.strip_prefix("mcp_")?;
    if rest.starts_with('_')
        || rest.ends_with('_')
        || rest.contains("__")
        || !rest.contains('_')
        || !plain_tool_name(rest)
        || !mcp_names(name, servers).is_empty()
    {
        return None;
    }
    let meta_ok = ["toolName", "tool_name"]
        .iter()
        .all(|k| tc["_meta"][*k].as_str().is_none_or(|n| n.trim() == name));
    let one = request_words(tc)
        .into_iter()
        .filter(|w| w.starts_with("mcp_"))
        .all(|w| w == name);
    (meta_ok && one).then(|| name.to_string())
}

/// The arguments of a call of MCP tool `tool` (`mcp__<server>__<tool>`) from the agent's
/// `rawInput`. For a tool of hqc's own server, whose input schema the worker knows, only the
/// keys of that schema: an agent adds bookkeeping of its own (a `toolSummary`) that is not the
/// tool's argument. Any other tool's `rawInput` as it is; none: `{}`.
fn mcp_args(server: &str, tool: &str, raw: &Value) -> Value {
    // Antigravity 1.5.30's shape: the arguments under `Arguments` ([`mcp_tool`]).
    let raw = match rawinput_mcp(raw) {
        Some(_) => raw.get("Arguments").unwrap_or(&Value::Null),
        None => raw,
    };
    let known = (server == HQC_SERVER)
        .then(|| tool.strip_prefix(&format!("mcp__{server}__")))
        .flatten()
        .and_then(hqc_proto::mcp::tool)
        .map(|t| (t.input_schema)());
    match (raw, known) {
        (Value::Object(o), Some(schema)) => {
            let props = &schema["properties"];
            Value::Object(
                o.iter()
                    .filter(|(k, _)| props.get(k.as_str()).is_some())
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect(),
            )
        }
        (Value::Null, _) => json!({}),
        (v, _) => v.clone(),
    }
}

/// The server and the tool a `rawInput` of Antigravity 1.5.30 names: `ServerName` and
/// `ToolName`, both strings ([`mcp_tool`]).
fn rawinput_mcp(raw: &Value) -> Option<(&str, &str)> {
    Some((raw["ServerName"].as_str()?, raw["ToolName"].as_str()?))
}

/// A tool's name as [`mcp_names`] reads one: not empty, ASCII letters, digits, `_` and `-`.
fn plain_tool_name(tool: &str) -> bool {
    !tool.is_empty()
        && tool
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// `word` as `(server, "mcp__<server>__<tool>")` when it is `mcp__<server>__<tool>` or
/// `mcp_<server>_<tool>` of exactly one of `servers`. A name that reads as a tool of two servers
/// (`mcp_gh_admin_list` with `gh` and `gh_admin`, `mcp_hqc_x_list` with `hqc` and `hqc_x`) is
/// none: the agent's naming cannot tell which one it calls (SPEC §8.2).
fn mcp_name(word: &str, servers: &[String]) -> Option<(String, String)> {
    match <[_; 1]>::try_from(mcp_names(word, servers)) {
        Ok([one]) => Some(one),
        Err(_) => None,
    }
}

/// Every reading of `word` as `(server, "mcp__<server>__<tool>")` of one of `servers`.
fn mcp_names(word: &str, servers: &[String]) -> Vec<(String, String)> {
    let (rest, sep) = match word.strip_prefix("mcp__") {
        Some(r) => (r, "__"),
        None => match word.strip_prefix("mcp_") {
            Some(r) => (r, "_"),
            None => return vec![],
        },
    };
    servers
        .iter()
        .filter_map(|s| {
            let tool = rest.strip_prefix(s.as_str())?.strip_prefix(sep)?;
            plain_tool_name(tool).then(|| (s.clone(), format!("mcp__{s}__{tool}")))
        })
        .collect()
}

/// The text of a tool result an agent reports in `rawOutput` alone, with no `content` (MiniMax
/// Code): its `content` blocks as a tool call's are, else the whole value as JSON.
fn raw_output_text(v: &Value) -> String {
    let mut text = String::new();
    if let Some(items) = v.get("content").and_then(Value::as_array) {
        for c in items {
            match c["type"].as_str() {
                Some("content") => {
                    if let Some(t) = chunk_text(&c["content"]) {
                        text.push_str(&t);
                        text.push('\n');
                    }
                }
                Some("diff") => text.push_str(&diff_text(c)),
                Some("text") => {
                    if let Some(t) = c["text"].as_str() {
                        text.push_str(t);
                        text.push('\n');
                    }
                }
                _ => {}
            }
        }
    }
    if text.trim().is_empty() {
        text = match v {
            Value::String(s) => s.clone(),
            v => v.to_string(),
        };
    }
    text
}

/// The text of a content block; other blocks are not shown.
fn chunk_text(c: &Value) -> Option<String> {
    match c["type"].as_str()? {
        "text" => c["text"].as_str().map(str::to_owned),
        "resource_link" => Some(format!(
            "[{}]({})",
            c["name"].as_str().unwrap_or(""),
            c["uri"].as_str().unwrap_or("")
        )),
        _ => None,
    }
}

fn first_line(s: &str) -> String {
    preview(s.lines().next().unwrap_or("").trim(), 200)
}

/// The tool's name in the feed: the agent's title, else its kind.
fn tool_name(title: &str, kind: Option<&str>) -> String {
    let t = first_line(title);
    if !t.is_empty() {
        return t;
    }
    first_line(kind.unwrap_or("tool"))
}

fn args_preview(title: &str, raw: Option<&Value>) -> String {
    match raw {
        Some(v) if !v.is_null() => preview(&v.to_string(), PREVIEW_LIMIT),
        _ => preview(title, PREVIEW_LIMIT),
    }
}

/// An `execute` call's command alone, when its `rawInput` says nothing more that matters
/// ([`only_harmless_keys`]); otherwise the whole `rawInput` is shown (SPEC §8.2).
fn execute_preview(kind: Option<&str>, raw: Option<&Value>) -> Option<String> {
    let raw = raw.filter(|_| kind == Some("execute"))?;
    if !only_harmless_keys(raw) {
        return None;
    }
    execute_command(raw).map(|c| preview(&c, PREVIEW_LIMIT))
}

/// The command of an `execute` call from the common keys of its `rawInput`: `command` or
/// `cmd`, a string or an array of words, or `CommandLine`, a string (Antigravity's
/// `run_command`) (SPEC §8.2). `None`: none found, or keys that name different commands, and
/// the worker's `deny` cannot apply: a card.
pub fn execute_command(raw: &Value) -> Option<String> {
    let mut found: Option<String> = None;
    for k in ["command", "cmd", "CommandLine"] {
        let cmd = match &raw[k] {
            Value::String(s) if !s.trim().is_empty() => s.clone(),
            Value::Array(a) if !a.is_empty() && k != "CommandLine" => {
                let words: Vec<&str> = a.iter().map(Value::as_str).collect::<Option<_>>()?;
                shell_join(&words)
            }
            Value::Null => continue,
            _ => return None,
        };
        if found.as_ref().is_some_and(|f| *f != cmd) {
            return None;
        }
        found = Some(cmd);
    }
    found
}

/// `rawInput` holds nothing but the command and keys that do not change where or how it
/// runs: only such a call may be allowed by a rule without a card. Antigravity's bookkeeping
/// (`toolSummary`, how long it waits before it reports the command running in the background)
/// is such; `IsDaemon: true` is not, a detached process outlives the call.
fn only_harmless_keys(raw: &Value) -> bool {
    raw.as_object().is_some_and(|o| {
        o.iter().all(|(k, v)| match k.as_str() {
            "command"
            | "cmd"
            | "CommandLine"
            | "description"
            | "toolSummary"
            | "timeout"
            | "timeout_ms"
            | "timeoutMs"
            | "WaitMsBeforeAsync"
            | "NotificationTimeoutSeconds" => true,
            "IsDaemon" => *v == Value::Bool(false),
            _ => false,
        })
    })
}

/// Words joined as a shell reads them back: a word with anything but plain characters quoted.
fn shell_join(words: &[&str]) -> String {
    words
        .iter()
        .map(|w| {
            if !w.is_empty()
                && w.chars()
                    .all(|c| c.is_ascii_alphanumeric() || "-_./=:@%+,".contains(c))
            {
                w.to_string()
            } else {
                format!("'{}'", w.replace('\'', r"'\''"))
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// A `diff` content of a tool call (`path`, `oldText`, `newText`) as a unified-looking text.
fn diff_text(d: &Value) -> String {
    let path = d["path"].as_str().unwrap_or("");
    let mut s = format!("--- {path}\n+++ {path}\n");
    for l in d["oldText"].as_str().unwrap_or("").lines() {
        s.push('-');
        s.push_str(l);
        s.push('\n');
    }
    for l in d["newText"].as_str().unwrap_or("").lines() {
        s.push('+');
        s.push_str(l);
        s.push('\n');
    }
    s
}

/// hqc's MCP servers (`hqc`, the hub's relays, the environment's local servers) as ACP
/// `mcpServers` entries: the same launchers the Claude Code adapter gives the CLI.
fn mcp_servers(mcp: Option<&McpLaunch>, spec: &StartSpec) -> Vec<Value> {
    let Some(mcp) = mcp else {
        return vec![];
    };
    let local: Vec<String> = spec
        .local_mcp
        .as_ref()
        .map(|l| l.names())
        .unwrap_or_default();
    let config: Value = serde_json::from_str(&mcp.config(
        &spec.session_token,
        crate::mcp::Offer {
            agent_api: spec.agent_api,
            ..crate::mcp::Offer::default()
        },
        &spec.mcp_servers,
        &local,
    ))
    .unwrap_or_default();
    let Some(servers) = config["mcpServers"].as_object() else {
        return vec![];
    };
    servers
        .iter()
        .map(|(name, s)| {
            let env: Vec<Value> = s["env"]
                .as_object()
                .map(|e| {
                    e.iter()
                        .map(|(k, v)| json!({"name": k, "value": v}))
                        .collect()
                })
                .unwrap_or_default();
            json!({
                "name": name,
                "command": s["command"],
                "args": s["args"],
                "env": env,
            })
        })
        .collect()
}

/// The handler of a session's agent.
struct SessionHandler {
    shared: Arc<Mutex<Shared>>,
}

impl SessionHandler {
    async fn send(&self, events: Vec<AdapterEvent>) {
        let sink = self.shared.lock().unwrap().events.clone();
        for e in events {
            let _ = sink.send(e).await;
        }
    }
}

#[async_trait]
impl Handler for SessionHandler {
    async fn request(&self, rpc: &Arc<Rpc>, id: Value, method: &str, params: Value) {
        let (answer, events) = match method {
            "session/request_permission" => {
                self.shared.lock().unwrap().permission(id.clone(), &params)
            }
            "elicitation/create" => self.shared.lock().unwrap().elicitation(id.clone(), &params),
            _ => {
                // No `fs`, no `terminal` were offered.
                rpc.respond_error(id, METHOD_NOT_FOUND, "not supported by this client")
                    .await;
                return;
            }
        };
        self.send(events).await;
        if let Some(a) = answer {
            rpc.respond(id, a).await;
        }
    }

    async fn notification(&self, method: &str, params: Value) {
        if method != "session/update" {
            return;
        }
        let events = self.shared.lock().unwrap().update(&params["update"]);
        self.send(events).await;
    }

    async fn response(&self, rpc: &Arc<Rpc>, v: &Value) {
        let seq = v["id"]
            .as_u64()
            .and_then(|id| self.shared.lock().unwrap().prompt_ids.remove(&id));
        if let Some(seq) = seq {
            let (events, unanswered) = {
                let mut s = self.shared.lock().unwrap();
                let events = s.answered(seq, answer_of(v));
                (events, std::mem::take(&mut s.unanswered))
            };
            for (id, answer) in unanswered {
                rpc.respond(id, answer).await;
            }
            self.send(events).await;
        }
        rpc.resolve(v);
    }
}

/// A running agent process.
struct Run {
    rpc: Arc<Rpc>,
    shared: Arc<Mutex<Shared>>,
    pid: Option<u32>,
    signal: Arc<SignalFn>,
    killing: Arc<AtomicBool>,
    exited: Arc<tokio::sync::Notify>,
    gone: Arc<AtomicBool>,
    /// The process's own ssh-agent; it stops with the process.
    _ssh_agent: Option<crate::ssh::SshAgent>,
    reader: tokio::task::JoinHandle<()>,
    /// Ends a turn of the agent's own once it is quiet ([`Shared::quiet_end`]).
    watcher: tokio::task::JoinHandle<()>,
    session_caps: Caps,
}

impl Run {
    /// Sends `session/prompt` number `seq` with `text`; its answer goes to the turn
    /// ([`Shared::answered`]). A connection that ended is [`AgentGone`]: the process, if it
    /// still runs, is ended, so that its `Exited` comes and the supervisor starts it again.
    async fn prompt(
        &self,
        session: String,
        seq: u64,
        text: &str,
        kill_grace: Duration,
        events: EventSink,
    ) -> anyhow::Result<()> {
        let role = self.shared.lock().unwrap().role.clone();
        let text = match &role {
            Some((role, _)) => with_role(role, text),
            None => text.to_string(),
        };
        let sent = self
            .rpc
            .send_noting(
                "session/prompt",
                json!({
                    "sessionId": session,
                    "prompt": [{"type": "text", "text": text}],
                }),
                |id| {
                    self.shared.lock().unwrap().prompt_ids.insert(id, seq);
                },
            )
            .await;
        if sent.is_err() {
            self.shared
                .lock()
                .unwrap()
                .prompt_ids
                .retain(|_, s| *s != seq);
        }
        match sent {
            Ok(rx) => {
                if let Some((_, id)) = role {
                    self.shared.lock().unwrap().role = None;
                    let _ = events.send(AdapterEvent::RuntimeSessionId(id)).await;
                }
                self.on_closed(seq, rx, events);
                Ok(())
            }
            Err(e) if e == RpcError::closed() => {
                if !self.gone.load(Ordering::SeqCst) {
                    let (signal, gone) = (self.signal.clone(), self.gone.clone());
                    let _ = signal(Sig::Terminate);
                    tokio::spawn(async move {
                        tokio::time::sleep(kill_grace).await;
                        if !gone.load(Ordering::SeqCst) {
                            let _ = signal(Sig::Kill);
                        }
                    });
                }
                Err(AgentGone(format!("session/prompt: {e}")).into())
            }
            Err(e) => bail!("session/prompt: {e}"),
        }
    }

    /// The connection ended before prompt `seq` was answered (an answer that came is handled
    /// by [`SessionHandler::response`]).
    fn on_closed(
        &self,
        seq: u64,
        rx: tokio::sync::oneshot::Receiver<Result<Value, RpcError>>,
        events: EventSink,
    ) {
        let (shared, gone) = (self.shared.clone(), self.gone.clone());
        tokio::spawn(async move {
            let r = rx.await.unwrap_or_else(|_| Err(RpcError::closed()));
            if r.as_ref().err() != Some(&RpcError::closed()) {
                return;
            }
            // A process that died ends the turn through `Exited`.
            if gone.load(Ordering::SeqCst) {
                let mut s = shared.lock().unwrap();
                if s.turn.as_ref().is_some_and(|t| t.prompt == Some(seq)) {
                    s.turn = None;
                }
                return;
            }
            let out = shared.lock().unwrap().answered(seq, r);
            for e in out {
                let _ = events.send(e).await;
            }
        });
    }
}

pub struct AcpAdapter {
    session_id: Uuid,
    opts: Arc<AcpOptions>,
    spawner: Arc<dyn Spawner>,
    events: EventSink,
    run: Option<Run>,
    /// Told the agent's process as soon as it runs ([`Adapter::on_spawn`]).
    on_spawn: Option<SpawnHook>,
}

impl AcpAdapter {
    async fn launch(&mut self, spec: &StartSpec) -> anyhow::Result<()> {
        // A process that exited by itself leaves nothing to reuse: its connection and its
        // session handle are dropped, and a new process continues the session (SPEC §8.2).
        if self
            .run
            .as_ref()
            .is_some_and(|r| r.gone.load(Ordering::SeqCst))
        {
            self.kill().await?;
        }
        if self.run.is_some() {
            return Ok(());
        }
        let agent = spec
            .acp_agent
            .clone()
            .context("a session of runtime acp without its agent")?;
        spec.recheck_workdir()?;
        let mode = agent.mode_for(spec.permission_mode);
        let key_files = self.opts.ssh.files(&spec.environment.ssh_keys);
        let ssh_agent = if key_files.is_empty() {
            None
        } else {
            Some(
                self.opts
                    .ssh
                    .start_agent(&key_files)
                    .await
                    .context("the session's ssh keys")?,
            )
        };
        let mut args = agent.args.clone();
        if mode == PermissionMode::AllowAll {
            args.extend(agent.allow_all_args.iter().cloned());
        }
        let mut env = spec.environment.process_env();
        for (k, v) in agent.env.iter() {
            env.retain(|(x, _)| x != k);
            env.push((k.into(), v.into()));
        }
        if let Some(a) = &ssh_agent {
            env.push((
                crate::ssh::SSH_AUTH_SOCK.into(),
                a.socket().display().to_string(),
            ));
        }
        let cmd = CommandSpec {
            program: agent.command.clone(),
            args,
            cwd: spec.workdir.clone(),
            env,
        };
        let spawned = self
            .spawner
            .spawn(&cmd)
            .with_context(|| format!("spawning {}", cmd.program.display()))?;
        // The agent may start its MCP servers in `session/load` and wait for them (agy preloads
        // them, with a deadline): the daemon must know the process before the setup ends.
        if let (Some(hook), Some(pid)) = (&self.on_spawn, spawned.pid) {
            hook(pid);
        }
        tracing::info!(session_id = %self.session_id, agent = %agent.name, cwd = %spec.workdir.display(), environment = %spec.environment.name, ?mode, "ACP agent started");
        let rpc = Rpc::new(spawned.stdin, true);
        let shared = Arc::new(Mutex::new(Shared {
            session_id: self.session_id,
            agent: agent.clone(),
            events: self.events.clone(),
            policy: Policy::new(&spec.environment.permissions),
            folder_rules: spec.folder_rules.clone(),
            workspace: spec.workspace.clone(),
            mcp_names: mcp_server_names(&mcp_servers(self.opts.mcp.as_ref(), spec)),
            acp_session: None,
            replaying: false,
            turn: None,
            asked: BTreeMap::new(),
            unanswered: Vec::new(),
            mode_ids: vec![],
            config_options: vec![],
            mode: PermissionMode::Ask,
            wanted: mode,
            unknown_mode: false,
            allow_all_flag: mode == PermissionMode::AllowAll && !agent.allow_all_args.is_empty(),
            confirmed: false,
            context: None,
            cost: None,
            prompt_seq: 0,
            prompt_ids: HashMap::new(),
            daemons: BTreeSet::new(),
            last_update: Instant::now(),
            settled: false,
            role: None,
        }));
        let reader = tokio::spawn(read_loop(
            spawned.stdout,
            rpc.clone(),
            Arc::new(SessionHandler {
                shared: shared.clone(),
            }),
        ));
        if let Some(stderr) = spawned.stderr {
            let sid = self.session_id;
            tokio::spawn(async move {
                let mut lines = BufReader::new(stderr).lines();
                while let Ok(Some(l)) = lines.next_line().await {
                    tracing::debug!(session_id = %sid, "agent stderr: {}", preview(&l, 500));
                }
            });
        }
        let signal: Arc<SignalFn> = Arc::new(spawned.signal);
        let killing = Arc::new(AtomicBool::new(false));
        let exited = Arc::new(tokio::sync::Notify::new());
        let gone = Arc::new(AtomicBool::new(false));
        {
            let (events, killing, exited, gone, rpc, shared) = (
                self.events.clone(),
                killing.clone(),
                exited.clone(),
                gone.clone(),
                rpc.clone(),
                shared.clone(),
            );
            let exit = spawned.exit;
            tokio::spawn(async move {
                let st = exit.await;
                gone.store(true, Ordering::SeqCst);
                rpc.close();
                // Requests the person still sees are gone with the process.
                let cancels = shared.lock().unwrap().cancel_asked(CancelReason::Stopped).1;
                for e in cancels {
                    let _ = events.send(e).await;
                }
                if !killing.load(Ordering::SeqCst) {
                    let error = match st {
                        Ok(s) if s.success() => None,
                        Ok(s) => Some(s.to_string()),
                        Err(e) => Some(e.to_string()),
                    };
                    let _ = events.send(AdapterEvent::Exited { error }).await;
                }
                exited.notify_waiters();
            });
        }
        let watcher = {
            let (shared, events, gone) = (shared.clone(), self.events.clone(), gone.clone());
            let (settle, quiet) = (self.opts.own_turn_settle, self.opts.own_turn_quiet);
            let tick = (settle / 4).clamp(Duration::from_millis(10), Duration::from_millis(500));
            tokio::spawn(async move {
                while !gone.load(Ordering::SeqCst) {
                    tokio::time::sleep(tick).await;
                    let out = shared.lock().unwrap().quiet_end(settle, quiet);
                    for e in out {
                        let _ = events.send(e).await;
                    }
                }
            })
        };
        let run = Run {
            rpc: rpc.clone(),
            shared: shared.clone(),
            pid: spawned.pid,
            signal: signal.clone(),
            killing,
            exited,
            gone,
            _ssh_agent: ssh_agent,
            reader,
            watcher,
            session_caps: Caps::default(),
        };
        self.run = Some(run);
        match tokio::time::timeout(self.opts.setup_timeout, self.setup(spec, &agent, mode)).await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(e)) => {
                let _ = self.kill().await;
                Err(e)
            }
            Err(_) => {
                let _ = self.kill().await;
                bail!(
                    "the agent {} did not set the session up in {} s",
                    agent.name,
                    self.opts.setup_timeout.as_secs()
                )
            }
        }
    }

    /// `initialize`, the session, its mode and model.
    async fn setup(
        &mut self,
        spec: &StartSpec,
        agent: &AcpAgent,
        mode: PermissionMode,
    ) -> anyhow::Result<()> {
        let run = self.run.as_mut().expect("launched");
        let rpc = run.rpc.clone();
        let shared = run.shared.clone();
        let init = rpc
            .request("initialize", initialize_params())
            .await
            .map_err(|e| anyhow::anyhow!("initialize: {e}"))?;
        let caps = Caps::of(&init);
        run.session_caps.close = caps.close;
        let cwd = spec.workdir.display().to_string();
        let servers = mcp_servers(self.opts.mcp.as_ref(), spec);
        let signed_out = |e: &RpcError| e.auth_required();
        let mut continued = None;
        if let Some(id) = &spec.runtime_session_id {
            let params = json!({"sessionId": id, "cwd": cwd, "mcpServers": servers});
            let r = if caps.resume {
                Some(rpc.request("session/resume", params).await)
            } else if caps.load_session {
                shared.lock().unwrap().replaying = true;
                let r = rpc.request("session/load", params).await;
                shared.lock().unwrap().replaying = false;
                Some(r)
            } else {
                None
            };
            match r {
                Some(Ok(v)) => continued = Some((id.clone(), v)),
                Some(Err(e)) if signed_out(&e) => {
                    self.signed_out_event().await;
                    bail!("the agent {} is not signed in on this machine", agent.name);
                }
                Some(Err(e)) => {
                    tracing::warn!(session_id = %self.session_id, "the agent could not continue session {id}: {e}");
                }
                None => {}
            }
            if continued.is_none() {
                let text = format!(
                    "The agent {} could not continue the earlier conversation: it starts a new one",
                    agent.name
                );
                let ev = shared.lock().unwrap().system(CONVERSATION_LOST, text);
                let _ = self.events.send(ev).await;
            }
        }
        let (session, v) = match continued {
            Some(c) => c,
            None => {
                let v = match rpc
                    .request("session/new", json!({"cwd": cwd, "mcpServers": servers}))
                    .await
                {
                    Ok(v) => v,
                    Err(e) if signed_out(&e) => {
                        self.signed_out_event().await;
                        bail!("the agent {} is not signed in on this machine", agent.name);
                    }
                    Err(e) => bail!("session/new: {e}"),
                };
                let id = v["sessionId"]
                    .as_str()
                    .context("session/new answered without sessionId")?
                    .to_string();
                match spec
                    .system_prompt
                    .as_deref()
                    .filter(|p| !p.trim().is_empty())
                {
                    Some(role) => {
                        shared.lock().unwrap().role = Some((role.to_string(), id.clone()))
                    }
                    None => {
                        let _ = self
                            .events
                            .send(AdapterEvent::RuntimeSessionId(id.clone()))
                            .await;
                    }
                }
                (id, v)
            }
        };
        {
            let mut s = shared.lock().unwrap();
            s.acp_session = Some(session.clone());
            s.mode_ids = v["modes"]["availableModes"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|m| m["id"].as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default();
            s.config_options = v["configOptions"].as_array().cloned().unwrap_or_default();
            // The mode the agent is in now (a resumed session may restore its own), until hqc
            // sets one below.
            let current = match agent.mode_option.as_deref() {
                // The table names the option that carries the mode: the session's own mode
                // (a plan mode) is not hqc's.
                Some(o) => mode_option_value(&s.config_options, Some(o)),
                None => v["modes"]["currentModeId"]
                    .as_str()
                    .map(str::to_owned)
                    .or_else(|| mode_option_value(&s.config_options, None)),
            };
            if let Some(id) = current {
                if let Some(m) = s.hqc_mode(&id) {
                    s.mode = m;
                    s.unknown_mode = !s.names_mode(&id);
                }
            }
            s.confirmed = false;
        }
        self.start_mode(mode).await?;
        if let Some(m) = &spec.model {
            if let Err(e) = self.apply_option("model", m).await {
                tracing::warn!(session_id = %self.session_id, model = %m, "model not set: {e:#}");
            }
        }
        for (category, value) in &spec.agent_config {
            if let Err(e) = self.apply_option(category, value).await {
                tracing::warn!(session_id = %self.session_id, %category, %value, "agent setting not set: {e:#}");
            }
        }
        // What the agent offers for its model and thinking level, as set now (SPEC §8.2).
        let options = agent_options(&shared.lock().unwrap().config_options);
        let _ = self.events.send(AdapterEvent::AgentOptions(options)).await;
        Ok(())
    }

    async fn signed_out_event(&self) {
        if let Some(run) = &self.run {
            let ev = run.shared.lock().unwrap().signed_out();
            let _ = self.events.send(ev).await;
        }
    }

    /// Sets the agent's own id of `mode`: in the config option the table names (`mode_option`),
    /// else in its mode, else in a config option of category `mode` offering that value.
    /// `Ok(true)`: the agent took it; `Ok(false)`: the table names no id for `mode`, nothing was
    /// sent; `Err`: the agent refused it or offers no such mode.
    async fn send_mode(&self, mode: PermissionMode) -> Result<bool, RpcError> {
        let Some(run) = &self.run else {
            return Ok(false);
        };
        let (agent, session, mode_ids, options) = {
            let s = run.shared.lock().unwrap();
            (
                s.agent.clone(),
                s.acp_session.clone().unwrap_or_default(),
                s.mode_ids.clone(),
                s.config_options.clone(),
            )
        };
        let Some(id) = agent.modes.id(mode) else {
            return Ok(false);
        };
        if let Some(option) = agent.mode_option.as_deref() {
            // The table names the config option that carries the mode: the agent's own
            // session modes are then not hqc's, whatever they are called, and are left alone.
            if !options
                .iter()
                .any(|o| o["id"].as_str() == Some(option) && option_offers(o, id))
            {
                return Err(RpcError {
                    code: 0,
                    message: format!("the agent offers no {id} in its config option {option}"),
                });
            }
            run.rpc
                .request(
                    "session/set_config_option",
                    json!({"sessionId": session, "configId": option, "value": id}),
                )
                .await?;
            return Ok(true);
        }
        if mode_ids.iter().any(|m| m == id) {
            run.rpc
                .request(
                    "session/set_mode",
                    json!({"sessionId": session, "modeId": id}),
                )
                .await?;
        } else if let Some(opt) = config_option_with(&options, "mode", id) {
            run.rpc
                .request(
                    "session/set_config_option",
                    json!({"sessionId": session, "configId": opt, "value": id}),
                )
                .await?;
        } else {
            return Err(RpcError {
                code: 0,
                message: format!("the agent offers no mode {id}"),
            });
        }
        Ok(true)
    }

    /// [`Adapter::set_permission_mode`] of `target`, the agent being in `now`.
    async fn switch_mode(
        &self,
        agent: &AcpAgent,
        now: PermissionMode,
        confirmed: bool,
        flagged: bool,
        target: PermissionMode,
    ) -> anyhow::Result<()> {
        // A process started with `allow_all_args` leaves Allow all only by a restart: no mode
        // set later is known to undo the flag.
        if flagged && target != PermissionMode::AllowAll {
            bail!(
                "the agent {} leaves Allow all only by a restart",
                agent.name
            );
        }
        if target == now && confirmed {
            self.reached(now).await;
            return Ok(());
        }
        // Only a mode the agent took is reported; anything else is an error, and the
        // supervisor starts the process again in the mode asked for (SPEC §8.2).
        match self.send_mode(target).await {
            Ok(true) => {
                self.reached(target).await;
                Ok(())
            }
            Ok(false) => bail!(
                "the agent {} cannot switch to {} while it runs",
                agent.name,
                target.as_str()
            ),
            Err(e) => bail!("the agent {} refused {}: {e}", agent.name, target.as_str()),
        }
    }

    /// The agent took `mode`: kept, confirmed and reported.
    async fn reached(&self, mode: PermissionMode) {
        if let Some(run) = &self.run {
            let mut s = run.shared.lock().unwrap();
            s.mode = mode;
            s.confirmed = true;
            s.unknown_mode = false;
        }
        let _ = self.events.send(AdapterEvent::PermissionMode(mode)).await;
    }

    /// At the start: `mode` (already what the agent's table can run, [`AcpAgent::mode_for`]).
    /// Allow all by `allow_all_args` is reached by the start itself. An agent whose table names
    /// no mode is never switched and runs its own default, taken as Ask. When the agent refuses
    /// `mode`, Ask is set instead; when it refuses that too, the start fails: the worker reports
    /// only a mode it reached (SPEC §8.2).
    async fn start_mode(&mut self, mode: PermissionMode) -> anyhow::Result<()> {
        let agent = match &self.run {
            Some(run) => run.shared.lock().unwrap().agent.clone(),
            None => return Ok(()),
        };
        if mode == PermissionMode::AllowAll
            && agent.modes.allow_all.is_none()
            && !agent.allow_all_args.is_empty()
        {
            self.reached(mode).await;
            return Ok(());
        }
        match self.send_mode(mode).await {
            Ok(_) if mode == PermissionMode::Ask => {
                self.reached(PermissionMode::Ask).await;
                Ok(())
            }
            Ok(true) => {
                self.reached(mode).await;
                Ok(())
            }
            Ok(false) | Err(_) => {
                tracing::warn!(session_id = %self.session_id, agent = %agent.name, ?mode, "mode not set: trying Ask");
                if let Some(run) = &self.run {
                    run.shared.lock().unwrap().wanted = PermissionMode::Ask;
                }
                match self.send_mode(PermissionMode::Ask).await {
                    Ok(true) => {
                        self.reached(PermissionMode::Ask).await;
                        Ok(())
                    }
                    Ok(false) => bail!("the agent {} has no Ask mode to fall back to", agent.name),
                    Err(e) => bail!("the agent {} refused its Ask mode: {e}", agent.name),
                }
            }
        }
    }

    /// Sets `value` of the agent's config option of `category` (`model`, `thought_level`).
    /// The agent's answer carries all its options again (the values of one may follow another,
    /// a thinking level the model): kept, and reported when this is not the setup.
    async fn apply_option(&mut self, category: &str, value: &str) -> anyhow::Result<()> {
        let run = self.run.as_ref().context("no process")?;
        let (session, options) = {
            let s = run.shared.lock().unwrap();
            (
                s.acp_session.clone().unwrap_or_default(),
                s.config_options.clone(),
            )
        };
        let opt = config_option_with(&options, category, value)
            .with_context(|| format!("the agent offers no {category} {value}"))?;
        let v = run
            .rpc
            .request(
                "session/set_config_option",
                json!({"sessionId": session, "configId": opt, "value": value}),
            )
            .await
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        let options = {
            let mut s = run.shared.lock().unwrap();
            match v["configOptions"].as_array() {
                Some(o) => s.config_options = o.clone(),
                // An agent that does not answer them: the value it took marked.
                None => mark_current(&mut s.config_options, &opt, value),
            }
            agent_options(&s.config_options)
        };
        let _ = self.events.send(AdapterEvent::AgentOptions(options)).await;
        Ok(())
    }
}

/// The agent's select config options hqc offers as menus (categories
/// [`AGENT_OPTION_CATEGORIES`]: the model and the thinking level; the mode is hqc's), the values
/// of groups flattened (SPEC §8.2).
pub(crate) fn agent_options(options: &[Value]) -> Vec<AgentOption> {
    let text = |v: &Value| v.as_str().filter(|t| !t.is_empty()).map(str::to_owned);
    options
        .iter()
        .filter(|o| {
            o["type"].as_str().unwrap_or("select") == "select"
                && o["category"]
                    .as_str()
                    .is_some_and(|c| AGENT_OPTION_CATEGORIES.contains(&c))
        })
        .filter_map(|o| {
            let mut values = Vec::new();
            for x in o["options"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default()
            {
                let flat = x["options"].as_array().map(Vec::as_slice);
                for y in flat.unwrap_or(std::slice::from_ref(x)) {
                    if let Some(value) = text(&y["value"]) {
                        values.push(AgentOptionValue {
                            value,
                            name: text(&y["name"]),
                            description: text(&y["description"]).map(|d| first_line(&d)),
                        });
                    }
                }
            }
            Some(AgentOption {
                id: text(&o["id"])?,
                category: text(&o["category"])?,
                name: text(&o["name"]),
                current: text(&o["currentValue"]),
                values,
            })
            .filter(|o| !o.values.is_empty())
        })
        .collect()
}

/// Marks `value` current in config option `id`.
fn mark_current(options: &mut [Value], id: &str, value: &str) {
    if let Some(o) = options.iter_mut().find(|o| o["id"] == id) {
        o["currentValue"] = json!(value);
    }
}

/// The current value of the config option that carries the mode: the one `id` names, else the
/// agent's option of category `mode`, if it has one.
fn mode_option_value(options: &[Value], id: Option<&str>) -> Option<String> {
    options
        .iter()
        .find(|o| match id {
            Some(id) => o["id"].as_str() == Some(id),
            None => o["category"] == "mode",
        })
        .and_then(|o| o["currentValue"].as_str().map(str::to_owned))
}

/// Whether config option `o` offers `value`, flat or in groups.
fn option_offers(o: &Value, value: &str) -> bool {
    o["options"].as_array().is_some_and(|l| {
        l.iter().any(|x| {
            x["value"].as_str() == Some(value)
                || x["options"]
                    .as_array()
                    .is_some_and(|g| g.iter().any(|y| y["value"].as_str() == Some(value)))
        })
    })
}

/// The id of the config option of `category` that offers `value`, flat or in groups.
fn config_option_with(options: &[Value], category: &str, value: &str) -> Option<String> {
    options.iter().find_map(|o| {
        (o["category"].as_str() == Some(category) && option_offers(o, value))
            .then(|| o["id"].as_str().map(str::to_owned))?
    })
}

#[async_trait]
impl Adapter for AcpAdapter {
    async fn start(&mut self, spec: &StartSpec) -> anyhow::Result<()> {
        self.launch(spec).await
    }

    async fn resume(&mut self, spec: &StartSpec) -> anyhow::Result<()> {
        self.launch(spec).await
    }

    async fn input(&mut self, input: &SessionInput) -> anyhow::Result<()> {
        let run = self.run.as_ref().context("no agent process")?;
        if run.gone.load(Ordering::SeqCst) {
            return Err(AgentGone("it exited".into()).into());
        }
        let mut early = Vec::new();
        let (session, seq, joined) = {
            let mut s = run.shared.lock().unwrap();
            let session = s.acp_session.clone().context("no session")?;
            s.prompt_seq += 1;
            let seq = s.prompt_seq;
            // A turn the agent runs by itself takes the input (`steer`, or it began just now):
            // the turn goes on as the input's, and its text so far answers nothing.
            let joined = s.turn.as_ref().is_some_and(|t| t.prompt.is_none());
            if joined {
                s.flush_text(&mut early);
            } else {
                s.turn = Some(Turn {
                    mode: s.mode,
                    ..Turn::default()
                });
            }
            let t = s.turn.as_mut().expect("a turn is set");
            t.input = Some(input.event_id);
            t.prompt = Some(seq);
            (session, seq, joined)
        };
        for e in early {
            let _ = self.events.send(e).await;
        }
        let sent = run
            .prompt(
                session,
                seq,
                &input.text,
                self.opts.kill_grace,
                self.events.clone(),
            )
            .await;
        if let Err(e) = sent {
            {
                let mut s = run.shared.lock().unwrap();
                if joined {
                    if let Some(t) = s.turn.as_mut().filter(|t| t.prompt == Some(seq)) {
                        t.input = None;
                        t.prompt = None;
                    }
                } else {
                    s.turn = None;
                }
            }
            return Err(e);
        }
        let _ = self
            .events
            .send(AdapterEvent::InputAccepted {
                event_id: input.event_id,
                joined,
            })
            .await;
        Ok(())
    }

    fn can_inject(&self) -> bool {
        self.run.as_ref().is_some_and(|r| {
            let s = r.shared.lock().unwrap();
            s.agent.steer == AcpSteer::Prompt
                && s.asked.is_empty()
                && s.turn.as_ref().is_some_and(|t| t.prompt.is_some())
        })
    }

    fn runs_own_turn(&self) -> bool {
        self.run.as_ref().is_some_and(|r| {
            let s = r.shared.lock().unwrap();
            s.turn.as_ref().is_some_and(|t| t.prompt.is_none())
        })
    }

    fn turn_keeps_mode(&self, mode: PermissionMode) -> bool {
        self.run.as_ref().is_some_and(|r| {
            let s = r.shared.lock().unwrap();
            let target = s.agent.mode_for(mode);
            s.turn.as_ref().is_some_and(|t| t.mode != target)
        })
    }

    fn own_turn_takes_input(&self) -> bool {
        self.run.as_ref().is_some_and(|r| {
            let s = r.shared.lock().unwrap();
            s.agent.steer == AcpSteer::Prompt && s.asked.is_empty()
        })
    }

    /// `steer = "prompt"`: another `session/prompt`, whose answer now ends the turn; the
    /// earlier one's answer ends nothing ([`Shared::answered`]).
    async fn inject_with(
        &mut self,
        input: &SessionInput,
        _files: &[crate::inbox::InboxFile],
    ) -> anyhow::Result<bool> {
        if !self.can_inject() {
            return Ok(false);
        }
        let run = self.run.as_ref().context("no agent process")?;
        let (session, seq, before) = {
            let mut s = run.shared.lock().unwrap();
            let session = s.acp_session.clone().context("no session")?;
            s.prompt_seq += 1;
            let seq = s.prompt_seq;
            let Some(t) = s.turn.as_mut() else {
                return Ok(false);
            };
            (session, seq, t.prompt.replace(seq))
        };
        let sent = run
            .prompt(
                session,
                seq,
                &input.text,
                self.opts.kill_grace,
                self.events.clone(),
            )
            .await;
        if let Err(e) = sent {
            {
                if let Some(t) = run
                    .shared
                    .lock()
                    .unwrap()
                    .turn
                    .as_mut()
                    .filter(|t| t.prompt == Some(seq))
                {
                    t.prompt = before;
                }
            }
            // The process is gone: the input waits, and the new process gets it.
            if e.is::<AgentGone>() {
                return Ok(false);
            }
            return Err(e);
        }
        tracing::info!(session_id = %self.session_id, event_id = %input.event_id, "input sent into the running turn as another session/prompt");
        let _ = self
            .events
            .send(AdapterEvent::InputAccepted {
                event_id: input.event_id,
                joined: true,
            })
            .await;
        Ok(true)
    }

    async fn stop(&mut self) -> anyhow::Result<()> {
        let Some(run) = &self.run else {
            return Ok(());
        };
        let (session, stopping, asked, cancels) = {
            let mut s = run.shared.lock().unwrap();
            let (asked, mut cancels) = s.cancel_asked(CancelReason::Stopped);
            // A turn of the agent's own has no prompt to answer `cancelled`: it ends here.
            if s.turn.as_ref().is_some_and(|t| t.prompt.is_none()) {
                cancels.extend(s.end_turn(Ok(json!({"stopReason": "cancelled"}))));
            }
            let stopping = s.turn.as_ref().and_then(|t| t.prompt);
            (s.acp_session.clone(), stopping, asked, cancels)
        };
        for a in asked {
            let answer = a.cancelled();
            run.rpc.respond(a.rpc_id, answer).await;
        }
        for e in cancels {
            let _ = self.events.send(e).await;
        }
        if let Some(session) = session {
            let _ = run
                .rpc
                .notify("session/cancel", json!({"sessionId": session}))
                .await;
        }
        if let Some(seq) = stopping {
            // An agent that does not end its turn is ended; a later turn is not this one.
            let (shared, signal, grace, kill_grace) = (
                run.shared.clone(),
                run.signal.clone(),
                self.opts.stop_grace,
                self.opts.kill_grace,
            );
            tokio::spawn(async move {
                tokio::time::sleep(grace).await;
                let prompt = shared.lock().unwrap().turn.as_ref().and_then(|t| t.prompt);
                if prompt == Some(seq) {
                    tracing::warn!(
                        "the ACP agent did not end its turn after session/cancel: ended"
                    );
                    let _ = signal(Sig::Terminate);
                    tokio::time::sleep(kill_grace).await;
                    let _ = signal(Sig::Kill);
                }
            });
        }
        Ok(())
    }

    async fn kill(&mut self) -> anyhow::Result<()> {
        let Some(run) = self.run.take() else {
            return Ok(());
        };
        run.killing.store(true, Ordering::SeqCst);
        if !run.gone.load(Ordering::SeqCst) {
            let notified = run.exited.notified();
            let _ = (run.signal)(Sig::Terminate);
            if tokio::time::timeout(self.opts.kill_grace, notified)
                .await
                .is_err()
            {
                let _ = (run.signal)(Sig::Kill);
                let _ = tokio::time::timeout(self.opts.kill_grace, run.exited.notified()).await;
            }
        }
        run.reader.abort();
        run.watcher.abort();
        run.rpc.close();
        Ok(())
    }

    async fn close(&mut self) -> anyhow::Result<()> {
        if let Some(run) = &self.run {
            let session = run.shared.lock().unwrap().acp_session.clone();
            if let (true, Some(session)) = (run.session_caps.close, session) {
                let _ = tokio::time::timeout(
                    Duration::from_secs(5),
                    run.rpc
                        .request("session/close", json!({"sessionId": session})),
                )
                .await;
            }
        }
        self.kill().await
    }

    fn pid(&self) -> Option<u32> {
        self.run.as_ref().and_then(|r| r.pid)
    }

    fn on_spawn(&mut self, hook: SpawnHook) {
        self.on_spawn = Some(hook);
    }

    async fn set_permission_mode(&mut self, mode: PermissionMode) -> anyhow::Result<()> {
        let Some(run) = &self.run else {
            return Ok(());
        };
        let (agent, now, confirmed, flagged, target, before) = {
            let mut s = run.shared.lock().unwrap();
            let target = s.agent.mode_for(mode);
            let before = std::mem::replace(&mut s.wanted, target);
            (
                s.agent.clone(),
                s.mode,
                s.confirmed,
                s.allow_all_flag,
                target,
                before,
            )
        };
        let r = self
            .switch_mode(&agent, now, confirmed, flagged, target)
            .await;
        if r.is_err() {
            // Refused: the agent runs on in its mode; the worker answers for it only if both
            // the mode before and the one refused allow it (SPEC 0.364).
            if let Some(run) = &self.run {
                run.shared.lock().unwrap().wanted = before.min(target);
            }
        }
        r
    }

    async fn set_model(&mut self, model: &str) -> anyhow::Result<()> {
        if self.run.is_none() {
            return Ok(());
        }
        self.apply_option("model", model).await
    }

    async fn set_agent_config(&mut self, category: &str, value: &str) -> anyhow::Result<()> {
        if self.run.is_none() {
            return Ok(());
        }
        self.apply_option(category, value).await
    }

    async fn answer_approval(
        &mut self,
        request_id: &str,
        option_id: &str,
        _message: Option<&str>,
    ) -> anyhow::Result<()> {
        let run = self.run.as_ref().context("no agent process")?;
        let asked = run.shared.lock().unwrap().asked.remove(request_id);
        let options = match asked {
            Some(Asked {
                rpc_id,
                kind: AskedKind::Permission { options },
            }) => (rpc_id, options),
            Some(a) => {
                // A form's card answered as an approval: not one, closed.
                let answer = a.cancelled();
                run.rpc.respond(a.rpc_id, answer).await;
                return Ok(());
            }
            None => {
                tracing::info!(session_id = %self.session_id, request_id, "approval answer for no open request");
                return Ok(());
            }
        };
        let (rpc_id, options) = options;
        let answer = if options.iter().any(|o| o["optionId"] == option_id) {
            json!({"outcome": {"outcome": "selected", "optionId": option_id}})
        } else {
            // Not one of the agent's options (the hub's own deny): the agent's first reject,
            // else a cancel.
            match options
                .iter()
                .find(|o| o["kind"] == "reject_once" || o["kind"] == "reject_always")
            {
                Some(o) if option_id.starts_with("deny") || option_id == "reject" => {
                    json!({"outcome": {"outcome": "selected", "optionId": o["optionId"]}})
                }
                _ => json!({"outcome": {"outcome": "cancelled"}}),
            }
        };
        run.rpc.respond(rpc_id, answer).await;
        Ok(())
    }

    /// The answer to the agent's question (`elicitation/create`): `accept` with the answers
    /// typed by its form, `decline`, or `cancel` ([`elicitation_answer`]).
    async fn answer_clarify(
        &mut self,
        request_id: &str,
        answers: &BTreeMap<String, ClarifyAnswer>,
        action: Option<ClarifyAction>,
    ) -> anyhow::Result<()> {
        let run = self.run.as_ref().context("no agent process")?;
        let asked = run.shared.lock().unwrap().asked.remove(request_id);
        let answer = match &asked {
            Some(Asked {
                kind: AskedKind::Elicitation { fields },
                ..
            }) => elicitation_answer(fields, false, answers, action),
            Some(a) => a.cancelled(),
            None => {
                tracing::info!(session_id = %self.session_id, request_id, "clarify answer for no open request");
                return Ok(());
            }
        };
        if let Some(a) = asked {
            run.rpc.respond(a.rpc_id, answer).await;
        }
        Ok(())
    }
}

impl AdapterFactory for AcpAdapters {
    fn supports(&self, runtime: Runtime) -> bool {
        AcpAdapters::supports(self, runtime)
    }

    fn create(&self, spec: &StartSpec, events: EventSink) -> Box<dyn Adapter> {
        AcpAdapters::create(self, spec, events)
    }

    fn mcp_program(&self) -> Option<PathBuf> {
        self.opts.mcp.as_ref().map(|m| m.program.clone())
    }
}

#[cfg(test)]
mod tests;
