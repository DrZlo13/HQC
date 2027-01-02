//! The hqc MCP server and its path to the hub (SPEC §5.2, §7, §7.2).
//!
//! ```text
//! runtime --stdio JSON-RPC--> `hqc-worker mcp` --unix socket--> daemon --mcp.call--> hub
//! ```
//!
//! - [`server`]: `hqc-worker mcp`, the stdio MCP server the runtime starts itself. It takes
//!   the session token only from `HQC_SESSION_TOKEN` and keeps no state but its open calls.
//! - [`daemon`]: the daemon's end of the socket `$HQC_HOME/mcp.sock` (0600, one per daemon).
//!   A connection names its session by the token; the daemon accepts only the token of a
//!   session whose agent process it runs ([`McpCalls::session_for`]).
//! - [`McpCalls`]: the sessions' tokens and the calls waiting for `mcp.result`, shared by
//!   the socket, the session tasks and the hub connection. A call goes to the hub through
//!   the outbox (SPEC §5.2) without its token, which is added when the frame is sent:
//!   a call whose session or caller is gone (a worker restart) is dropped instead of sent.
//!
//! Tokens. The hub issues a fresh token with every `session.start`, also for an agent that
//! keeps running (a reconnect). The MCP process keeps the token its agent was started with
//! (the "process token", what it authenticates with on the socket), while `mcp.call`
//! carries the session's latest one (the "hub token", kept per session for all its calls).
//!
//! Scripts (SPEC 0.321, [`script`]): with `script_mcp` a process that descends from a running
//! Claude Code agent, or from the shell of a live card's script, may call the hub's MCP servers
//! of its session over the same socket, with no token: the daemon knows the session by the
//! process's ancestry. What a session's scripts need outlives its agent process (a card's
//! script runs on after it is unloaded), so it is kept per session, not per process
//! ([`McpCalls::register_hub_session`]).

pub mod attach;
pub mod card;
pub mod daemon;
pub mod ipc;
pub mod local;
pub mod procs;
pub mod publish;
pub mod script;
pub mod server;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use hqc_proto::frame::{AgentReactions, McpError};
use hqc_proto::mcp::error_code;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::{mpsc, oneshot, watch};
use uuid::Uuid;

use crate::config::StartSpec;
use crate::token::Secret;
use hqc_proto::frame::Runtime;

/// The variable the MCP process reads its session token from (SPEC §7.2).
pub const TOKEN_ENV: &str = "HQC_SESSION_TOKEN";
/// In the hqc MCP server's environment: it lists [`hqc_proto::mcp::API`] (SPEC 0.314).
pub const AGENT_API_ENV: &str = "HQC_AGENT_API";
/// In the hqc MCP server's environment: its instructions and the `hqc_card` description tell
/// the agent that scripts call the hub's MCP servers with `hqc-mcp` (SPEC 0.321).
pub const SCRIPT_MCP_ENV: &str = "HQC_SCRIPT_MCP";
/// In the hqc MCP server's environment: it lists [`hqc_proto::mcp::TRIGGER_MEMORY`] (SPEC
/// 0.354).
pub const TRIGGER_ENV: &str = "HQC_TRIGGER";

/// What the hqc MCP server of a session offers beyond the tools every session has (SPEC §7.2):
/// the adapter sets it in the server's own environment, each flag a variable that is `1`
/// ([`Offer::vars`]), and the server reads it back from there ([`Offer::from_env`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Offer {
    /// `hqc_secret` and `hqc_ssh_keygen`: the worker gives the session secrets
    /// ([`crate::config::SessionSecrets`], SPEC 0.147).
    pub secret_tools: bool,
    /// `hqc_api`: the hub gave the session its API (`session.start.agent_api`, SPEC 0.314).
    pub agent_api: bool,
    /// `hqc_trigger_memory`: the session is armed with a trigger (`session.start.trigger`, SPEC
    /// 0.354).
    pub trigger: bool,
    /// The instructions and the `hqc_card` description say that the agent's scripts reach the
    /// hub's MCP servers with `hqc-mcp` (SPEC 0.321).
    pub script_mcp: bool,
}

impl Offer {
    fn flags(&self) -> [(&'static str, bool); 4] {
        [
            (crate::secrets::SECRET_TOOLS_ENV, self.secret_tools),
            (AGENT_API_ENV, self.agent_api),
            (TRIGGER_ENV, self.trigger),
            (SCRIPT_MCP_ENV, self.script_mcp),
        ]
    }

    /// The variables of the server's environment that are `1`.
    pub fn vars(&self) -> impl Iterator<Item = &'static str> {
        self.flags()
            .into_iter()
            .filter_map(|(name, on)| on.then_some(name))
    }

