//! HTTP bodies shared by the hub, the worker and the client (SPEC §5.1, §6).
//!
//! Requests ignore unknown fields, so an older hub accepts a newer worker's body.
//! Wire examples: `examples/wire/api.*.json`.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::client_frame::SessionSummary;
use crate::event::{CostTokens, SessionState};
use crate::frame::{
    HeldBy, LockedBy, PermissionMode, ProcessState, Runtime, SlashCommand, TitleSource,
};

/// A session as `GET /api/sessions/{id}`, the session list and `POST .../sessions` return
/// it (SPEC §3 Session, §6). `state`, `queue_len`, `last_read_seq` and `unread` are computed
/// by the hub for the requesting user (SPEC §17.1).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Session {
    pub id: Uuid,
    pub project_id: Uuid,
    pub owner_id: Uuid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_id: Option<Uuid>,
    pub cwd: String,
    pub title: String,
    /// Who set `title`; absent from older hubs, read as `default`.
    #[serde(default)]
    pub title_source: TitleSource,
    pub slug: String,
    pub agent: Agent,
    pub auto_approve: bool,
    pub wake_on_send: bool,
    pub locked_by: LockedBy,
    pub last_seq: u64,
    pub archived: bool,
    /// When the session was archived (T50); absent for a live session and for one archived
    /// before hub migration `0026`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived_at: Option<DateTime<Utc>>,
    pub state: SessionState,
    pub queue_len: u64,
    pub last_read_seq: u64,
    /// Same rule as [`SessionSummary::unread`].
    pub unread: u64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    /// The service session of worker `worker_id` (SPEC §10.2): no agent (`runtime: none`),
    /// no input, not archived; the client lists it under "Workers". Sent only when true.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub system: bool,
    /// A live process outside hqc holds the transcript open (SPEC §9.3): the session is
    /// `locked_vscode` and cannot be taken over until it is closed there. Absent otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held_by: Option<HeldBy>,
    /// Slash commands of the session's runtime, without the `/`, as the worker last reported
    /// them (`session.state.commands`, SPEC §5.4); the client completes `/` with them. Absent
    /// until a process of the session has reported a list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commands: Option<Vec<String>>,
    /// The commands of `commands`, in the same order, with what the runtime says of each
    /// (`session.state.command_info`, since SPEC 0.162); the client shows them in the `/`
    /// list. Only in an answer about one session, not in the lists (`GET /api/sessions`,
    /// `GET /api/projects/{id}/sessions`): kilobytes per session there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command_info: Option<Vec<SlashCommand>>,
    /// The session whose agent started this one with `hqc_spawn` (SPEC §7), while it exists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spawned_by: Option<SpawnedBy>,
    /// The permission mode hqc asks the worker for (T38, SPEC §3 Session): set on creation
    /// or by `PATCH`; absent — the worker's `[permissions] mode`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<PermissionMode>,
    /// The mode the session's agent runs in, as its worker last reported it
    /// (`session.state.permission_mode`); what the client shows. Absent until reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_permission_mode: Option<PermissionMode>,
    /// How many subagents the session's agent runs now, as its worker last reported it
    /// (`session.state.subagents`, since SPEC 0.68). Absent — 0.
    #[serde(default, skip_serializing_if = "crate::frame::is_zero")]
    pub subagents: u32,
    /// How many background tasks the runtime lists for the session's agent now, as its
    /// worker last reported it (`session.state.background_tasks`, since SPEC 0.104). Absent
    /// — 0.
    #[serde(default, skip_serializing_if = "crate::frame::is_zero")]
    pub background_tasks: u32,
    /// Every subagent and background task counted in `subagents` and `background_tasks` has
    /// its long-run notes off, as its worker last reported it
    /// (`session.state.background_quiet`, since SPEC 0.374; kept in the hub's memory).
    /// Absent — false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub background_quiet: bool,
    /// The output tokens per second of the session's agent and its subagents, as its worker
    /// last sent them (`tokens.rate`, kept in the hub's memory). Absent — 0.
    #[serde(default, skip_serializing_if = "crate::frame::is_zero")]
    pub output_per_s: u32,
    /// The calls the session's agent runs in the foreground now and can move to the background
    /// (`POST .../background`), by `call_id`, as its worker last reported them
    /// (`session.state.foreground_calls`, since SPEC 0.125). Absent — none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub foreground_calls: Vec<String>,
    /// What the session's agent waits on now, as its worker last reported it
    /// (`session.state.activity`, since SPEC 0.179), kept in the hub's memory until the turn
    /// ends. Absent — none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity: Option<crate::frame::Activity>,
    /// The absolute directory the session's agent works in now when it is not the session's
    /// work directory, as its worker last reported it (`session.state.agent_cwd`, since SPEC
    /// 0.267), kept in the hub's memory while the agent runs. Absent — the work directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_cwd: Option<String>,
    /// The choices the session's agent offers for its model and thinking level, as its worker
    /// last reported them (`session.state.agent_options`, since SPEC 0.281), kept in the hub's
    /// memory while the agent runs. Absent — none (no ACP agent runs, or it offers none).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agent_options: Vec<crate::frame::AgentOption>,
    /// When the requesting user made the session a favorite (`PUT .../favorite`); favorites
    /// are per user. Absent — not a favorite.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub favorite_at: Option<DateTime<Utc>>,
    /// When the requesting user muted the session (`PUT .../mute`); mutes are per user. Absent
    /// — not muted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub muted_at: Option<DateTime<Utc>>,
    /// When the requesting user last sent the session a message through the input route, else
    /// when the session was made (created, spawned, a room or a fork); per user. Opening the chat
    /// does not move it. The project bar's Recent and the session list follow it. Absent —
    /// neither (a session the mirror imported, a worker's service session, one made before the
    /// hub kept this time and never written to).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_at: Option<DateTime<Utc>>,
    /// When the session was paused (`POST .../pause`, since SPEC 0.160), then, once the hub
    /// itself stops the agent for the pause (at once, or at the end of the turn that ran), when
    /// it did; a process that ends another way keeps the time of the pause (SPEC §17.3).
    /// Absent — not paused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paused_at: Option<DateTime<Utc>>,
    /// The mode of a room (SPEC §7.1.1, since 0.172): a session with no worker and no agent
    /// (`runtime: none`) whose agents are sessions of their own. Present only on a room.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub room_mode: Option<RoomMode>,
    /// The room an agent's session belongs to (SPEC §7.1.1, since 0.172). Absent on other
    /// sessions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub room_id: Option<Uuid>,
    /// The session that decides this session's permission requests instead of the owner (since
    /// SPEC 0.300); the mode is `ask` meanwhile. Absent — none. A deleted approver stays, with
    /// `address` and `title` absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approver: Option<ApproverInfo>,
    /// How many sessions that are not archived give their permission requests to this one (since
    /// SPEC 0.300). Absent — 0.
    #[serde(default, skip_serializing_if = "crate::frame::is_zero")]
    pub approver_for: u32,
    /// The move of the session to another worker that is under way or has failed, as the hub
    /// keeps it in memory. Absent — none.
    #[serde(default, rename = "move", skip_serializing_if = "Option::is_none")]
    pub r#move: Option<SessionMove>,
    /// The trigger the session is armed with (since SPEC 0.354, `hqc_trigger`). Absent — none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger: Option<SessionTrigger>,
}

/// `trigger` of a session (SPEC §3 SessionTrigger, §16): what wakes it, and whether a run is
/// under way. Never its URL, which only the hub's answer to `hqc_trigger` carries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct SessionTrigger {
    pub kind: TriggerKind,
    /// The 5-field pattern that wakes it too; absent — none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cron: Option<String>,
    /// The IANA time zone of `cron`; absent without one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timezone: Option<String>,
    /// The next run of `cron`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_run: Option<DateTime<Utc>>,
    /// A run is under way: from its start until the session is quiet with the memory saved or
    /// given up on.
    pub running: bool,
}

/// What wakes a trigger: `hook`, a `POST` to its URL (every trigger has one, a `cron` comes on
/// top of it).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum TriggerKind {
    Hook,
}

/// `move` of a session: where a move to another worker has got to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct SessionMove {
    pub to_worker_id: Uuid,
    pub to_worker: String,
    /// The folder on the new worker.
    pub path: String,
    pub step: MoveStep,
    /// With `copying`: the bytes that went up to the hub and down to the new worker together.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bytes_done: Option<u64>,
    /// With `copying`: twice the size of the conversation file, once up and once down.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bytes_total: Option<u64>,
    /// With `failed`: why.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// With `failed`: the step that failed, never `failed` itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed_at: Option<MoveStep>,
}

/// A step of a move to another worker, in order: the agent stops on the old worker (`waiting`),
/// the file goes up and down (`copying`), the session has switched and the agent starts on the
/// new worker (`starting`); `failed` is the end of a move that did not get through.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum MoveStep {
    Waiting,
    Copying,
    Starting,
    Failed,
}

/// `approver` of a session (SPEC 0.300): its id, and its address and title unless it was deleted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct ApproverInfo {
    pub id: Uuid,
    #[serde(default)]
    pub address: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
}

/// How a room's agents wake (SPEC §7.1.1, since 0.172): in `conversation` the owner's message
/// and every agent's post wake the room's other agents; in `council` only the owner's message
/// wakes them, and each sees the posts since its last turn with its next input.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum RoomMode {
    Conversation,
    Council,
}

impl RoomMode {
    pub fn as_str(self) -> &'static str {
        match self {
            RoomMode::Conversation => "conversation",
            RoomMode::Council => "council",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        [Self::Conversation, Self::Council]
            .into_iter()
            .find(|m| m.as_str() == s)
    }
}

/// `spawned_by` of a session: the spawning session and its address
/// (`<project-slug>/<session-slug>`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct SpawnedBy {
    pub session_id: Uuid,
    pub address: String,
}

impl Session {
    /// The line of `summary` / `session.summary` (SPEC §6).
    pub fn summary(&self) -> SessionSummary {
        SessionSummary {
            session_id: self.id,
            project_id: self.project_id,
            title: self.title.clone(),
            state: self.state,
            queue_len: self.queue_len,
            unread: self.unread,
            last_seq: self.last_seq,
            last_read_seq: self.last_read_seq,
            updated_at: Some(self.updated_at),
            held_by: self.held_by.clone(),
            permission_mode: self.permission_mode,
            effective_permission_mode: self.effective_permission_mode,
            subagents: self.subagents,
            background_tasks: self.background_tasks,
            background_quiet: self.background_quiet,
            output_per_s: self.output_per_s,
            foreground_calls: self.foreground_calls.clone(),
            activity: self.activity.clone(),
            agent_cwd: self.agent_cwd.clone(),
            agent_options: self.agent_options.clone(),
            favorite_at: self.favorite_at,
            muted_at: self.muted_at,
            input_at: self.input_at,
            paused_at: self.paused_at,
            // Named always, `null` for none: a client that has an approver learns it is gone.
            approver: Some(self.approver.clone()),
            approver_for: Some(self.approver_for),
            r#move: self.r#move.clone(),
            trigger: self.trigger.clone(),
        }
    }
}