    /// As the server's environment says it.
    pub fn from_env() -> Self {
        let on = |name: &str| std::env::var(name).as_deref() == Ok("1");
        Offer {
            secret_tools: on(crate::secrets::SECRET_TOOLS_ENV),
            agent_api: on(AGENT_API_ENV),
            trigger: on(TRIGGER_ENV),
            script_mcp: on(SCRIPT_MCP_ENV),
        }
    }
}

/// The daemon's socket in `$HQC_HOME`.
pub fn socket_path(hqc_home: &Path) -> PathBuf {
    hqc_home.join("mcp.sock")
}

/// Longest line on the socket: the arguments of one call plus the envelope.
pub const MAX_LINE: usize = hqc_proto::mcp::MAX_ARGS + 4096;

/// What the MCP process sends the daemon, one JSON object per line.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToDaemon {
    /// First line: the session token; the daemon answers [`FromDaemon::Ready`] or
    /// [`FromDaemon::Refused`] and closes.
    Hello {
        token: String,
        /// The MCP protocol version agreed with the runtime and the runtime's
        /// `clientInfo`, for the daemon's log.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        protocol_version: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        client: Option<Value>,
    },
    /// `id` is the connection's own number for the call.
    Call { id: u64, tool: String, args: Value },
    /// The runtime cancelled call `id` (`notifications/cancelled`).
    Cancel { id: u64 },
    /// A script's first line (SPEC 0.321): no token, the daemon finds the session by the
    /// process's ancestry. It answers [`FromDaemon::Ready`] or [`FromDaemon::Refused`]; then
    /// only [`ToDaemon::Upstream`] is served on the connection.
    ScriptHello,
    /// A request of the relay of the hub's remote MCP server `server` (SPEC 0.235): `method` is
    /// `initialize`, `tools/list` or `tools/call`; answered with [`FromDaemon::Result`] holding
    /// the server's JSON-RPC result.
    Upstream {
        id: u64,
        server: String,
        method: String,
        #[serde(default)]
        params: Value,
    },
    /// The launcher of the session's local MCP server `server` (iteration 9) asks for its
    /// resolved spec ([`local::LocalSpec`]), answered with [`FromDaemon::Result`].
    Local { id: u64, server: String },
    /// The launcher's server failed (`code` [`local::MCP_SERVER_FAILED`]); the daemon puts a
    /// `system` line into the chat.
    LocalFailed {
        server: String,
        code: String,
        detail: String,
    },
    /// The owner's agent reactions for `hqc_react` as the hub last gave them (SPEC 0.311),
    /// answered with [`FromDaemon::Result`]: an [`AgentReactions`], or null when the agent may
    /// not react.
    Reactions { id: u64 },
}

/// What the daemon answers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FromDaemon {
    Ready,
    Refused {
        error: McpError,
    },
    Result {
        id: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        result: Option<Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<McpError>,
    },
    /// The hub changed the session's agent reactions (SPEC 0.311): the MCP server tells the
    /// runtime `notifications/tools/list_changed`.
    ToolsChanged,
}

pub type Outcome = Result<Value, McpError>;

/// The sessions' tokens and the open calls (see the module doc).
#[derive(Default)]
pub struct McpCalls {
    inner: Mutex<Inner>,
}

#[derive(Default)]
struct Inner {
    sessions: HashMap<Uuid, Tokens>,
    /// What the hub gave each session at its last `session.start`: the token and the servers of
    /// every call of the session (the agent's and its scripts'), and where a script's call is
    /// decided. Kept across the agent's processes.
    hub_sessions: HashMap<Uuid, HubSession>,
    calls: HashMap<Uuid, Open>,
    /// The agent reactions of each session the hub started here (SPEC 0.311), kept across its
    /// agent's processes: `session.start` and `session.agent_reactions` set them, and the MCP
    /// servers connected for the session watch them.
    reactions: HashMap<Uuid, watch::Sender<Option<AgentReactions>>>,
}

struct Tokens {
    process: Secret,
    /// Where the session's agent works, for `hqc_attach`.
    folders: attach::Folders,
    /// What `hqc_card` checks of the session before it runs a script.
    card: card::CardHome,
    /// The agent's process: the MCP server must descend from it.
    pid: AgentPid,
    /// The input of the turn the agent runs (or ran last), sent with its calls.
    turn: Option<Uuid>,
    /// The hub's remote MCP servers the agent was started with (SPEC 0.235).
    upstreams: Vec<String>,
    /// The machine's MCP servers the agent was started with (iteration 9).
    local: Option<crate::config::LocalMcp>,
    /// The agent may start its MCP servers with the env of an earlier start (an ACP agent that
    /// stored its `mcpServers` with the conversation, SPEC §8.2): a hello with a token of no
    /// running session is taken for this session when the peer descends from its agent.
    by_ancestry: bool,
}

/// The session a peer's process ancestry leads to, for a hello whose token is no running
/// session's ([`McpCalls::by_ancestry`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ancestry {
    /// The nearest ancestor that is a session's agent is that of this session, which takes a
    /// stale token; the token its agent was started with.
    Found(Uuid, Secret),
    /// None found yet, but such a session's agent is being started.
    Starting,
    None,
}

/// What the hub gave the session in its latest `session.start`: the token the session's calls go
/// to the hub with, whoever makes them, and its hub servers (SPEC 0.321).
#[derive(Debug, Clone)]
pub struct HubStart {
    /// The session's token as the hub last gave it: what `mcp.call` and `mcp.upstream` carry.
    pub token: Secret,
    /// The hub's remote MCP servers the session may use.
    pub upstreams: Vec<String>,
    /// The session runs Claude Code: scripts descending from its agent are served only then
    /// (a card's script is served in any runtime).
    pub claude_code: bool,
}

impl HubStart {
    pub fn of(spec: &StartSpec) -> Self {
        Self {
            token: spec.session_token.clone(),
            upstreams: spec.mcp_servers.clone(),
            claude_code: spec.runtime == Runtime::ClaudeCode,
        }
    }
}

/// Where a script call came from (SPEC 0.321).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScriptSource {
    /// A process that descends from the session's agent.
    Agent,
    /// A process that descends from the shell of a live card's script.
    Card,
}

/// A script's `tools/call`, put to the session's task, which decides whether it may run (SPEC
/// 0.321, [`script`]): `Ok` runs it, `Err` is the refusal the script gets. The session task
/// drops a call whose `reply` is closed (the script is gone).
#[derive(Debug)]
pub struct ScriptAsk {
    pub source: ScriptSource,
    pub server: String,
    pub tool: String,
    pub args: Value,
    /// `Ok` carries why the call may run, as the text of its line in the chat.
    pub reply: oneshot::Sender<Result<String, McpError>>,
}

struct HubSession {
    start: HubStart,
    ask: mpsc::UnboundedSender<ScriptAsk>,
}

/// What the daemon knows of a session's agent process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentPid {
    /// The agent is being started; its MCP server may connect before the start returns.
    Starting,
    /// Started, but its runtime reports no process (or it was gone before it could be read):
    /// its MCP server is refused.
    Unknown,
    /// The process with its start stamp: its number after it exits proves nothing.
    Known(procs::Proc),
}

struct Open {
    session_id: Uuid,
    tx: oneshot::Sender<Outcome>,
    /// An `mcp.upstream` request: it fails when the hub connection is lost, as it is never
    /// sent again (SPEC 0.235).
    upstream: bool,
    /// A script's call (SPEC 0.321): it lives with the session's scripts, not with the agent
    /// process, so [`McpCalls::unbind`] leaves it open.
    script: bool,
}

impl McpCalls {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The session's agent process starts with `token` in `folders`: its MCP server
    /// authenticates with the token. `card`: what `hqc_card` runs a script by.
    pub fn bind(
        &self,
        session_id: Uuid,
        token: &Secret,
        folders: attach::Folders,
        card: card::CardHome,
    ) {
        self.lock().sessions.insert(
            session_id,
            Tokens {
                process: token.clone(),
                folders,
                card,
                pid: AgentPid::Starting,
                turn: None,
                upstreams: vec![],
                local: None,
                by_ancestry: false,
            },
        );
    }

    /// The session's agent may start its MCP servers with a stale token (see
    /// [`Ancestry`]): the daemon then takes the session from the peer's ancestry.
    pub fn set_by_ancestry(&self, session_id: Uuid) {
        if let Some(t) = self.lock().sessions.get_mut(&session_id) {
            t.by_ancestry = true;
        }
    }