/// The agent embedded in a session (SPEC §3 Agent).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Agent {
    pub runtime: Runtime,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acp_agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Settings of the agent other than its model the user chose, category -> value (since SPEC
    /// 0.281, `PATCH .../sessions/{id} {agent_config}`; ACP: `thought_level`). Absent when
    /// empty: the agent's defaults.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub agent_config: std::collections::BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_session_id: Option<String>,
    pub process_state: ProcessState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_prompt: Option<String>,
    #[serde(default)]
    pub disallowed_tools: Vec<String>,
    pub start_failures: u32,
    /// The model provider the agent runs on (since SPEC 0.144); absent — the runtime's own
    /// endpoint and `model`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<ProviderRef>,
    /// The owner gave the agent their Chrome (since SPEC 0.148, `PATCH .../sessions/{id}
    /// {browser}`); absent — no browser.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub browser: bool,
}

/// The provider of a session's agent, as the session object names it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct ProviderRef {
    pub id: Uuid,
    pub label: String,
}

/// A model provider of the owner (SPEC §3 Provider, §6, since 0.144): `GET /api/providers`,
/// the reply to `POST` and `PATCH`. Any worker runs it (since 0.370); one whose `worker.toml`
/// has `[providers.<name>]` with this `base_url` gives it the key.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct ModelProvider {
    pub id: Uuid,
    pub name: String,
    pub label: String,
    pub base_url: String,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_tokens: Option<u32>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// `GET /api/providers`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct ProviderList {
    pub providers: Vec<ModelProvider>,
}

/// `POST /api/providers` and `PATCH /api/providers/{id}`: every field (a `PATCH` replaces
/// them all).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct ProviderRequest {
    pub name: String,
    pub label: String,
    pub base_url: String,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_tokens: Option<u32>,
}

/// A remote MCP server the owner keeps on the hub (SPEC 0.235, iteration 7): `GET
/// /api/mcp/servers`. Header values are never sent back, only their names.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct McpServer {
    pub id: Uuid,
    /// The key the agents' CLI names its tools by: `mcp__<name>__<tool>`.
    pub name: String,
    pub url: String,
    pub header_names: Vec<String>,
    pub timeout_s: u32,
    /// Every project of the owner gets it; else `project_ids`.
    pub all_projects: bool,
    pub project_ids: Vec<Uuid>,
    /// `ok`, `failing` (see `last_error`) or `unknown` (not reached yet).
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    /// The names of its tools, as it last listed them.
    pub tools: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,
    /// `headers` or `oauth` (SPEC 0.235, T65).
    #[serde(default = "headers_auth")]
    pub auth: String,
    /// With `oauth`: the hub holds a token for it.
    #[serde(default)]
    pub signed_in: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth_client_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth_scope: Option<String>,
}

fn headers_auth() -> String {
    "headers".into()
}

/// `POST /api/mcp/servers/{id}/sign_in`: the page to sign in on, opened in the browser.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct McpSignIn {
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct McpServerList {
    pub servers: Vec<McpServer>,
    /// The MCP servers of the owner's workers (SPEC 0.262, iteration 9), by name, as their last
    /// `hello` named them per environment: kept in `worker.toml`, shown read-only.
    #[serde(default)]
    pub local: Vec<LocalMcpServer>,
}

/// An MCP server a worker's `worker.toml` declares for one of its environments (SPEC 0.262).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct LocalMcpServer {
    pub name: String,
    pub worker_id: Uuid,
    pub worker_name: String,
    pub environment: String,
}

/// A skill or an agent the owner keeps on the hub (SPEC 0.245, iteration 8; agents 0.315):
/// `GET /api/skills`. The content is the hub's normalized archive, whose sha256 sessions get in
/// `session.start.skills` or `session.start.agents`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Skill {
    pub id: Uuid,
    /// A skill or an agent; a name is unique within its kind.
    #[serde(default)]
    pub kind: crate::skills::SkillKind,
    /// The name the agents' CLI knows it by: `hqc:<name>`, and for a skill also `/<name>`.
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Its frontmatter's `allowed-tools`.
    #[serde(default)]
    pub allowed_tools: Vec<String>,
    pub sha256: String,
    /// Unpacked, in bytes.
    pub size: u64,
    pub files: u32,
    /// Every project of the owner gets it; else `project_ids`.
    pub all_projects: bool,
    pub project_ids: Vec<Uuid>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct SkillList {
    pub skills: Vec<Skill>,
}

/// A file of a skill: `GET /api/skills/{id}/files`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct SkillFile {
    pub path: String,
    pub size: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub executable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct SkillFiles {
    pub files: Vec<SkillFile>,
}

/// `PATCH /api/skills/{id}`: an absent field stays as it is.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct SkillRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub all_projects: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_ids: Option<Vec<Uuid>>,
}

/// `POST /api/skills/from_artifact` (SPEC 0.405): the skill or the agent in an artifact of the
/// owner. `name` is the name it has there; another one is refused, so the card that asks the
/// owner about an agent's call names what the call replaces. A skill that has no name there
/// (`SKILL.md` at the top without one) takes `name`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct SkillFromArtifact {
    pub artifact_id: Uuid,
    pub name: String,
    #[serde(default)]
    pub kind: crate::skills::SkillKind,
}

/// One header of a server, as the owner gives it; the value is write-only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct McpHeader {
    pub name: String,
    pub value: String,
}

/// `POST /api/mcp/servers` and `PATCH /api/mcp/servers/{id}`. In a `PATCH` an absent field
/// stays as it is, and `headers` replaces all of them.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct McpServerRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub headers: Option<Vec<McpHeader>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_s: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub all_projects: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_ids: Option<Vec<Uuid>>,
    /// `headers` (the default) or `oauth`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth: Option<String>,
    /// With `oauth`, a client registered by hand at the authorization server; absent: the hub
    /// registers itself where the server offers it. The secret is write-only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth_client_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth_client_secret: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth_scope: Option<String>,
}

/// `GET /api/projects/{id}/sessions`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct SessionList {
    pub sessions: Vec<Session>,
}

/// The order of a project's session list (T50, SPEC §6): `GET` and `PUT
/// /api/projects/{id}/session_order`, per user and project.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum SessionOrderMode {
    /// Needs you / Running / Idle.
    #[default]
    State,
    /// Today / Yesterday / Earlier.
    Recent,
    /// `session_ids` as the user arranged them.
    Custom,
}

impl SessionOrderMode {
    pub fn as_str(self) -> &'static str {
        match self {
            SessionOrderMode::State => "state",
            SessionOrderMode::Recent => "recent",
            SessionOrderMode::Custom => "custom",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        [Self::State, Self::Recent, Self::Custom]
            .into_iter()
            .find(|m| m.as_str() == s)
    }
}

/// The reply of `GET`/`PUT /api/projects/{id}/session_order`: every unarchived session of
/// the project (the service sessions aside) in the user's order, those not placed yet first,
/// newest first.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct SessionOrder {
    pub mode: SessionOrderMode,
    pub session_ids: Vec<Uuid>,
    /// The user's sections of the list (since SPEC 0.280), in their order; a session in none
    /// is listed above them.
    #[serde(default)]
    pub sections: Vec<SessionSection>,
}

/// The most sections a user keeps in one project's list (SPEC §6).
pub const MAX_SESSION_SECTIONS: usize = 50;
/// The longest name of a section, in characters (SPEC §6).
pub const MAX_SECTION_NAME: usize = 64;

/// A section of a project's session list (SPEC §6, since 0.280): a named folder of the user's,
/// one level deep. `session_ids` are its unarchived sessions in the order of `session_ids` of
/// the [`SessionOrder`]; a session is in one section at most.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct SessionSection {
    pub id: Uuid,
    pub name: String,
    pub session_ids: Vec<Uuid>,
}

/// A section in `PUT /api/projects/{id}/session_order`: without `id` a new one, which the
/// hub gives an id.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct PutSessionSection {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<Uuid>,
    pub name: String,
    #[serde(default)]
    pub session_ids: Vec<Uuid>,
}

/// `PUT /api/projects/{id}/session_order`: either field or both. Ids that are not unarchived
/// sessions of the project are ignored; the project's sessions missing from the list go first.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct PutSessionOrder {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<SessionOrderMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_ids: Option<Vec<Uuid>>,
    /// Since SPEC 0.280: every section of the list, in order; it replaces the stored ones.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sections: Option<Vec<PutSessionSection>>,
}

/// `PUT /api/me/project_order` (since SPEC 0.64): the user's projects in the order of the
/// project bar. Ids that are not the user's projects are ignored; projects missing from the
/// list go last, oldest first.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct PutProjectOrder {
    pub project_ids: Vec<Uuid>,
}

/// `POST /api/projects/{id}/sessions`. Without `workspace_id` the project's
/// `default_workspace_id`; with only `worker_id` a workspace of the project on that worker
/// (SPEC §6, §13.4). `cwd` is relative to the workspace, `.` by default.
/// With `isolation: "worktree"` (since SPEC 0.265) the session starts in a new `ephemeral`
/// worktree of that workspace, as `hqc_spawn` makes one (T47): on `branch`, `hqc/session-N`
/// after the session when absent, new from `base` (the origin's `HEAD` when absent), or the
/// existing `branch` with `existing_branch`. The request waits until the worker made it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct CreateSessionRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default)]
    pub auto_approve: bool,
    /// Absent: the worker's `[permissions] mode` (T38). `auto` and `allow_all` only from the
    /// worker owner.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<PermissionMode>,
    /// A provider of the owner (since SPEC 0.144); absent — the runtime's own endpoint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<Uuid>,
    /// `worktree` (since SPEC 0.265): the session works in a new ephemeral worktree.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub isolation: Option<String>,
    /// With isolation: the worktree's branch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// With isolation, for a new branch: what it starts from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    /// With isolation: check out `branch`, which exists, instead of creating it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub existing_branch: bool,
    /// Absent: Claude Code. `acp` (SPEC §8.2, iteration 10) with `acp_agent`, an agent the
    /// session's worker named in `hello`; `codex` (SPEC §8.6) when the worker named Codex.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime: Option<crate::frame::Runtime>,
    /// With `runtime: acp`: the agent's name from the worker's `worker.toml`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acp_agent: Option<String>,
    /// A session (id, or address `<project-slug>/<session-slug>`) of the worker owner on their
    /// machine that decides the new session's permission requests (since SPEC 0.300); the mode
    /// is `ask`, so not together with `permission_mode`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approver: Option<String>,
}

/// `POST /api/projects/{id}/rooms` (SPEC §6, §7.1.1, since 0.172): a room and a session for
/// each of `agents` (at least one), all in one workspace and folder, chosen as for
/// [`CreateSessionRequest`], in `permission_mode`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct CreateRoomRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub mode: RoomMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<PermissionMode>,
    pub agents: Vec<RoomAgent>,
}

/// An agent of [`CreateRoomRequest`]: its name, the title of its session (absent or empty — its
/// model's or provider's label), its model (absent or empty — the runtime's default) or
/// provider, its runtime and ACP agent (since SPEC 0.327), as for [`CreateSessionRequest`], and
/// the system prompt its runtime gets (SPEC §7.1.1: `--append-system-prompt` for Claude Code,
/// developer instructions for Codex, the first prompt's head for an ACP agent).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct RoomAgent {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_prompt: Option<String>,
    /// Absent: Claude Code; `acp` with `acp_agent`, or `codex` (since SPEC 0.327).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime: Option<crate::frame::Runtime>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acp_agent: Option<String>,
}