    /// For a hello whose token is no running session's: the session whose agent is the nearest
    /// of `ancestors` ([`procs::ancestors`]: the peer and its parents), if that session takes a stale
    /// token. The nearest agent decides: a peer inside an agent that does not is refused, even
    /// when a farther one would.
    pub fn by_ancestry(&self, ancestors: &[procs::Proc]) -> Ancestry {
        let g = self.lock();
        for p in ancestors {
            if let Some((id, t)) = g
                .sessions
                .iter()
                .find(|(_, t)| t.pid == AgentPid::Known(*p))
            {
                return if t.by_ancestry {
                    Ancestry::Found(*id, t.process.clone())
                } else {
                    Ancestry::None
                };
            }
        }
        if g.sessions
            .values()
            .any(|t| t.by_ancestry && t.pid == AgentPid::Starting)
        {
            Ancestry::Starting
        } else {
            Ancestry::None
        }
    }

    /// The hub's agent reactions of the session (SPEC 0.311), `None`: it may not react. The MCP
    /// servers that watch them are told when they change.
    pub fn set_reactions(&self, session_id: Uuid, reactions: Option<AgentReactions>) {
        let mut g = self.lock();
        match g.reactions.get(&session_id) {
            Some(tx) => {
                tx.send_if_modified(|now| {
                    if *now == reactions {
                        return false;
                    }
                    *now = reactions;
                    true
                });
            }
            None => {
                g.reactions.insert(session_id, watch::channel(reactions).0);
            }
        }
    }

    /// The session's agent reactions now, and a watch of their changes.
    pub fn reactions(
        &self,
        session_id: Uuid,
    ) -> (
        Option<AgentReactions>,
        watch::Receiver<Option<AgentReactions>>,
    ) {
        let mut g = self.lock();
        let tx = g
            .reactions
            .entry(session_id)
            .or_insert_with(|| watch::channel(None).0);
        let rx = tx.subscribe();
        let now = rx.borrow().clone();
        (now, rx)
    }

    /// The hub's remote MCP servers the session's agent was started with (SPEC 0.235).
    pub fn set_upstreams(&self, session_id: Uuid, names: Vec<String>) {
        if let Some(t) = self.lock().sessions.get_mut(&session_id) {
            t.upstreams = names;
        }
    }

    /// The machine's MCP servers the session's agent was started with (iteration 9).
    pub fn set_local(&self, session_id: Uuid, local: Option<crate::config::LocalMcp>) {
        if let Some(t) = self.lock().sessions.get_mut(&session_id) {
            t.local = local;
        }
    }

    /// The machine's MCP servers of the session's running agent.
    pub fn local(&self, session_id: Uuid) -> Option<crate::config::LocalMcp> {
        self.lock()
            .sessions
            .get(&session_id)
            .and_then(|t| t.local.clone())
    }

    /// The session's agent was started with the hub's MCP server `name`.
    pub fn has_upstream(&self, session_id: Uuid, name: &str) -> bool {
        self.lock()
            .sessions
            .get(&session_id)
            .is_some_and(|t| t.upstreams.iter().any(|n| n == name))
    }

    /// A new `mcp.upstream` request of `session_id`; `None` if its agent no longer runs. With
    /// `script` it is a script's (SPEC 0.321): the session need not have an agent, only its
    /// scripts' registration ([`McpCalls::register_hub_session`]).
    pub fn open_upstream(
        &self,
        session_id: Uuid,
        script: bool,
    ) -> Option<(Uuid, oneshot::Receiver<Outcome>)> {
        let mut g = self.lock();
        let known = if script {
            g.hub_sessions.contains_key(&session_id)
        } else {
            g.sessions.contains_key(&session_id)
        };
        if !known {
            return None;
        }
        let id = Uuid::now_v7();
        let (tx, rx) = oneshot::channel();
        g.calls.insert(
            id,
            Open {
                session_id,
                tx,
                upstream: true,
                script,
            },
        );
        Some((id, rx))
    }

    /// The session's task takes calls of its scripts on `ask`; `start` is what its first
    /// `session.start` gives them.
    pub fn register_hub_session(
        &self,
        session_id: Uuid,
        start: HubStart,
        ask: mpsc::UnboundedSender<ScriptAsk>,
    ) {
        self.lock()
            .hub_sessions
            .insert(session_id, HubSession { start, ask });
    }

    /// The hub deleted the session: what its starts gave it goes.
    pub fn unregister_hub_session(&self, session_id: Uuid) {
        let mut g = self.lock();
        g.hub_sessions.remove(&session_id);
        g.reactions.remove(&session_id);
    }

    /// A `session.start` of a session already registered: the hub's latest token and servers.
    pub fn update_hub_start(&self, session_id: Uuid, start: HubStart) {
        if let Some(s) = self.lock().hub_sessions.get_mut(&session_id) {
            s.start = start;
        }
    }

    /// Where the session's scripts' calls are decided; `None` for a session not registered.
    pub fn script_asker(&self, session_id: Uuid) -> Option<mpsc::UnboundedSender<ScriptAsk>> {
        self.lock()
            .hub_sessions
            .get(&session_id)
            .map(|s| s.ask.clone())
    }

    /// The session's latest start, as its scripts see it.
    pub fn hub_start_of(&self, session_id: Uuid) -> Option<HubStart> {
        self.lock()
            .hub_sessions
            .get(&session_id)
            .map(|s| s.start.clone())
    }

    /// The session whose running agent is process `p` (its number and start stamp).
    pub fn session_of_agent(&self, p: procs::Proc) -> Option<Uuid> {
        self.lock()
            .sessions
            .iter()
            .find(|(_, t)| t.pid == AgentPid::Known(p))
            .map(|(id, _)| *id)
    }

    /// The hub connection was lost: every open `mcp.upstream` request fails, since none is sent
    /// again (SPEC 0.235).
    pub fn fail_upstream(&self) {
        let mut g = self.lock();
        let ids: Vec<Uuid> = g
            .calls
            .iter()
            .filter(|(_, c)| c.upstream)
            .map(|(id, _)| *id)
            .collect();
        for id in ids {
            if let Some(c) = g.calls.remove(&id) {
                let _ = c.tx.send(Err(McpError::new(
                    error_code::MCP_UNAVAILABLE,
                    "the worker lost its connection to the hub during the call; it may still \
                     have been carried out on the server: check before retrying",
                )));
            }
        }
    }

    /// The folders of the session whose agent runs.
    pub fn folders(&self, session_id: Uuid) -> Option<attach::Folders> {
        self.lock()
            .sessions
            .get(&session_id)
            .map(|t| t.folders.clone())
    }

    /// What `hqc_card` runs a script of the session by.
    pub fn card_home(&self, session_id: Uuid) -> Option<card::CardHome> {
        self.lock()
            .sessions
            .get(&session_id)
            .map(|t| t.card.clone())
    }

    /// The session's agent started as process `pid` (`None`: its runtime knows no process, or
    /// it was gone before its start stamp could be read, [`procs::Proc::of`]).
    pub fn set_pid(&self, session_id: Uuid, pid: Option<procs::Proc>) {
        if let Some(t) = self.lock().sessions.get_mut(&session_id) {
            t.pid = pid.map_or(AgentPid::Unknown, AgentPid::Known);
        }
    }

    /// The agent's process; `None` if the agent does not run.
    pub fn pid(&self, session_id: Uuid) -> Option<AgentPid> {
        self.lock().sessions.get(&session_id).map(|t| t.pid)
    }

    /// The agent was given input `event_id`: the turn its calls belong to (SPEC §7.1).
    pub fn set_turn(&self, session_id: Uuid, event_id: Uuid) {
        if let Some(t) = self.lock().sessions.get_mut(&session_id) {
            t.turn = Some(event_id);
        }
    }

    /// The input of the session's current turn.
    pub fn turn(&self, session_id: Uuid) -> Option<Uuid> {
        self.lock().sessions.get(&session_id).and_then(|t| t.turn)
    }

    /// The agent process stopped: its MCP server is gone with it, its open calls fail. A
    /// script's calls stay open: a live card's script outlives the agent.
    pub fn unbind(&self, session_id: Uuid) {
        let mut g = self.lock();
        if g.sessions.remove(&session_id).is_none() {
            return;
        }
        let ids: Vec<Uuid> = g
            .calls
            .iter()
            .filter(|(_, c)| c.session_id == session_id && !c.script)
            .map(|(id, _)| *id)
            .collect();
        for id in ids {
            if let Some(c) = g.calls.remove(&id) {
                let _ = c.tx.send(Err(McpError::new(
                    error_code::UNAVAILABLE,
                    "the session's agent stopped",
                )));
            }
        }
    }