/// A project (SPEC §3 Project, §6): `GET /api/projects/{id}`, an element of the list, the
/// reply to `POST` and `PATCH`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Project {
    pub id: Uuid,
    pub owner_id: Uuid,
    pub name: String,
    /// Unique per owner, kept on rename.
    pub slug: String,
    #[serde(default)]
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_workspace_id: Option<Uuid>,
    /// The user's implicit project: neither deleted nor renamed.
    pub is_personal: bool,
    /// The stored color, or one picked by a hash of `id` (T49).
    pub color: ProjectColor,
    /// Absent: the client shows the first letters of the name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<ProjectIcon>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    /// As in the session object: when the requesting user made the project a favorite.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub favorite_at: Option<DateTime<Utc>>,
    /// Since when the project is archived: not in `GET /api/projects`, only with `?archived=1`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived_at: Option<DateTime<Utc>>,
    /// The texts the chat's quick-message button sends to the agent, in the user's order.
    #[serde(default)]
    pub quick_messages: Vec<String>,
}

/// A project's color (SPEC §3 Project, T49): the names of the client's `theme.ts`. No
/// yellows: amber means "waiting for you" in every project.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum ProjectColor {
    Teal,
    Plum,
    Blue,
    Rose,
    Moss,
    Coral,
    Cyan,
    Slate,
}

impl ProjectColor {
    pub const ALL: [ProjectColor; 8] = [
        ProjectColor::Teal,
        ProjectColor::Plum,
        ProjectColor::Blue,
        ProjectColor::Rose,
        ProjectColor::Moss,
        ProjectColor::Coral,
        ProjectColor::Cyan,
        ProjectColor::Slate,
    ];

    /// The default of a project that has none: FNV-1a over the id's bytes, modulo 8.
    pub fn of_id(id: Uuid) -> Self {
        let mut h: u32 = 0x811c_9dc5;
        for b in id.as_bytes() {
            h ^= u32::from(*b);
            h = h.wrapping_mul(0x0100_0193);
        }
        Self::ALL[(h % 8) as usize]
    }

    pub fn as_str(self) -> &'static str {
        match self {
            ProjectColor::Teal => "teal",
            ProjectColor::Plum => "plum",
            ProjectColor::Blue => "blue",
            ProjectColor::Rose => "rose",
            ProjectColor::Moss => "moss",
            ProjectColor::Coral => "coral",
            ProjectColor::Cyan => "cyan",
            ProjectColor::Slate => "slate",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.as_str() == s)
    }
}

/// A project's icon (SPEC §3 Project, T49). `image` is uploaded with `PUT
/// /api/projects/{id}/icon`; its `url` (`/api/projects/{id}/icon?v=<hash>`) changes with the
/// image, so it may be cached for good.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ProjectIcon {
    Emoji {
        value: String,
    },
    /// 1–2 characters, upper case.
    Letters {
        value: String,
    },
    Image {
        #[serde(default)]
        url: String,
    },
}

/// The app's base palette (SPEC §3 User, T49), the same on every device of the user: three
/// dark ones and their light counterparts (since 0.88).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum Theme {
    #[default]
    Warm,
    Graphite,
    Contrast,
    WarmLight,
    GraphiteLight,
    ContrastLight,
}

impl Theme {
    pub fn as_str(self) -> &'static str {
        match self {
            Theme::Warm => "warm",
            Theme::Graphite => "graphite",
            Theme::Contrast => "contrast",
            Theme::WarmLight => "warm_light",
            Theme::GraphiteLight => "graphite_light",
            Theme::ContrastLight => "contrast_light",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        [
            Theme::Warm,
            Theme::Graphite,
            Theme::Contrast,
            Theme::WarmLight,
            Theme::GraphiteLight,
            Theme::ContrastLight,
        ]
        .into_iter()
        .find(|t| t.as_str() == s)
    }
}

/// How dense the client draws everything (SPEC §3 User), the same on every device of the user:
/// `compact` — the feed across the chat column in one column, the system font, a line per
/// session and the projects' names on the project bar; `spacious` — none of that.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum Look {
    Compact,
    #[default]
    Spacious,
}

impl Look {
    pub fn as_str(self) -> &'static str {
        match self {
            Look::Compact => "compact",
            Look::Spacious => "spacious",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        [Look::Compact, Look::Spacious]
            .into_iter()
            .find(|l| l.as_str() == s)
    }
}

/// How the feed draws the agent's thinking (SPEC §3 User), the same on every device of the
/// user: `separate` — each thinking on a line of its own, splitting a run of tool calls;
/// `folded` — everything between the agent's texts folds into one run of tool calls, its
/// thinking inside; `hidden` — no thinking in the feed, the agent's texts and calls only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum FeedThinking {
    #[default]
    Separate,
    Folded,
    Hidden,
}

impl FeedThinking {
    pub fn as_str(self) -> &'static str {
        match self {
            FeedThinking::Separate => "separate",
            FeedThinking::Folded => "folded",
            FeedThinking::Hidden => "hidden",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        [
            FeedThinking::Separate,
            FeedThinking::Folded,
            FeedThinking::Hidden,
        ]
        .into_iter()
        .find(|t| t.as_str() == s)
    }
}

/// The order of the project bar (SPEC §3 User), the same on every device of the user, the
/// favorite projects first in each: `custom` — the user's own (`PUT /api/me/project_order`);
/// `name` — by the shown name; `recent` — by the latest activity of the project's sessions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum ProjectSort {
    #[default]
    Custom,
    Name,
    Recent,
}

impl ProjectSort {
    pub fn as_str(self) -> &'static str {
        match self {
            ProjectSort::Custom => "custom",
            ProjectSort::Name => "name",
            ProjectSort::Recent => "recent",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        [ProjectSort::Custom, ProjectSort::Name, ProjectSort::Recent]
            .into_iter()
            .find(|o| o.as_str() == s)
    }
}

/// `GET /api/projects`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct ProjectList {
    pub projects: Vec<Project>,
}

/// `POST /api/projects`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct CreateProject {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// `PATCH /api/projects/{id}`: only the fields present change. `default_workspace_id` must
/// be a workspace of this project.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct PatchProject {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_workspace_id: Option<Uuid>,
    /// T49; the personal project may change it too.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<ProjectColor>,
    /// `emoji` or `letters`; either drops a stored image. An `image` is set only by `PUT
    /// /api/projects/{id}/icon` (here: `422`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<ProjectIcon>,
    /// Replaces the whole list of quick messages.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quick_messages: Option<Vec<String>>,
}

/// A workspace (SPEC §3 Workspace): a folder on a worker that belongs to one project.
/// `path` is the canonical path the worker reported in `fs.stat` (for a clone: in
/// `workspace.created`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Workspace {
    pub id: Uuid,
    pub project_id: Uuid,
    pub worker_id: Uuid,
    pub path: String,
    #[serde(default)]
    pub label: String,
    pub environment: String,
    /// `dir` | `clone` (since SPEC 0.58, T45) | `worktree` (since 0.59, T46).
    pub kind: String,
    /// A worktree's origin: the git workspace of the same project and worker it was made from
    /// (T46).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_workspace_id: Option<Uuid>,
    /// The branch a clone was asked for, or the worktree's branch (T46).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// A worktree `hqc_spawn` made for the session it started (T47).
    pub ephemeral: bool,
    /// An ephemeral workspace that is ready and has no session that is not archived: shown
    /// for deletion, never deleted automatically (T47, SPEC §13.2). Computed by the hub.
    #[serde(default)]
    pub marked_for_deletion: bool,
    pub created_by_hqc: bool,
    pub mirror_enabled: bool,
    /// How many hqc allow rules the folder has (since SPEC 0.52, T48).
    #[serde(default)]
    pub hqc_rules: u32,
    /// `ready`, or for a folder hqc makes (T45) `creating` until the worker answers and
    /// `failed` when it could not (the reason in `error`).
    #[serde(default)]
    pub state: WorkspaceState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// The worker reported the folder gone from its disk (SPEC 0.282): no session starts in it
    /// until the worker sees the folder again. Absent when `false`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub missing: bool,
    /// The web page of the repository the folder is a clone of, as its worker last reported it
    /// (`Ack.repository`). Absent when it reported none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// `Workspace.state` (T45, SPEC §3 Workspace).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceState {
    /// The worker is making the folder (a clone runs).
    Creating,
    #[default]
    Ready,
    /// The worker could not make it; only the record is left.
    Failed,
}

impl WorkspaceState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Creating => "creating",
            Self::Ready => "ready",
            Self::Failed => "failed",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "creating" => Some(Self::Creating),
            "ready" => Some(Self::Ready),
            "failed" => Some(Self::Failed),
            _ => None,
        }
    }
}

/// `GET /api/workspaces/{id}/inspect` (T45): the worker's `workspace.inspect` of a folder hqc
/// created, for the confirmation before it is deleted.
pub type WorkspaceInspection = crate::frame::WorkspaceInspectResult;

/// One of hqc's allow rules of a workspace (T48, SPEC §3 Workspace).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct WorkspaceRule {
    pub id: Uuid,
    /// As [`crate::rules`] reads it.
    pub rule: String,
    pub created_at: DateTime<Utc>,
}

/// `GET /api/workspaces/{id}/rules`, and the answer to `POST` (the whole list, newest first).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct WorkspaceRuleList {
    pub rules: Vec<WorkspaceRule>,
}

/// `POST /api/workspaces/{id}/rules`: rules to add; ones the folder has already are kept as
/// they are.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct AddWorkspaceRules {
    pub rules: Vec<String>,
}

/// `POST /api/sessions/{id}/secrets` (since SPEC 0.147, §6): a secret or an ssh key for the
/// session's running agent, passed to its worker in `secret.put` and kept by the hub nowhere.
/// `request_id` answers the agent's `hqc_secret` (its `kind` and `name` must be the
/// request's). Exactly one of `value` and `vault` (the Vaultwarden entry the worker reads the
/// value from); `vault_field`, only with `vault`, the field of that entry to read instead of its
/// password. Unknown fields are refused, so a misspelt `remember` is not a
/// silent no.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct SecretRequest {
    pub kind: crate::frame::SecretKind,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<crate::frame::SecretValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vault: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vault_field: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub passphrase: Option<crate::frame::SecretValue>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub remember: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
}

impl std::fmt::Debug for SecretRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SecretRequest")
            .field("kind", &self.kind)
            .field("name", &self.name)
            .field("value", &self.value)
            .field("vault", &self.vault)
            .field("vault_field", &self.vault_field)
            .field("remember", &self.remember)
            .field("request_id", &self.request_id)
            .finish_non_exhaustive()
    }
}

/// The answer to `POST /api/sessions/{id}/secrets`: what the worker told the agent's side,
/// never the value. The client puts `note` into the message being written.
pub type SecretGiven = crate::frame::SecretOutcome;

/// The answer to `POST /api/sessions/{id}/secrets/{secret_id}/value` (since SPEC 0.346): the
/// secret the agent shared, for the owner's clipboard. `Debug` shows its length only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct SharedSecretValue {
    pub value: crate::frame::SecretValue,
}