    /// The session whose running agent was started with `token`.
    pub fn session_for(&self, token: &str) -> Option<Uuid> {
        self.lock()
            .sessions
            .iter()
            .find(|(_, t)| same(t.process.expose(), token))
            .map(|(id, _)| *id)
    }

    /// A new call of `session_id`; `None` if its agent no longer runs.
    pub fn open(&self, session_id: Uuid) -> Option<(Uuid, oneshot::Receiver<Outcome>)> {
        let mut g = self.lock();
        if !g.sessions.contains_key(&session_id) {
            return None;
        }
        let id = Uuid::now_v7();
        let (tx, rx) = oneshot::channel();
        g.calls.insert(
            id,
            Open {
                session_id,
                tx,
                upstream: false,
                script: false,
            },
        );
        Some((id, rx))
    }

    /// The token to send call `request_id` with: the session's latest from the hub, for every call
    /// of the session, the agent's and its scripts' alike; `None` if
    /// the call is not open any more (answered, cancelled, from a previous run of the worker).
    pub fn token_for(&self, request_id: Uuid) -> Option<Secret> {
        let g = self.lock();
        let c = g.calls.get(&request_id)?;
        g.hub_sessions
            .get(&c.session_id)
            .map(|s| s.start.token.clone())
    }

    /// Hands the outcome to the caller; `false` if nobody waits for it.
    pub fn finish(&self, request_id: Uuid, outcome: Outcome) -> bool {
        match self.lock().calls.remove(&request_id) {
            Some(c) => c.tx.send(outcome).is_ok(),
            None => false,
        }
    }

    /// Forgets the call; `false` if it was not open.
    pub fn forget(&self, request_id: Uuid) -> bool {
        self.lock().calls.remove(&request_id).is_some()
    }

    pub fn is_open(&self, request_id: Uuid) -> bool {
        self.lock().calls.contains_key(&request_id)
    }
}

/// Equality that does not stop at the first differing byte.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0u8, |acc, (x, y)| acc | (x ^ y))
            == 0
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    #[test]
    fn tokens_and_calls() {
        let m = McpCalls::default();
        let sid = Uuid::now_v7();
        let first = Secret::new("hqcs_first");
        assert!(m.open(sid).is_none(), "no agent, no call");
        let folders = attach::Folders {
            workspace: "/w".into(),
            workdir: "/w/sub".into(),
            limits: Default::default(),
        };
        let home = card::CardHome {
            environment: Arc::new(crate::config::Environment::default_of(&Default::default())),
            provider: false,
        };
        let (ask, _asks) = mpsc::unbounded_channel();
        m.register_hub_session(sid, start(&first, &["srv"], true), ask);
        m.bind(sid, &first, folders.clone(), home.clone());
        assert_eq!(m.card_home(sid), Some(home));
        assert_eq!(m.folders(sid), Some(folders));
        assert_eq!(m.pid(sid), Some(AgentPid::Starting));
        let p42 = procs::Proc { pid: 42, start: 7 };
        m.set_pid(sid, Some(p42));
        assert_eq!(m.pid(sid), Some(AgentPid::Known(p42)));
        m.set_pid(sid, None);
        assert_eq!(m.pid(sid), Some(AgentPid::Unknown));
        assert_eq!(m.turn(sid), None);
        let input = Uuid::now_v7();
        m.set_turn(sid, input);
        assert_eq!(m.turn(sid), Some(input));
        assert_eq!(m.session_for("hqcs_first"), Some(sid));
        assert_eq!(m.session_for("hqcs_firsT"), None);
        assert_eq!(m.session_for(""), None);

        let (rid, mut rx) = m.open(sid).unwrap();
        assert_eq!(m.token_for(rid), Some(first.clone()));
        // A reconnect's `session.start`: the process keeps its token, calls carry the new.
        m.update_hub_start(sid, start(&Secret::new("hqcs_second"), &["srv"], true));
        assert_eq!(m.session_for("hqcs_first"), Some(sid));
        assert_eq!(m.session_for("hqcs_second"), None);
        assert_eq!(m.token_for(rid).unwrap().expose(), "hqcs_second");

        assert!(m.finish(rid, Ok(Value::Null)));
        assert_eq!(rx.try_recv().unwrap(), Ok(Value::Null));
        assert!(!m.finish(rid, Ok(Value::Null)), "answered once");
        assert_eq!(m.token_for(rid), None);

        let (rid, mut rx) = m.open(sid).unwrap();
        m.unbind(sid);
        assert_eq!(rx.try_recv().unwrap().unwrap_err().code, "unavailable");
        assert!(!m.is_open(rid));
        assert_eq!(m.session_for("hqcs_first"), None);
        assert_eq!(m.pid(sid), None);
        assert_eq!(m.turn(sid), None);
    }

    /// SPEC §7.2, §8.2: a token of no running session is taken by the peer's ancestry only for
    /// a session that allows it, and the nearest agent decides.
    #[test]
    fn a_stale_token_goes_by_the_nearest_agent() {
        let m = McpCalls::default();
        let home = card::CardHome {
            environment: Arc::new(crate::config::Environment::default_of(&Default::default())),
            provider: false,
        };
        let folders = attach::Folders {
            workspace: "/w".into(),
            workdir: "/w".into(),
            limits: Default::default(),
        };
        let p = |pid: u32| procs::Proc { pid, start: 1 };
        let (acp, cc) = (Uuid::now_v7(), Uuid::now_v7());
        let token = Secret::new("hqcs_acp");
        m.bind(acp, &token, folders.clone(), home.clone());
        m.bind(cc, &Secret::new("hqcs_cc"), folders, home);
        assert_eq!(
            m.by_ancestry(&[p(7), p(6)]),
            Ancestry::None,
            "no ACP session yet"
        );
        m.set_by_ancestry(acp);
        assert_eq!(
            m.by_ancestry(&[p(7), p(6)]),
            Ancestry::Starting,
            "its agent starts"
        );
        m.set_pid(acp, Some(p(100)));
        m.set_pid(cc, Some(p(200)));
        assert_eq!(
            m.by_ancestry(&[p(7), p(6)]),
            Ancestry::None,
            "outside every agent"
        );
        assert_eq!(
            m.by_ancestry(&[p(7), p(100), p(1)]),
            Ancestry::Found(acp, token.clone())
        );
        assert_eq!(
            m.by_ancestry(&[p(7), p(200)]),
            Ancestry::None,
            "Claude Code: no"
        );
        // A Claude Code agent inside the ACP agent's tree: the nearest agent decides.
        assert_eq!(m.by_ancestry(&[p(7), p(200), p(100)]), Ancestry::None);
        assert_eq!(
            m.by_ancestry(&[p(7), p(100), p(200)]),
            Ancestry::Found(acp, token)
        );
        // Its number with another start stamp: a process that took it after the agent exited.
        assert_eq!(
            m.by_ancestry(&[p(7), procs::Proc { pid: 100, start: 2 }]),
            Ancestry::None
        );
        m.unbind(acp);
        assert_eq!(
            m.by_ancestry(&[p(7), p(100)]),
            Ancestry::None,
            "the agent stopped"
        );
    }

    fn start(token: &Secret, upstreams: &[&str], claude_code: bool) -> HubStart {
        HubStart {
            token: token.clone(),
            upstreams: upstreams.iter().map(|s| s.to_string()).collect(),
            claude_code,
        }
    }

    /// SPEC 0.321: a script's calls and token live with the session, not with its agent
    /// process; the agent's own calls fail when the process stops, the script's stay open.
    #[test]
    fn a_scripts_calls_outlive_the_agent_process() {
        let m = McpCalls::default();
        let sid = Uuid::now_v7();
        let token = Secret::new("hqcs_first");
        assert!(m.open_upstream(sid, true).is_none(), "not registered");
        let (ask, _asks) = mpsc::unbounded_channel();
        m.register_hub_session(sid, start(&token, &["srv"], true), ask);
        assert!(
            m.open_upstream(sid, false).is_none(),
            "an agent's call needs the agent"
        );
        let folders = attach::Folders {
            workspace: "/w".into(),
            workdir: "/w".into(),
            limits: Default::default(),
        };
        let home = card::CardHome {
            environment: Arc::new(crate::config::Environment::default_of(&Default::default())),
            provider: false,
        };
        m.bind(sid, &token, folders, home);
        let agent = procs::Proc {
            pid: 4242,
            start: 7,
        };
        m.set_pid(sid, Some(agent));
        assert_eq!(m.session_of_agent(agent), Some(sid));
        assert_eq!(m.session_of_agent(procs::Proc { pid: 4243, ..agent }), None);
        assert_eq!(
            m.session_of_agent(procs::Proc { start: 8, ..agent }),
            None,
            "its number with another start stamp is another process"
        );

        let (agent_call, mut agent_rx) = m.open_upstream(sid, false).unwrap();
        let (script_call, mut script_rx) = m.open_upstream(sid, true).unwrap();
        m.unbind(sid);
        assert_eq!(
            agent_rx.try_recv().unwrap().unwrap_err().code,
            "unavailable"
        );
        assert!(!m.is_open(agent_call));
        assert!(m.is_open(script_call), "the script's call stays open");
        assert!(script_rx.try_recv().is_err(), "and unanswered");
        assert_eq!(m.session_of_agent(agent), None, "no agent, no proof");
        // The token of the session's latest start, after the agent is gone.
        assert_eq!(m.token_for(script_call).unwrap().expose(), "hqcs_first");
        m.update_hub_start(sid, start(&Secret::new("hqcs_next"), &["other"], true));
        assert_eq!(m.token_for(script_call).unwrap().expose(), "hqcs_next");
        assert_eq!(m.hub_start_of(sid).unwrap().upstreams, ["other"]);
        assert!(
            m.open_upstream(sid, true).is_some(),
            "a new call of a script"
        );
        assert!(m.finish(script_call, Ok(Value::Null)));
        assert_eq!(script_rx.try_recv().unwrap(), Ok(Value::Null));
    }
}