/// `GET /api/workspaces/{id}/keys` (since SPEC 0.147): the ssh keys its worker keeps for it.
pub type WorkspaceKeyList = crate::frame::WorkspaceKeysResult;

/// `GET /api/sessions/{id}/vault`: the entries of the Vaultwarden of the session's worker.
pub type VaultEntryList = crate::frame::VaultListResult;

/// `GET /api/workspaces/{id}/permissions?command=|tool=`: the worker's
/// `permissions.inspect` (SPEC §5.3, §6).
pub type WorkspacePermissions = crate::frame::InspectResult;

/// `GET /api/workspaces?project_id=`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct WorkspaceList {
    pub workspaces: Vec<Workspace>,
}

/// `POST /api/workspaces`: an existing folder (`kind: dir`, the default), a new one the
/// worker clones into (`kind: clone` with `url` and `branch?`, T45) or a worktree of a git
/// workspace (`kind: worktree` with `origin_workspace_id`, `branch`, `new_branch`, T46; `path`
/// may be left empty for `<origin-parent>/<origin-name>-<branch>`). The hub checks the path
/// (for a new folder: its parent) with `fs.stat` on the worker, which must be online (`409
/// worker_offline`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct CreateWorkspace {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    pub project_id: Uuid,
    pub worker_id: Uuid,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_workspace_id: Option<Uuid>,
    /// A worktree on a branch it creates from the origin's `HEAD` (T46).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub new_branch: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// A `dir` that is missing is made by the worker (since SPEC 0.64; `fs.stat` `create`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub create: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// A worktree's new branch starts from this branch, tag or commit instead of the origin's
    /// `HEAD` (since SPEC 0.265; only with `new_branch`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
}

/// `PATCH /api/workspaces/{id}`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct PatchWorkspace {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Switch the mirror of the workspace's Claude Code sessions (T21, SPEC §9.2); the hub
    /// sends the worker `mirror.set`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mirror_enabled: Option<bool>,
}

/// `409 workspace_conflict`: on one worker a folder belongs to one project, so the new path
/// may not equal, lie inside or contain an existing workspace (SPEC §3 Workspace).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct WorkspaceConflict {
    /// `workspace_conflict`.
    pub error: String,
    pub message: String,
    pub existing_workspace_id: Uuid,
    pub existing_project_id: Uuid,
    pub existing_path: String,
}

/// `GET /api/workers/{id}/dirs?path=`: the worker's `fs.list_dirs` (SPEC §5.3, §6).
pub type DirList = crate::frame::FsListDirsResult;

/// `GET /api/workers/{id}/candidates`: the worker's `workspace.list_candidates` (SPEC §9.1).
pub type CandidateList = crate::frame::CandidatesResult;

/// `POST /api/workspaces` as the hub reads it (SPEC §9.1): [`CreateWorkspace`] plus
/// `mirror_enabled`, on by default since T21 (`false` turns it off). With it the hub sends the
/// worker `mirror.set` and the worker imports the folder's transcripts.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct CreateWorkspaceImport {
    #[serde(flatten)]
    pub workspace: CreateWorkspace,
    #[serde(default = "mirror_by_default")]
    pub mirror_enabled: bool,
}

/// New workspaces are mirrored unless the request says otherwise (T21).
fn mirror_by_default() -> bool {
    true
}

/// `GET /api/sessions/{id}/events`: stored events as raw JSON, oldest first.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct EventPage {
    pub events: Vec<serde_json::Value>,
    pub last_seq: u64,
}

/// `GET /api/sessions/{id}/own_messages?after_seq=` (since SPEC 0.389): the messages the owner
/// wrote in the session, oldest first.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct OwnMessages {
    pub messages: Vec<OwnMessage>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct OwnMessage {
    pub seq: i64,
    pub ts: DateTime<Utc>,
    /// Its first [`OWN_MESSAGE_CHARS`] characters.
    pub text: String,
    /// The text is longer; the event at `seq` has all of it. Absent when false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cut: bool,
}

/// How much of a text [`OwnMessage`] carries, in characters.
pub const OWN_MESSAGE_CHARS: i32 = 600;

/// `GET /api/sessions/{id}/subagents/{task_id}/history` (since SPEC 0.181): the worker's
/// `session.subagent_history`.
pub type SubagentHistoryPage = crate::frame::SubagentHistoryResult;

/// `GET /api/search` (SPEC §15): hits best first; `next_cursor` fetches the next page
/// (`&cursor=`), absent on the last one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct SearchPage {
    pub results: Vec<SearchHit>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
    /// The words of this page's hits the query found besides the words typed: their other
    /// forms, the similar words of a fuzzy query; lowercased, most frequent first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub also: Vec<String>,
    /// The hits of the whole query by kind, on the first page only (without `cursor`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub counts: Option<SearchCounts>,
}

/// `GET /api/usage?period=&tz=` (SPEC §6 "Usage"): what the owner's sessions spent and how long
/// their agents worked over a period.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct UsageReport {
    pub step: UsageStep,
    /// The start of each column, oldest first; the last one is the current hour, day, week or
    /// month.
    pub columns: Vec<DateTime<Utc>>,
    /// The projects of `sessions`, by name.
    pub projects: Vec<UsageProject>,
    /// The sessions of `cells`.
    pub sessions: Vec<UsageSession>,
    /// One per session and column it did something in.
    pub cells: Vec<UsageCell>,
    /// One per model of the whole period.
    pub models: Vec<UsageModel>,
    /// One per model and column it spent something in.
    pub model_cells: Vec<UsageModelCell>,
    /// The whole period by the hour of the day in the time zone asked for, 24 of them.
    pub hours: Vec<UsageHour>,
}

/// How long one column of a [`UsageReport`] is, in the time zone asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum UsageStep {
    Hour,
    Day,
    Week,
    Month,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct UsageProject {
    pub id: Uuid,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct UsageSession {
    pub id: Uuid,
    /// Index in `projects`.
    pub project: usize,
    /// The session's title, else its slug.
    pub title: String,
}

/// What one session spent and how long its agent worked in one column.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct UsageCell {
    /// Index in `sessions`.
    pub session: usize,
    /// Index in `columns`.
    pub column: usize,
    /// At API prices, without what a model whose price is not known spent.
    pub cost_usd: f64,
    /// Of every kind, summed.
    pub tokens: u64,
    pub work_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct UsageModel {
    /// Absent when the runtime did not name it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    pub tokens: CostTokens,
    /// At API prices; absent for a model whose price is not known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
    /// `cost_usd` by what it was paid for. A cost with no tokens or no price to split it by is left
    /// out, so the parts may sum up to less; absent when nothing could be split.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_parts: Option<CostParts>,
}

/// What one model spent in one column.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct UsageModelCell {
    /// Index in `models`.
    pub model: usize,
    /// Index in `columns`.
    pub column: usize,
    /// At API prices, 0 for a model whose price is not known.
    pub cost_usd: f64,
    /// Of every kind, summed.
    pub tokens: u64,
}

/// What all the sessions spent and how long their agents worked in one hour of the day.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct UsageHour {
    /// At API prices, without what a model whose price is not known spent.
    pub cost_usd: f64,
    /// Of every kind, summed.
    pub tokens: u64,
    pub work_ms: u64,
}

/// USD by kind of token, as [`CostTokens`] counts them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct CostParts {
    pub input: f64,
    pub output: f64,
    pub cache_read: f64,
    pub cache_write: f64,
}

/// The hits and sessions of a query (SPEC §15): all of them (title hits too) and of each
/// kind, whatever `kind` the query asked for.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct SearchCounts {
    pub all: SearchCount,
    pub message: SearchCount,
    pub command: SearchCount,
    pub output: SearchCount,
    pub answer: SearchCount,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct SearchCount {
    pub hits: u64,
    pub sessions: u64,
}

/// One search hit: an event's text, or the session's title (no `seq`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct SearchHit {
    pub session_id: Uuid,
    /// `<project-slug>/<session-slug>` (SPEC §7).
    pub address: String,
    pub title: String,
    pub archived: bool,
    /// The event to open the session at; absent for a title hit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seq: Option<u64>,
    /// The event's type; absent for a title hit.
    #[serde(default, rename = "type", skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// The event's time, or the session's creation for a title hit.
    pub ts: DateTime<Utc>,
    /// A short piece of the text around the first match.
    pub snippet: String,
    /// The hits of the query (with the same filters) in this hit's session.
    pub session_hits: u64,
    /// The name of the worker the session runs on, as `GET /api/workers` shows it; absent for
    /// a session with no worker.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_name: Option<String>,
    /// The id of the session's transcript in its runtime (for Claude Code its session uuid);
    /// absent until the runtime has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_session_id: Option<String>,
}

/// `GET /api/files` (since SPEC 0.392, §15): the files of the owner's sessions, newest first;
/// `next_cursor` fetches the next page (`&cursor=`), absent on the last one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct FilePage {
    pub results: Vec<FileHit>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
}

/// One file of a session: an artifact an event of it carries (an `attachment`, the files of a
/// `user.message` or a `peer.message`), and the event to open the session at.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct FileHit {
    pub artifact_id: Uuid,
    pub name: String,
    pub kind: crate::event::ArtifactKind,
    pub mime: String,
    pub size: u64,
    pub session_id: Uuid,
    /// `<project-slug>/<session-slug>` (SPEC §7).
    pub address: String,
    pub title: String,
    pub archived: bool,
    /// The event that carries the file.
    pub seq: u64,
    /// That event's time.
    pub ts: DateTime<Utc>,
    /// Who gave the file: `user` (the owner's message) or `agent` (an `hqc_attach`, a
    /// background task's output, a message from another session).
    pub from: String,
    /// The caption of an `attachment`, or the start of the message the file came with; absent
    /// when there is none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caption: Option<String>,
}

/// `POST /api/sessions/{id}/input`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct InputRequest {
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub artifact_ids: Vec<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_op_id: Option<String>,
    /// The text is the owner's reaction to a piece of an agent's text; the hub checks it
    /// and stores it in the `user.message` payload.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reaction: Option<crate::event::Reaction>,
    /// The message waits for the end of the running turn and then runs as a turn of its own.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub after_turn: bool,
}

/// `POST /api/sessions/{id}/side_question` (SPEC 0.232); the reply is an [`InputResponse`] with
/// the stored `side.question`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct SideQuestionRequest {
    pub text: String,
}

/// `POST /api/sessions/{id}/mcp/reconnect` (since SPEC 0.416): reconnect MCP server `server` of
/// the session's running agent; one line of 1 to 200 characters, else `400`. The reply is
/// `{server, status: "connected"}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct AgentMcpReconnectRequest {
    pub server: String,
}

/// `POST /api/cards/{id}/press` (since SPEC 0.313): the owner pressed the button `id` of a live
/// card; one line of at most 256 bytes, else `400`. `POST /api/cards/{id}/stop` has no body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct CardPressRequest {
    pub id: String,
}

/// Reply to `POST /api/sessions/{id}/input`: the stored `user.message` (201), or for a
/// repeated `client_op_id` the event stored the first time (200).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct InputResponse {
    pub event: serde_json::Value,
}