/// `text` as a Markdown code span, cut to `max_bytes` at a character boundary with "…", fenced
/// with one more backtick than the longest run inside it, and padded where a backtick touches
/// the fence: what a script controls (a tool name, the arguments) cannot leave the span.
pub fn code_span(text: &str, max_bytes: usize) -> String {
    let mut text = text.to_string();
    if text.len() > max_bytes {
        let mut end = max_bytes;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
        text.push('…');
    }
    // A line break would end a paragraph, and so the span: one space stands for it.
    let text = text.replace(['\n', '\r'], " ");
    let mut longest = 0;
    let mut run = 0;
    for c in text.chars() {
        run = if c == '`' { run + 1 } else { 0 };
        longest = longest.max(run);
    }
    let fence = "`".repeat(longest + 1);
    if longest > 0 {
        format!("{fence} {text} {fence}")
    } else {
        format!("{fence}{text}{fence}")
    }
}

/// The arguments of a call, compact JSON, cut to this many bytes in its line in the chat.
const ARGS_SHOWN: usize = 300;
/// The tool name, cut to this many bytes in its line in the chat.
const TOOL_SHOWN: usize = 128;

/// The text of the `script_call` line of a call that ran (SPEC 0.321): who called, what, why and
/// with which arguments. The tool name and the arguments are a script's, and each is one code span.
pub fn script_call_line(source: ScriptSource, tool: &str, args: &Value, why: &str) -> String {
    let who = match source {
        ScriptSource::Agent => "A script of the agent",
        ScriptSource::Card => "A live card's script",
    };
    format!(
        "{who} called {}: {why}. Arguments: {}",
        code_span(tool, TOOL_SHOWN),
        code_span(&args.to_string(), ARGS_SHOWN)
    )
}

#[cfg(test)]
mod code_span_tests {
    use super::*;
    use serde_json::json;

    /// What a script controls stays inside one code span: a backtick, a line break and a heading
    /// in a tool name, backticks and a cut in the arguments.
    #[test]
    fn a_code_span_holds_backticks_and_line_breaks_and_is_cut() {
        assert_eq!(code_span(r#"{"a":1}"#, 300), r#"`{"a":1}`"#);
        assert_eq!(code_span("x``y", 300), "``` x``y ```");
        let line = script_call_line(
            ScriptSource::Agent,
            "ping`\n\n## x",
            &json!({}),
            "the session runs in Allow all",
        );
        assert_eq!(
            line,
            "A script of the agent called `` ping`  ## x ``: the session runs in Allow all. \
             Arguments: `{}`"
        );
        assert!(!line.contains('\n'));
        let long = code_span(&"é".repeat(400), 300);
        let inner = long.strip_prefix('`').unwrap().strip_suffix('`').unwrap();
        assert!(inner.ends_with('…'), "{long}");
        assert!(inner.len() <= 300 + '…'.len_utf8());
        // A tool name over 64 KiB is cut to 128 bytes.
        let huge = script_call_line(ScriptSource::Agent, &"t".repeat(65_536), &json!({}), "w");
        assert!(huge.len() < 300, "{}", huge.len());
    }
}