/// An artifact as `POST /api/artifacts` and `GET /api/artifacts/{id}` return it (SPEC §3
/// Artifact, §6, §12). Events carry only `id`; the content is fetched by a signed link.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Artifact {
    pub id: Uuid,
    pub kind: crate::event::ArtifactKind,
    pub name: String,
    pub mime: String,
    pub size: u64,
    /// Hex sha256 of the content.
    pub sha256: String,
    pub created_at: DateTime<Utc>,
    /// The public link of a published `site` (`hqc_publish`, since SPEC 0.209), in `GET
    /// /api/artifacts/{id}`; absent while it is not published.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub public_url: Option<String>,
}

/// `GET /api/artifacts/{id}/url`: a signed link valid until `expires_at` (SPEC §12).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct ArtifactUrl {
    pub url: String,
    pub expires_at: DateTime<Utc>,
}

/// Error body of every REST endpoint, with the matching HTTP status (SPEC §6).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct ApiError {
    pub error: String,
    pub message: String,
}

/// `GET /api/push/vapid`; `null` when the hub has no VAPID keys.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct VapidKey {
    pub public_key: Option<String>,
}

/// `POST /api/push/subscribe`: the browser's `PushSubscription.toJSON()`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct PushSubscription {
    pub endpoint: String,
    #[serde(
        default,
        rename = "expirationTime",
        skip_serializing_if = "Option::is_none"
    )]
    pub expiration_time: Option<f64>,
    pub keys: PushKeys,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct PushKeys {
    pub p256dh: String,
    pub auth: String,
}

/// An open request of the user (SPEC §6 `GET /api/requests`, §10.1, §10.2): an `approval`
/// or `clarify` of a session, or a worker's own request (`worker_approval`, in its service
/// session), with where it is and who waits on it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct OpenRequest {
    pub session_id: Uuid,
    pub request_id: String,
    /// `approval` | `clarify` | `worker_approval` | `move` (an agent's `hqc_move`, SPEC §7) |
    /// `follow` (a move after the transcript, SPEC §9.2) | `publish` (an agent's `hqc_publish`,
    /// since SPEC 0.209).
    pub kind: String,
    /// `<project-slug>/<session-slug>` of the request's session.
    pub address: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_id: Option<Uuid>,
    /// The worker's name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_name: Option<String>,
    /// The request is in a worker's service session (SPEC §10.2).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub system: bool,
    /// The `approval.request` / `clarify.request` event as stored (SPEC §4).
    pub event: serde_json::Value,
    /// The sessions that wait on this one through open `hqc_ask`s (SPEC §7.1), the nearest
    /// first: the last is the top of the chain. Empty when nobody waits.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub waiting: Vec<WaitingSession>,
}

/// A session waiting on another through an open `hqc_ask`, directly or along a chain.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct WaitingSession {
    pub session_id: Uuid,
    pub address: String,
    pub title: String,
}

/// `GET /api/requests`: every open request of the user, oldest first.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct RequestList {
    pub requests: Vec<OpenRequest>,
}

/// The Web Push message body (SPEC §16). `payload` is the event of SPEC §4 as stored; the
/// hub leaves it out when the message would not fit a push (about 4 KB). The service worker
/// derives `title` / `body` from `type` and `payload` when they are absent and shows
/// `approval.request` / `clarify.request` with `requireInteraction`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct PushMessage {
    pub session_id: Uuid,
    /// The event type.
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    /// Notifications with the same tag replace each other.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload: Option<serde_json::Value>,
    /// The session a click opens when it is not `session_id`: for a request of a session
    /// that other sessions wait on, the top of the chain (SPEC §16).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open_session_id: Option<Uuid>,
}

/// A scheduled message (SPEC §3 ScheduledMessage, §16) as `/api/schedules` returns it.
/// Exactly one of `cron` and `at` is set.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Schedule {
    pub id: Uuid,
    pub owner_id: Uuid,
    pub session_id: Uuid,
    /// 5 fields, in `timezone`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cron: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<DateTime<Utc>>,
    /// IANA name, e.g. `Europe/Berlin`.
    pub timezone: String,
    pub message: String,
    pub enabled: bool,
    pub catch_up: bool,
    /// When it is due next; absent when it will not run again (an `at` that ran).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_run: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// `GET /api/schedules?session_id=`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct ScheduleList {
    pub schedules: Vec<Schedule>,
}

/// `POST /api/schedules`: `cron` or `at`; `timezone` defaults to the user's.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct CreateSchedule {
    pub session_id: Uuid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cron: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timezone: Option<String>,
    pub message: String,
    #[serde(default)]
    pub catch_up: bool,
}

/// `PATCH /api/schedules/{id}`: pause (`enabled: false`), resume, replace the text or change
/// the time; a field not named here is refused.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct PatchSchedule {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// The new text, checked as on create.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// The new time of a recurring schedule, checked as on create; a one-off becomes
    /// recurring. Not with `at`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cron: Option<String>,
    /// The new time of a one-off, in the future; a recurring schedule becomes a one-off. Not
    /// with `cron`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<DateTime<Utc>>,
    /// The new zone, an IANA name; a `cron` is read in it from then on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timezone: Option<String>,
}

/// `GET /api/me`, and the reply to `PATCH /api/me`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Me {
    pub id: Uuid,
    pub email: String,
    pub display_name: String,
    pub timezone: String,
    pub personal_project_id: Uuid,
    /// The app's base palette (T49); `warm` from hubs before it.
    #[serde(default)]
    pub theme: Theme,
    /// The client's look; `spacious` from hubs before it.
    #[serde(default)]
    pub look: Look,
    /// How the feed draws the agent's thinking; `separate` from hubs before it.
    #[serde(default)]
    pub thinking: FeedThinking,
    /// The project bar's order; `custom` from hubs before it.
    #[serde(default)]
    pub project_sort: ProjectSort,
    /// The project a new session is quick-started in; null until picked, and when the picked
    /// project is deleted.
    #[serde(default)]
    pub new_session_project_id: Option<Uuid>,
    /// The user's own quick messages, shown in every project before the project's own; empty
    /// from hubs before it.
    #[serde(default)]
    pub quick_messages: Vec<String>,
    /// The user's reactions to pieces of an agent's text, in the panel's order: the hub's
    /// defaults until the user changes the list (SPEC 0.306); empty from hubs before it.
    #[serde(default)]
    pub reactions: Vec<crate::event::ReactionOption>,
    /// The emoji the user's agents may react with (`hqc_react`, SPEC 0.311): the hub's defaults
    /// until the user changes the list; empty from hubs before it.
    #[serde(default)]
    pub agent_reactions: Vec<crate::event::AgentReactionOption>,
    /// The user lets agents react (SPEC 0.311); true from hubs before it, which list none.
    #[serde(default = "yes")]
    pub agent_reactions_enabled: bool,
    /// The user's Claude Code agents get the task tools (SPEC §3 User); false from hubs before it.
    #[serde(default)]
    pub task_tools: bool,
    /// The user gets notices of permission requests (SPEC §16); true from hubs before it, which
    /// send them all, as with the two fields below.
    #[serde(default = "yes")]
    pub notify_requests: bool,
    /// The user gets notices of the agent's questions (SPEC §16).
    #[serde(default = "yes")]
    pub notify_questions: bool,
    /// The user gets notices that an agent finished: its final reply, a post in a room (SPEC §16).
    #[serde(default = "yes")]
    pub notify_finished: bool,
    /// The phrase that ends a dictation when it is said (SPEC §3 User); empty: off, and from
    /// hubs before it.
    #[serde(default)]
    pub dictation_stop_phrase: String,
    /// The model names the user keeps, in his order: every Claude model menu lists them between
    /// the families and "Another model…" (SPEC §3 User); empty: none, and from hubs before it.
    #[serde(default)]
    pub models: Vec<String>,
    /// The share of a usage window, in percent, from which the chat shows the limit bar above
    /// the input: the hub's `HQC_LIMIT_NOTICE_PERCENT`, `0` no bar; 70 from hubs before it.
    #[serde(default = "default_limit_notice_percent")]
    pub limit_notice_percent: u8,
    /// Voice input (SPEC 0.318): present only when the hub has `HQC_ASR_URL`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice_input: Option<VoiceInput>,
}

/// The hub's voice input (`GET /api/voice`, SPEC 0.318).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct VoiceInput {
    /// The rate, in Hz, of the PCM16 mono audio the client sends on `/api/voice`.
    pub sample_rate: u32,
}

fn yes() -> bool {
    true
}

fn default_limit_notice_percent() -> u8 {
    70
}

/// `PATCH /api/me`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct PatchMe {
    /// IANA name; the default zone of the user's schedules (SPEC §16).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timezone: Option<String>,
    /// T49: `warm` | `graphite` | `contrast` | `warm_light` | `graphite_light` |
    /// `contrast_light`; anything else `422`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme: Option<Theme>,
    /// `compact` | `spacious`; anything else `422`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub look: Option<Look>,
    /// `separate` | `folded`; anything else `422`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<FeedThinking>,
    /// `custom` | `name` | `recent`; anything else `422`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_sort: Option<ProjectSort>,
    /// One of the user's own projects; another user's or a missing one `404`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_session_project_id: Option<Uuid>,
    /// The whole list of the user's own quick messages, replacing the stored one; at most 100,
    /// none blank, none longer than 10 000 characters, else `400`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quick_messages: Option<Vec<String>>,
    /// The whole list of the user's reactions, replacing the stored one; at most 20, each emoji
    /// 1 to 16 characters and none twice, each meaning 1 to 500 characters, else `400`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reactions: Option<Vec<crate::event::ReactionOption>>,
    /// The whole list of the agent reactions, replacing the stored one (SPEC 0.311); at most 8,
    /// each emoji as in `reactions` and none twice, each meaning 1 to 80 characters, else `400`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_reactions: Option<Vec<crate::event::AgentReactionOption>>,
    /// Let agents react (SPEC 0.311).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_reactions_enabled: Option<bool>,
    /// Give the user's Claude Code agents the task tools; an agent takes it when it next starts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_tools: Option<bool>,
    /// Send notices of permission requests (SPEC §16).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notify_requests: Option<bool>,
    /// Send notices of the agent's questions (SPEC §16).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notify_questions: Option<bool>,
    /// Send notices that an agent finished (SPEC §16).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notify_finished: Option<bool>,
    /// The phrase that ends a dictation when it is said, trimmed by the hub; empty turns it off;
    /// longer than 100 characters `400`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dictation_stop_phrase: Option<String>,
    /// The whole list of the user's model names, replacing the stored one; each must be a model
    /// name a session takes and none twice, else `400`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub models: Option<Vec<String>>,
}

/// `POST /api/workers/enroll/confirm`; case and the dash of `code` do not matter.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct EnrollConfirmRequest {
    pub code: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// "The same machine": the user's offline or revoked worker that the enrolling one
    /// replaces, keeping its id, sessions and workspaces (SPEC §5.1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replace_worker_id: Option<Uuid>,
}

/// `GET /api/workers/enroll/{code}`: what the worker that printed an unconfirmed code said
/// about itself, shown before the user confirms (SPEC §5.1, §6). `country` is Cloudflare's
/// `CF-IPCountry` of the enrolling request, when there was one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct EnrollInfo {
    pub name: String,
    pub os: String,
    pub created_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub country: Option<String>,
    /// The user's workers the enrolling one may replace: offline or revoked (SPEC §5.1).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub replaceable: Vec<ReplaceableWorker>,
}

/// A worker of [`EnrollInfo::replaceable`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct ReplaceableWorker {
    pub id: Uuid,
    pub name: String,
    pub os: String,
    /// `offline` | `revoked`.
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_seen: Option<DateTime<Utc>>,
    /// Sessions on the worker that are neither archived nor its service session.
    pub sessions_count: i64,
    /// The worker last reported the same machine fingerprint as the enrolling one (T21, SPEC
    /// §5.1): such workers come first, and the client preselects replacing one. Sent only
    /// when true.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub same_machine: bool,
}

/// Reply to `POST /api/workers/enroll/confirm`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct EnrollConfirmed {
    pub worker_id: Uuid,
    pub name: String,
    /// The name the replaced worker had (with `replace_worker_id`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaced: Option<String>,
}

/// `POST /worker/enroll` (SPEC §5.1).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct EnrollRequest {
    pub name: String,
    #[serde(default)]
    pub os: String,
    /// The worker's [`crate::PROTOCOL_VERSION`]; informational, `hello` decides.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol_version: Option<u32>,
    /// Machine fingerprint, as in `hello.machine_id` (T21, SPEC §5.1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine_id: Option<String>,
}

/// Reply to `POST /worker/enroll`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct EnrollStarted {
    /// `XXXX-XXXX`, shown to the user; confirmed with `POST /api/workers/enroll/confirm`.
    pub code: String,
    /// The worker's secret for polling; the hub keeps only its hash.
    pub poll_token: String,
    pub expires_at: DateTime<Utc>,
    pub poll_interval_s: u32,
}

/// `POST /worker/enroll/poll`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct EnrollPollRequest {
    pub poll_token: String,
}

/// Reply to `POST /worker/enroll/poll`; the token is handed out exactly once.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum EnrollPoll {
    Pending,
    Confirmed {
        worker_id: Uuid,
        token: String,
        /// The name of the worker this enrollment replaced (SPEC §5.1); its id is `worker_id`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        replaced: Option<String>,
    },
    Expired,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::de::DeserializeOwned;
    use serde_json::Value;

    fn roundtrip<T: Serialize + DeserializeOwned + PartialEq + std::fmt::Debug>(src: &str) -> T {
        let wire: Value = serde_json::from_str(src).unwrap();
        let v: T = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(serde_json::to_value(&v).unwrap(), wire, "wire form changed");
        v
    }

    #[test]
    fn enroll_examples_roundtrip() {
        let r: EnrollRequest = roundtrip(include_str!("../examples/wire/api.enroll.request.json"));
        assert_eq!(r.protocol_version, Some(crate::PROTOCOL_VERSION));
        roundtrip::<EnrollStarted>(include_str!("../examples/wire/api.enroll.json"));
        roundtrip::<EnrollPollRequest>(include_str!(
            "../examples/wire/api.enroll.poll.request.json"
        ));
        let p: EnrollPoll = roundtrip(include_str!("../examples/wire/api.enroll.poll.json"));
        assert!(matches!(p, EnrollPoll::Confirmed { replaced: None, .. }));
        let p: EnrollPoll = roundtrip(include_str!(
            "../examples/wire/api.enroll.poll.replace.json"
        ));
        assert!(matches!(
            p,
            EnrollPoll::Confirmed {
                replaced: Some(_),
                ..
            }
        ));
        let r: EnrollConfirmRequest = roundtrip(include_str!(
            "../examples/wire/api.enroll.confirm.replace.request.json"
        ));
        assert!(r.replace_worker_id.is_some());
        let r: EnrollInfo = roundtrip(include_str!(
            "../examples/wire/api.enroll.info.replace.json"
        ));
        assert_eq!(r.replaceable.len(), 2);
        assert!(r.replaceable[0].same_machine && !r.replaceable[1].same_machine);
        let m: EnrollRequest = roundtrip(include_str!(
            "../examples/wire/api.enroll.request.machine.json"
        ));
        assert_eq!(m.machine_id.unwrap().len(), 64);
        let r: EnrollConfirmed = roundtrip(include_str!(
            "../examples/wire/api.enroll.confirm.replace.json"
        ));
        assert!(r.replaced.is_some());
        assert_eq!(
            serde_json::from_str::<EnrollPoll>(r#"{"status":"pending"}"#).unwrap(),
            EnrollPoll::Pending
        );
    }

    #[test]
    fn rest_examples_roundtrip() {
        let s: Session = roundtrip(include_str!("../examples/wire/api.session.json"));
        let summary: SessionSummary = serde_json::from_value(
            serde_json::from_str::<Value>(include_str!(
                "../examples/wire/client.session.summary.json"
            ))
            .unwrap()["session"]
                .clone(),
        )
        .unwrap();
        assert_eq!(
            s.summary(),
            summary,
            "summary is the session's compact form"
        );
        let moving: Session = roundtrip(include_str!("../examples/wire/api.session.move.json"));
        let m = moving.r#move.as_ref().unwrap();
        assert_eq!(
            (m.step, m.bytes_done, m.bytes_total),
            (MoveStep::Copying, Some(251_658_240), Some(1_514_996_948))
        );
        assert_eq!(moving.summary().r#move.as_ref(), Some(m));
        let failed: Session = roundtrip(include_str!(
            "../examples/wire/api.session.move.failed.json"
        ));
        let m = failed.r#move.as_ref().unwrap();
        assert_eq!(
            (m.step, m.failed_at),
            (MoveStep::Failed, Some(MoveStep::Copying))
        );
        assert!(m
            .error
            .as_deref()
            .unwrap()
            .contains("copy of this conversation"));
        assert!(s.r#move.is_none(), "absent unless a move is under way");
        let armed: Session = roundtrip(include_str!("../examples/wire/api.session.trigger.json"));
        let t = armed.trigger.as_ref().unwrap();
        assert_eq!(
            (t.kind, t.cron.as_deref(), t.running),
            (TriggerKind::Hook, Some("0 9 * * 1-5"), false)
        );
        assert_eq!(armed.summary().trigger.as_ref(), Some(t));
        assert!(s.trigger.is_none(), "absent unless armed");
        let held: Session = roundtrip(include_str!("../examples/wire/api.session.vscode.json"));
        assert_eq!(held.summary().held_by, held.held_by);
        assert_eq!(held.held_by.unwrap().entrypoint, "claude-vscode");
        assert!(s.held_by.is_none());
        assert_eq!(s.spawned_by.as_ref().unwrap().address, "hqc/planner");
        assert!(
            held.spawned_by.is_none(),
            "absent unless hqc_spawn started it"
        );
        assert_eq!(s.commands.as_deref().map(<[_]>::len), Some(4));
        assert_eq!(
            held.commands, None,
            "absent until a process reported a list"
        );
        assert_eq!(
            s.command_info.as_ref().map(|c| c[2].description.as_deref()),
            Some(Some("Review a pull request"))
        );
        assert_eq!(held.command_info, None);
        assert_eq!(summary.favorite_at, s.favorite_at);
        assert!(s.favorite_at.is_some() && held.favorite_at.is_none());
        assert_eq!(summary.muted_at, s.muted_at);
        assert!(s.muted_at.is_some() && held.muted_at.is_none());
        assert_eq!(summary.input_at, s.input_at);
        assert!(s.input_at.is_some() && held.input_at.is_none());
        roundtrip::<EventPage>(include_str!("../examples/wire/api.events.json"));
        roundtrip::<OwnMessages>(include_str!("../examples/wire/api.own_messages.json"));
        let h: SubagentHistoryPage =
            roundtrip(include_str!("../examples/wire/api.subagent_history.json"));
        assert!(h.events.iter().all(|e| e.seq.is_none()) && !h.truncated && h.continues);
        let fp: FilePage = roundtrip(include_str!("../examples/wire/api.files.json"));
        assert_eq!(fp.results[0].kind, crate::event::ArtifactKind::Image);
        assert!(fp.results[0].caption.is_some() && fp.results[1].caption.is_none());
        assert_eq!(
            (fp.results[1].from.as_str(), fp.results[1].seq),
            ("agent", 57)
        );
        let usage: UsageReport = roundtrip(include_str!("../examples/wire/api.usage.json"));
        assert_eq!(usage.step, UsageStep::Day);
        assert_eq!(usage.cells[0].work_ms, 5_400_000);
        assert_eq!((usage.model_cells[2].model, usage.hours.len()), (1, 24));
        assert!(usage.models[0].cost_parts.is_some() && usage.models[1].cost_usd.is_none());
        let sp: SearchPage = roundtrip(include_str!("../examples/wire/api.search.json"));
        assert!(sp.results[0].seq.is_some() && sp.results[1].seq.is_none());
        assert!(sp.results[1].archived && sp.next_cursor.is_some());
        assert_eq!(sp.results[0].session_hits, 3);
        assert_eq!(sp.also, ["migrations", "migrate"]);
        let c = sp.counts.unwrap();
        assert_eq!((c.all.hits, c.all.sessions, c.command.hits), (24, 2, 4));
        roundtrip::<InputRequest>(include_str!("../examples/wire/api.input.request.json"));
        let r: InputRequest = roundtrip(include_str!(
            "../examples/wire/api.input.request.reaction.json"
        ));
        assert_eq!(r.reaction.unwrap().emoji, "👍");
        roundtrip::<SideQuestionRequest>(include_str!(
            "../examples/wire/api.side_question.request.json"
        ));
        roundtrip::<CardPressRequest>(include_str!("../examples/wire/api.card.press.request.json"));
        roundtrip::<AgentMcpReconnectRequest>(include_str!(
            "../examples/wire/api.mcp_reconnect.request.json"
        ));
        let r: InputResponse = roundtrip(include_str!("../examples/wire/api.side_question.json"));
        let ev: crate::event::Event = serde_json::from_value(r.event).unwrap();
        assert!(matches!(
            ev.kind,
            crate::event::EventKind::SideQuestion { .. }
        ));
        let r: InputResponse = roundtrip(include_str!("../examples/wire/api.input.json"));
        let ev: crate::event::Event = serde_json::from_value(r.event).unwrap();
        assert!(ev.client_op_id.is_some() && ev.seq.is_some());
        roundtrip::<ApiError>(include_str!("../examples/wire/api.error.json"));
        roundtrip::<VapidKey>(include_str!("../examples/wire/api.vapid.json"));
        roundtrip::<PushSubscription>(include_str!("../examples/wire/api.push.subscribe.json"));
        let rl: RequestList = roundtrip(include_str!("../examples/wire/api.requests.json"));
        assert_eq!(rl.requests.len(), 2);
        let ev: crate::event::Event = serde_json::from_value(rl.requests[0].event.clone()).unwrap();
        assert_eq!(ev.session_id, rl.requests[0].session_id);
        assert_eq!(rl.requests[0].waiting.len(), 2);
        assert!(rl.requests[1].system && rl.requests[1].waiting.is_empty());
        let p: PushMessage = roundtrip(include_str!("../examples/wire/api.push.json"));
        let ev: crate::event::Event = serde_json::from_value(p.payload.unwrap()).unwrap();
        assert_eq!(ev.session_id, p.session_id);
        roundtrip::<EnrollConfirmRequest>(include_str!(
            "../examples/wire/api.enroll.confirm.request.json"
        ));
        roundtrip::<EnrollConfirmed>(include_str!("../examples/wire/api.enroll.confirm.json"));
        roundtrip::<EnrollInfo>(include_str!("../examples/wire/api.enroll.info.json"));
        assert!(!s.system);
        let sys: Session = roundtrip(include_str!("../examples/wire/api.session.system.json"));
        assert!(sys.system && sys.workspace_id.is_none());
        assert_eq!(sys.agent.runtime, Runtime::None);
    }

    #[test]
    fn project_and_workspace_examples_roundtrip() {
        let p: Project = roundtrip(include_str!("../examples/wire/api.project.json"));
        let l: ProjectList = roundtrip(include_str!("../examples/wire/api.projects.json"));
        assert_eq!(l.projects[1], p);
        assert!(l.projects[0].is_personal && !p.is_personal);
        roundtrip::<CreateProject>(include_str!("../examples/wire/api.project.request.json"));
        let patch: PatchProject = roundtrip(include_str!(
            "../examples/wire/api.project.patch.request.json"
        ));
        assert_eq!(patch.color, Some(ProjectColor::Plum));
        assert!(matches!(patch.icon, Some(ProjectIcon::Emoji { .. })));
        assert!(matches!(p.icon, Some(ProjectIcon::Image { .. })));
        assert!(l.projects[0].icon.is_none(), "absent: the first letters");
        assert!(p.favorite_at.is_some() && l.projects[0].favorite_at.is_none());
        assert!(l.projects.iter().all(|x| x.archived_at.is_none()));
        let archived: ProjectList =
            roundtrip(include_str!("../examples/wire/api.projects.archived.json"));
        assert!(archived.projects[0].archived_at.is_some());
        let letters: PatchProject =
            serde_json::from_str(r#"{"icon":{"kind":"letters","value":"PM"}}"#).unwrap();
        assert_eq!(
            letters.icon,
            Some(ProjectIcon::Letters { value: "PM".into() })
        );
        let w: Workspace = roundtrip(include_str!("../examples/wire/api.workspace.json"));
        assert_eq!(p.default_workspace_id, Some(w.id));
        assert_eq!(w.project_id, p.id);
        let wl: WorkspaceList = roundtrip(include_str!("../examples/wire/api.workspaces.json"));
        assert_eq!(wl.workspaces, std::slice::from_ref(&w));
        let c: CreateWorkspace =
            roundtrip(include_str!("../examples/wire/api.workspace.request.json"));
        assert_eq!((c.project_id, c.worker_id), (w.project_id, w.worker_id));
        roundtrip::<PatchWorkspace>(include_str!(
            "../examples/wire/api.workspace.patch.request.json"
        ));
        let pm: PatchWorkspace = roundtrip(include_str!(
            "../examples/wire/api.workspace.patch.mirror.request.json"
        ));
        assert_eq!(pm.mirror_enabled, Some(false));
        let conflict: WorkspaceConflict =
            roundtrip(include_str!("../examples/wire/api.workspace.conflict.json"));
        assert_eq!(conflict.error, "workspace_conflict");
        assert_eq!(conflict.existing_workspace_id, w.id);
        // The conflict is also a plain error body.
        let plain: ApiError =
            serde_json::from_str(include_str!("../examples/wire/api.workspace.conflict.json"))
                .unwrap();
        assert_eq!(plain.error, "workspace_conflict");
        roundtrip::<DirList>(include_str!("../examples/wire/api.dirs.json"));
        // T45: a clone, its outcome on the workspace, and the inspection before deletion.
        let cr: CreateWorkspace = roundtrip(include_str!(
            "../examples/wire/api.workspace.clone.request.json"
        ));
        assert_eq!(cr.kind.as_deref(), Some("clone"));
        assert!(crate::frame::check_clone_url(cr.url.as_deref().unwrap()).is_ok());
        let cw: Workspace = roundtrip(include_str!("../examples/wire/api.workspace.clone.json"));
        assert_eq!((cw.kind.as_str(), cw.created_by_hqc), ("clone", true));
        assert_eq!(cw.state, WorkspaceState::Failed);
        assert!(cw.error.is_some() && w.error.is_none());
        assert_eq!(w.state, WorkspaceState::Ready);
        let old: Workspace = serde_json::from_value({
            let mut v: Value =
                serde_json::from_str(include_str!("../examples/wire/api.workspace.json")).unwrap();
            v.as_object_mut().unwrap().remove("state");
            v
        })
        .unwrap();
        assert_eq!(
            old.state,
            WorkspaceState::Ready,
            "a hub before T45 sends no state"
        );
        // T46: a worktree of the clone, by the origin's id; the path is the hub's default.
        let wr: CreateWorkspace = roundtrip(include_str!(
            "../examples/wire/api.workspace.worktree.request.json"
        ));
        assert_eq!(
            (wr.kind.as_deref(), wr.origin_workspace_id, wr.new_branch),
            (Some("worktree"), Some(cw.id), true)
        );
        assert!(wr.path.is_empty());
        let ww: Workspace = roundtrip(include_str!("../examples/wire/api.workspace.worktree.json"));
        assert_eq!(ww.origin_workspace_id, Some(cw.id));
        assert_eq!(ww.branch, wr.branch);
        assert_eq!(ww.path, format!("{}-hqc-fix-backlight", cw.path));
        assert_eq!(ww.state, WorkspaceState::Creating);
        assert!(!ww.ephemeral && !ww.marked_for_deletion);
        // T47: the worktree of a spawned session, whose sessions are all archived.
        let we: Workspace = roundtrip(include_str!(
            "../examples/wire/api.workspace.ephemeral.json"
        ));
        assert_eq!(we.origin_workspace_id, Some(cw.id));
        assert!(we.ephemeral && we.marked_for_deletion);
        assert_eq!(we.branch.as_deref(), Some("hqc/session-7"));
        assert!(!we.missing);
        // SPEC 0.282: a worktree whose folder is gone from the worker; absent when false.
        let wm: Workspace = roundtrip(include_str!("../examples/wire/api.workspace.missing.json"));
        assert!(wm.missing && wm.created_by_hqc);
        assert!(serde_json::to_value(&we).unwrap().get("missing").is_none());
        let wi: WorkspaceInspection =
            roundtrip(include_str!("../examples/wire/api.workspace.inspect.json"));
        assert_eq!(wi.dirty.len() as u32, wi.dirty_count);
        let rl: WorkspaceRuleList =
            roundtrip(include_str!("../examples/wire/api.workspace.rules.json"));
        assert_eq!(rl.rules.len() as u32, w.hqc_rules);
        roundtrip::<AddWorkspaceRules>(include_str!(
            "../examples/wire/api.workspace.rules.request.json"
        ));
        let wp: WorkspacePermissions = roundtrip(include_str!(
            "../examples/wire/api.workspace.permissions.json"
        ));
        assert_eq!(wp.sources.len(), 3);
        assert_eq!(
            wp.check.map(|c| c.verdict),
            Some(crate::frame::Verdict::Deny)
        );
        // SPEC 0.147: a secret for a session, what comes back, a workspace's keys.
        let sr: SecretRequest = roundtrip(include_str!("../examples/wire/api.secret.request.json"));
        assert!(!format!("{sr:?}").contains("horse"));
        let sk: SecretRequest =
            roundtrip(include_str!("../examples/wire/api.secret.request.key.json"));
        assert!(sk.remember && !format!("{sk:?}").contains("OPENSSH"));
        assert!(serde_json::from_value::<SecretRequest>(
            serde_json::json!({"kind": "secret", "name": "a", "value": "b", "remeber": true})
        )
        .is_err());
        let sv: SecretRequest = serde_json::from_value(
            serde_json::json!({"kind": "secret", "name": "a", "vault": "home-wifi"}),
        )
        .unwrap();
        assert!(sv.value.is_none() && sv.vault.as_deref() == Some("home-wifi"));
        let g: SecretGiven = roundtrip(include_str!("../examples/wire/api.secret.json"));
        assert!(g.note.contains("$HQC_SECRETS/WIFI_PASS") && !g.remembered);
        let sv: SharedSecretValue =
            roundtrip(include_str!("../examples/wire/api.secret.value.json"));
        assert!(!format!("{sv:?}").contains("q7Jb"));
        roundtrip::<WorkspaceKeyList>(include_str!("../examples/wire/api.workspace.keys.json"));
        let v: VaultEntryList = roundtrip(include_str!("../examples/wire/api.vault.json"));
        assert_eq!(v.vault_entries.len(), 3);
        let a: Artifact = roundtrip(include_str!("../examples/wire/api.artifact.json"));
        assert_eq!(a.kind, crate::event::ArtifactKind::Image);
        assert_eq!(a.public_url, None);
        let site: Artifact = roundtrip(include_str!("../examples/wire/api.artifact.site.json"));
        assert_eq!(site.kind, crate::event::ArtifactKind::Site);
        assert!(site.public_url.is_some());
        roundtrip::<ArtifactUrl>(include_str!("../examples/wire/api.artifact.url.json"));
        let cl: CandidateList = roundtrip(include_str!("../examples/wire/api.candidates.json"));
        assert_eq!(cl.candidates.len(), 2);
        let i: CreateWorkspaceImport = roundtrip(include_str!(
            "../examples/wire/api.workspace.import.request.json"
        ));
        assert!(i.mirror_enabled);
        // A plain `CreateWorkspace` body is mirrored too (T21).
        let plain: CreateWorkspaceImport =
            serde_json::from_str(include_str!("../examples/wire/api.workspace.request.json"))
                .unwrap();
        assert_eq!((plain.workspace, plain.mirror_enabled), (c, true));
        let s: CreateSessionRequest =
            roundtrip(include_str!("../examples/wire/api.session.request.json"));
        assert_eq!(s.workspace_id, Some(w.id));
        // The model, as the session object shows it in `agent`.
        let created: Session = roundtrip(include_str!("../examples/wire/api.session.json"));
        assert_eq!(s.model.as_deref(), created.agent.model.as_deref());
        // SPEC 0.265: a session in a new worktree of the workspace.
        let iso: CreateSessionRequest = roundtrip(include_str!(
            "../examples/wire/api.session.worktree.request.json"
        ));
        assert_eq!(iso.workspace_id, Some(w.id));
        assert_eq!(iso.isolation.as_deref(), Some("worktree"));
        assert!(crate::frame::check_branch(iso.branch.as_deref().unwrap()).is_ok());
        assert!(crate::frame::check_base(iso.base.as_deref().unwrap()).is_ok());
        assert!(!iso.existing_branch);
        assert_eq!(
            serde_json::from_str::<CreateSessionRequest>("{}").unwrap(),
            CreateSessionRequest::default()
        );
    }

    // SPEC 0.172: a room is a session with no worker and no agent; its agents are sessions with
    // `room_id`.
    #[test]
    fn room_examples_roundtrip() {
        let r: CreateRoomRequest =
            roundtrip(include_str!("../examples/wire/api.room.request.json"));
        assert_eq!(r.mode, RoomMode::Council);
        assert_eq!(r.agents.len(), 5);
        assert_eq!(r.agents[0].name.as_deref(), Some("Minimalist"));
        // SPEC 0.327: an ACP agent and Codex.
        assert_eq!(
            (r.agents[2].runtime, r.agents[2].acp_agent.as_deref()),
            (Some(Runtime::Acp), Some("agy"))
        );
        assert_eq!(r.agents[3].runtime, Some(Runtime::Codex));
        assert_eq!(
            r.agents[4],
            RoomAgent::default(),
            "the runtime's default model"
        );
        let room: Session = roundtrip(include_str!("../examples/wire/api.session.room.json"));
        assert_eq!(room.room_mode, Some(RoomMode::Council));
        assert!(room.worker_id.is_none() && room.workspace_id.is_none() && room.room_id.is_none());
        assert_eq!(room.agent.runtime, Runtime::None);
        let member: Session = roundtrip(include_str!(
            "../examples/wire/api.session.room.member.json"
        ));
        assert_eq!(member.room_id, Some(room.id));
        assert_eq!(member.room_mode, None);
        assert_eq!(member.spawned_by.map(|s| s.session_id), Some(room.id));
        assert_eq!(member.workspace_id, r.workspace_id);
        assert_eq!(member.agent.model, r.agents[0].model);
        assert_eq!(member.agent.system_prompt, r.agents[0].system_prompt);
        let plain: Session = roundtrip(include_str!("../examples/wire/api.session.json"));
        assert!(plain.room_mode.is_none() && plain.room_id.is_none());
        for m in [RoomMode::Conversation, RoomMode::Council] {
            assert_eq!(RoomMode::parse(m.as_str()), Some(m));
            assert_eq!(serde_json::to_value(m).unwrap(), m.as_str());
        }
        assert!(
            serde_json::from_str::<CreateRoomRequest>(r#"{"mode":"chat","agents":[]}"#).is_err()
        );
    }

    #[test]
    fn push_subscription_accepts_browser_null() {
        let s: PushSubscription = serde_json::from_str(
            r#"{"endpoint":"https://p/x","expirationTime":null,"keys":{"p256dh":"a","auth":"b"}}"#,
        )
        .unwrap();
        assert_eq!(s.expiration_time, None);
    }

    #[test]
    fn vapid_key_is_null_without_push() {
        assert_eq!(
            serde_json::to_string(&VapidKey { public_key: None }).unwrap(),
            r#"{"public_key":null}"#
        );
    }

    #[test]
    fn archive_and_order_examples_roundtrip() {
        let a: Session = roundtrip(include_str!("../examples/wire/api.session.archived.json"));
        assert!(a.archived && a.archived_at.is_some());
        let o: SessionOrder = roundtrip(include_str!("../examples/wire/api.session_order.json"));
        assert_eq!(o.mode, SessionOrderMode::Custom);
        let put: PutSessionOrder = roundtrip(include_str!(
            "../examples/wire/api.session_order.request.json"
        ));
        assert_eq!(put.session_ids.as_deref(), Some(&o.session_ids[..]));
        let put_sections = put.sections.as_deref().unwrap();
        assert_eq!(put_sections.len(), o.sections.len());
        assert_eq!(put_sections[0].id, Some(o.sections[0].id));
        assert_eq!(put_sections[0].session_ids, o.sections[0].session_ids);
        // An older reply without sections reads as none.
        let old: SessionOrder =
            serde_json::from_str(r#"{"mode":"state","session_ids":[]}"#).unwrap();
        assert!(old.sections.is_empty());
        let mode: PutSessionOrder = serde_json::from_str(r#"{"mode":"recent"}"#).unwrap();
        assert_eq!(mode.mode, Some(SessionOrderMode::Recent));
        assert!(serde_json::from_str::<PutSessionOrder>(r#"{"mode":"name"}"#).is_err());
        let p: PutProjectOrder = roundtrip(include_str!(
            "../examples/wire/api.project_order.request.json"
        ));
        assert_eq!(p.project_ids.len(), 2);
    }

    #[test]
    fn schedule_examples_roundtrip() {
        let s: Schedule = roundtrip(include_str!("../examples/wire/api.schedule.json"));
        assert!(s.cron.is_some() && s.at.is_none());
        let l: ScheduleList = roundtrip(include_str!("../examples/wire/api.schedules.json"));
        assert!(l.schedules[0].at.is_some() && l.schedules[0].last_run.is_none());
        roundtrip::<CreateSchedule>(include_str!("../examples/wire/api.schedule.request.json"));
        roundtrip::<PatchSchedule>(include_str!(
            "../examples/wire/api.schedule.patch.request.json"
        ));
        let m: PatchMe = roundtrip(include_str!("../examples/wire/api.me.patch.request.json"));
        assert_eq!(m.theme, Some(Theme::Graphite));
        assert_eq!(m.look, Some(Look::Compact));
        assert_eq!(m.thinking, Some(FeedThinking::Folded));
        let me: Me = roundtrip(include_str!("../examples/wire/api.me.json"));
        assert_eq!(me.theme, Theme::Contrast);
        assert_eq!(me.look, Look::Compact);
        assert_eq!(me.thinking, FeedThinking::Folded);
        assert!(serde_json::from_str::<PatchMe>(r#"{"look":"dense"}"#).is_err());
        assert!(serde_json::from_str::<PatchMe>(r#"{"thinking":"open"}"#).is_err());
        for t in [
            FeedThinking::Separate,
            FeedThinking::Folded,
            FeedThinking::Hidden,
        ] {
            assert_eq!(FeedThinking::parse(t.as_str()), Some(t));
            assert_eq!(serde_json::to_value(t).unwrap(), t.as_str());
        }
        for l in [Look::Compact, Look::Spacious] {
            assert_eq!(Look::parse(l.as_str()), Some(l));
            assert_eq!(serde_json::to_value(l).unwrap(), l.as_str());
        }
        assert_eq!(m.project_sort, Some(ProjectSort::Name));
        assert_eq!(me.project_sort, ProjectSort::Recent);
        assert_eq!(
            m.new_session_project_id,
            Some("0199f3a2-7c10-7000-8000-0000000000d1".parse().unwrap())
        );
        assert_eq!(
            me.new_session_project_id,
            Some("0199f3a2-7c10-7000-8000-0000000000d1".parse().unwrap())
        );
        assert!(serde_json::from_str::<PatchMe>(r#"{"new_session_project_id":"x"}"#).is_err());
        assert_eq!(
            m.quick_messages,
            Some(vec!["What is going on?".into(), "Merge".into()])
        );
        assert_eq!(me.quick_messages, vec!["What is going on?", "Merge"]);
        assert_eq!(m.reactions, Some(crate::event::default_reactions()));
        assert_eq!(me.reactions[0].emoji, "👍");
        assert!(me.reactions[4].quiet && !me.reactions[3].quiet);
        let old: Me = serde_json::from_str(
            r#"{"id":"0199f3a2-7c10-7000-8000-0000000000aa","email":"a","display_name":"a","timezone":"UTC","personal_project_id":"0199f3a2-7c10-7000-8000-0000000000d1"}"#,
        )
        .unwrap();
        assert_eq!(old.new_session_project_id, None, "absent from older hubs");
        assert!(old.quick_messages.is_empty(), "absent from older hubs");
        assert!(old.reactions.is_empty(), "absent from older hubs");
        assert!(old.agent_reactions.is_empty() && old.agent_reactions_enabled);
        assert_eq!(me.agent_reactions, crate::event::default_agent_reactions());
        assert!(me.agent_reactions_enabled);
        assert_eq!(m.agent_reactions.as_ref().unwrap()[1].emoji, "🚧");
        assert_eq!(m.agent_reactions_enabled, Some(false));
        assert!(
            me.task_tools && !old.task_tools,
            "absent from older hubs: off"
        );
        assert_eq!(m.task_tools, Some(true));
        assert!(!me.notify_requests && me.notify_questions && !me.notify_finished);
        assert!(
            old.notify_requests && old.notify_questions && old.notify_finished,
            "absent from older hubs: on"
        );
        assert_eq!(
            (m.notify_requests, m.notify_questions, m.notify_finished),
            (Some(false), Some(true), Some(false))
        );
        assert_eq!(me.dictation_stop_phrase, "end dictation");
        assert!(
            old.dictation_stop_phrase.is_empty(),
            "absent from older hubs: off"
        );
        assert_eq!(m.dictation_stop_phrase.as_deref(), Some("end dictation"));
        assert_eq!(me.models, vec!["neon", "carbon"]);
        assert!(old.models.is_empty(), "absent from older hubs: none");
        assert_eq!(m.models, Some(vec!["neon".into(), "carbon".into()]));
        assert_eq!(me.limit_notice_percent, 90);
        assert_eq!(
            me.voice_input,
            Some(VoiceInput {
                sample_rate: 24_000
            })
        );
        let mut old: Value =
            serde_json::from_str(include_str!("../examples/wire/api.me.json")).unwrap();
        old.as_object_mut().unwrap().remove("limit_notice_percent");
        old.as_object_mut().unwrap().remove("voice_input");
        let old: Me = serde_json::from_value(old).unwrap();
        assert_eq!(old.limit_notice_percent, 70, "a hub before it");
        assert_eq!(old.voice_input, None, "absent when voice input is off");
        assert!(serde_json::from_str::<PatchMe>(r#"{"project_sort":"Name"}"#).is_err());
        for o in [ProjectSort::Custom, ProjectSort::Name, ProjectSort::Recent] {
            assert_eq!(ProjectSort::parse(o.as_str()), Some(o));
            assert_eq!(serde_json::to_value(o).unwrap(), o.as_str());
        }
    }

    #[test]
    fn theme_names_agree_on_the_wire_and_in_the_database() {
        // The JSON name (serde) is what the hub stores (`as_str`) and reads back (`parse`).
        for t in [
            Theme::Warm,
            Theme::Graphite,
            Theme::Contrast,
            Theme::WarmLight,
            Theme::GraphiteLight,
            Theme::ContrastLight,
        ] {
            assert_eq!(serde_json::to_value(t).unwrap(), t.as_str());
            assert_eq!(Theme::parse(t.as_str()), Some(t));
        }
    }

    #[test]
    fn project_color_by_id_is_stable_and_spread() {
        let id: Uuid = "0199f3a2-7c10-7000-8000-0000000000d2".parse().unwrap();
        assert_eq!(ProjectColor::of_id(id), ProjectColor::of_id(id));
        let seen: std::collections::HashSet<_> = (0..64u128)
            .map(|i| ProjectColor::of_id(Uuid::from_u128(i)))
            .collect();
        assert_eq!(seen.len(), 8, "every color is reachable");
        for c in ProjectColor::ALL {
            assert_eq!(ProjectColor::parse(c.as_str()), Some(c));
            assert_eq!(serde_json::to_value(c).unwrap(), c.as_str());
        }
    }

    #[test]
    fn enroll_request_ignores_unknown_fields() {
        let r: EnrollRequest =
            serde_json::from_str(r#"{"name":"w","os":"linux","arch":"arm64"}"#).unwrap();
        assert_eq!(r.protocol_version, None);
    }
}
