//! Event schema, SPEC §3 (Event) and §4.
//!
//! Optional fields (`?` in the spec) are omitted from the wire when absent; `null` is
//! accepted too. Events are tolerant (SPEC §4): unknown payload fields are ignored, an
//! unknown `type` becomes [`EventKind::Unknown`] and keeps its payload, an unknown value of
//! an enum inside a payload becomes that enum's `Unknown`.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Deserializer, Serialize};
use uuid::Uuid;

/// Namespace for deterministic event ids derived from Claude Code jsonl record uuids
/// (SPEC §3 Event, §9.2). `Uuid::new_v5(&CLAUDE_RECORD_NS, record_uuid.as_bytes())`.
pub const CLAUDE_RECORD_NS: Uuid = Uuid::from_bytes([
    0x9e, 0x1b, 0x7a, 0x52, 0x3c, 0x4d, 0x4f, 0x6e, 0x8a, 0x1f, 0x2b, 0x3c, 0x4d, 0x5e, 0x6f, 0x70,
]);

/// One entry of the owner's list of reactions (SPEC 0.306): an emoji the owner may put on a piece
/// of an agent's text, what it means to the agent, and whether it goes without a turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct ReactionOption {
    pub emoji: String,
    /// What the agent reads after the emoji; the panel's tooltip.
    pub meaning: String,
    /// The agent's history takes it without a turn (SPEC 0.303).
    #[serde(default)]
    pub quiet: bool,
}

/// The reactions of a user who has not changed the list, in the order the panel shows them
/// (SPEC 0.306).
pub fn default_reactions() -> Vec<ReactionOption> {
    [
        ("👍", "Done", false),
        ("👎", "Done badly: I disagree with the decision", false),
        ("✋", "Stop doing this, it is garbage", false),
        ("❓", "Explain, I did not understand", false),
        (
            "👌",
            "Noted: do not remind me of it again, I remember",
            true,
        ),
    ]
    .into_iter()
    .map(|(emoji, meaning, quiet)| ReactionOption {
        emoji: emoji.into(),
        meaning: meaning.into(),
        quiet,
    })
    .collect()
}

/// The owner's reaction to a piece of an agent's text, sent with the owner's input and
/// stored in the `user.message` payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Reaction {
    /// An emoji of the owner's list of reactions.
    pub emoji: String,
    /// What it means, as the owner's list has it: the hub sets it from the list when it stores
    /// the reaction, whatever the client sent. Empty on a reaction stored before SPEC 0.306.
    #[serde(default)]
    pub meaning: String,
    /// Whether it goes without a turn, set by the hub as `meaning` is.
    #[serde(default)]
    pub quiet: bool,
    /// The `seq` of the event the piece is in: any event of the feed.
    pub seq: u64,
    /// The file of the event `seq` whose text the piece is in; absent: the event's own text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_id: Option<Uuid>,
    /// The selected text, as Quote takes it.
    pub quote: String,
    /// Letters and digits in that text before the piece.
    pub at: u32,
    /// Letters and digits in the piece, counted as `at` is.
    pub len: u32,
}

/// One entry of the user's list of agent reactions (SPEC 0.311): an emoji an agent may put on a
/// message of the owner or of another session with `hqc_react`, and what it means. An agent
/// reaction never starts a turn, so there is no `quiet`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct AgentReactionOption {
    pub emoji: String,
    /// What the emoji says, as the reacting agent means it; it travels with the reaction.
    pub meaning: String,
}

/// The agent reactions of a user who has not changed the list (SPEC 0.311).
pub fn default_agent_reactions() -> Vec<AgentReactionOption> {
    [
        ("✅", "Done"),
        ("👀", "Seen, working on it"),
        ("❓", "Unclear, need details"),
        ("⚠️", "Concern, see my message"),
        ("👌", "Accepted"),
    ]
    .into_iter()
    .map(|(emoji, meaning)| AgentReactionOption {
        emoji: emoji.into(),
        meaning: meaning.into(),
    })
    .collect()
}

/// What a `peer.message` of mode `reaction` carries (SPEC 0.311): the sender's reaction to a
/// piece of a message the target sent it. `emoji` and `meaning` are absent when the sender took
/// its reaction back; `meaning` is the sender's, fixed when it reacted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct PeerReaction {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emoji: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meaning: Option<String>,
    /// The piece reacted to, at most 100 characters (cut with `…`).
    pub quote: String,
}

/// `{kind: user|agent|system, id}`; a system author has no `id` (SPEC §3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Author {
    User {
        id: Uuid,
    },
    /// `id` is the session id of the agent (SPEC §3).
    Agent {
        id: Uuid,
    },
    System,
}

/// Chain bookkeeping for agent->agent traffic (SPEC §7.1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Chain {
    pub chain_id: Uuid,
    pub depth: u8,
    pub hops: u8,
}

/// The change an Edit, a MultiEdit or a Write made to its file (`tool.result.patch`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Patch {
    /// Added lines of the whole change, also those `hunks` leave out.
    pub added: u64,
    /// Removed lines of the whole change, also those `hunks` leave out.
    pub removed: u64,
    /// The changed places with the lines around them; none for a new file, and none when the
    /// first change is past the cut.
    pub hunks: Vec<PatchHunk>,
    /// `hunks` end before the change does; absent when false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cut: bool,
}

/// One changed place of a file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct PatchHunk {
    /// The number, in the file before the change, of the first line the hunk has of it.
    pub old_start: u64,
    /// The same in the file after the change.
    pub new_start: u64,
    /// Lines of a unified diff: ` ` context, `-` removed, `+` added, `\` a note on the line
    /// before (no newline at the end of the file).
    pub lines: Vec<String>,
}

/// Delivery of `user.message` / `peer.message` to the runtime (SPEC §3 Event, §5.2).
/// The timestamp is the sibling field `Event::delivered_at`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum Delivery {
    Pending,
    Delivered,
    Failed,
    /// The owner took the message back before the agent took it (SPEC 0.219): it is delivered
    /// to nobody and shown by no client.
    Withdrawn,
}

/// Session state as computed by the hub (SPEC §17.1), also used in `status` events.
/// Variants are listed in priority order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum SessionState {
    Archived,
    LockedVscode,
    WorkerOffline,
    Waiting,
    Error,
    Running,
    /// Paused by its user (SPEC §17.3): no turn runs and nothing is delivered until it is
    /// resumed.
    Paused,
    Queued,
    Idle,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum ApprovalCanonical {
    Once,
    Session,
    Always,
    Deny,
    DenyAlways,
    #[serde(other)]
    Unknown,
}

/// Option ids of an MCP tool's approval besides `once`, `session`, `always` and `deny`: all
/// tools of the call's server, for the session (canonical `session`) or as a folder rule
/// (canonical `always`).
pub const OPTION_SERVER_SESSION: &str = "server_session";
pub const OPTION_SERVER_ALWAYS: &str = "server_always";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct ApprovalOption {
    pub id: String,
    pub label: String,
    pub canonical: ApprovalCanonical,
    /// What choosing the option grants beyond this call (SPEC 0.207); absent for an option
    /// that grants nothing, and from a worker that does not say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grant: Option<OptionGrant>,
}

/// `approval.option.grant`: where a standing allowance is kept and the rules it holds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct OptionGrant {
    pub place: GrantPlace,
    /// The rules, as Claude Code writes a rule: `toolName` or `toolName(ruleContent)`; at most
    /// 10, each at most 256 bytes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rules: Vec<String>,
    /// The exact call is allowed too (the worker's session rules always add it).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub exact: bool,
}

/// `OptionGrant.place`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum GrantPlace {
    /// The worker's memory, until the agent's process ends.
    Session,
    /// `.claude/settings.local.json` at the root of the git repository containing the session's
    /// cwd (outside one, in the cwd), written by Claude Code (SPEC §8.1).
    LocalSettings,
    #[serde(other)]
    Unknown,
}

/// `approval.request.policy_hint`: a rule of the worker's `[permissions]` matches the call
/// (SPEC §8.1, §14).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum PolicyHint {
    Allow,
    Deny,
    #[serde(other)]
    Unknown,
}

/// One simple part of a command and the hqc rule the worker suggests for it (T48); `rule`
/// absent: none (an unknown first word, `git -C` with a path outside the workspace).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct RuleSuggestion {
    pub part: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule: Option<String>,
}

/// Why an open approval or clarify request was closed without an answer (SPEC §4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum CancelReason {
    Timeout,
    Stopped,
    WorkerRestart,
    Archived,
    /// The runtime withdrew its request (Claude Code: `control_cancel_request`, since SPEC
    /// 0.180).
    Withdrawn,
    /// The owner sent a message while the agent's question was open: the message answers it
    /// (since SPEC 0.399).
    Message,
    #[serde(other)]
    Unknown,
}

/// `clarify.response.action` (since SPEC 0.180): what the person did with an MCP server's
/// request (`clarify.request.server`); since SPEC 0.382 `decline` also on the agent's own
/// question.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum ClarifyAction {
    /// The answers are the input, also none (the link's Done).
    Accept,
    Decline,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum PeerMode {
    Send,
    Ask,
    /// Since SPEC 0.311: the sender's reaction to a message the target sent it
    /// ([`PeerReaction`]); it never starts a turn.
    Reaction,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum ArtifactKind {
    File,
    Image,
    Diff,
    Html,
    Text,
    /// A zip of a page and its files, or of one file, that `hqc_publish` publishes by a
    /// public link (since SPEC 0.209).
    Site,
    #[serde(other)]
    Unknown,
}

/// One question of `clarify.request` (SPEC §4). The Claude Code adapter maps `id` to the
/// question text that `AskUserQuestion` expects in `answers` (SPEC §8.1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct ClarifyQuestion {
    pub id: String,
    pub text: String,
    /// A short label of the question (`AskUserQuestion`'s `header`, since SPEC 0.67).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub options: Option<Vec<String>>,
    /// What each option means, in the order and number of `options`, `""` for an option
    /// without one (since SPEC 0.67); absent when no option has a description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub option_descriptions: Option<Vec<String>>,
    /// A mockup of each option shown as plain text (`AskUserQuestion`'s `preview`), by the
    /// rule of `option_descriptions` (since SPEC 0.199); absent when no option has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub option_previews: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub multi: Option<bool>,
    /// A field an MCP server's form requires (its schema's `required`, since SPEC 0.180).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub required: bool,
    /// What the free-text answer of an MCP server's form field must read as (since SPEC 0.180);
    /// absent for text, a boolean, an enum.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<AnswerInput>,
}

/// The kind of a free-text answer of an MCP server's form field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum AnswerInput {
    Integer,
    Number,
    #[serde(other)]
    Unknown,
}

/// The secret an `hqc_secret` card asks for (SPEC §4, since 0.147).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct SecretAsk {
    pub name: String,
    pub kind: crate::frame::SecretKind,
    /// The Vaultwarden entry the agent proposes (only where its worker reads Vaultwarden,
    /// in its `worker.toml`); the owner confirms or changes it on the card.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vault: Option<String>,
    /// The field of that entry the agent proposes, when it is not the password; only where the
    /// worker also reads fields (`hello.capabilities.vault_fields`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vault_field: Option<String>,
    /// The worker reads Vaultwarden and fields of an entry (`capabilities.vault_fields`): the
    /// card offers the vault even when the agent named no entry, and a "Field" box. A worker
    /// that reads no fields never gets it, since it would ignore a field and give the password.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reads_vault: bool,
}

/// One subagent of `subagents.live` (SPEC §4, since 0.101), or (since 0.127) one background
/// shell command of the agent, with only `task_id`, `description`, `duration_ms`, `call_id`,
/// `kind`, `stoppable` and (since 0.362) `long_run_notes`; since 0.169 also a Monitor watcher (as a command), the wakeup the
/// agent armed (`task_id` and `call_id` of its call, `description` its reason, `due_in_ms`) or a
/// cron job of the agent (`task_id` its job id, `description` its prompt, `activity` its
/// schedule in words, `call_id` of its `CronCreate`, `due_in_ms`), neither `stoppable`; and
/// (since 0.415) a Workflow of the agent, a row as a subagent's without `activity`, `retry`
/// and `long_run_notes`, with its `workflow`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct LiveSubagent {
    pub task_id: String,
    /// Its task (Claude Code: `description` of its `task_started`).
    pub description: String,
    /// What it does now (Claude Code: `description` of its latest `task_progress`); absent
    /// before any progress.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_uses: Option<u64>,
    /// How long it has run when the list was sent, by the worker's clock.
    pub duration_ms: u64,
    /// `call_id` of the `tool.call` that started it (Claude Code: `tool_use_id` of its
    /// `task_started`; since SPEC 0.135); absent before that comes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call_id: Option<String>,
    /// A subagent or a background command (since SPEC 0.141), a Monitor watcher, a wakeup or a
    /// cron job (since SPEC 0.169); absent from an older worker.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<LiveKind>,
    /// The runtime stops it alone on `session.stop_task` (since SPEC 0.161): a subagent's row,
    /// a command's and (since SPEC 0.169) a Monitor's; absent — false, every row of an older
    /// worker.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stoppable: bool,
    /// Whether the worker tells the agent when the task runs long (since SPEC 0.362): `true`
    /// while it does, `false` once the owner turned the notes off for this task
    /// (`session.long_run_notes`); absent on a row the worker sends no such notes about (a
    /// Monitor, a wakeup, a cron job, a task the worker does not watch) and from an older worker.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub long_run_notes: Option<bool>,
    /// Milliseconds until a wakeup or a cron job fires when the list was sent, by the worker's
    /// clock, 0 once due (since SPEC 0.169); only on those rows, and on a cron job only while
    /// its next fire is known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due_in_ms: Option<u64>,
    /// Its request to the model API failed and will be retried (since SPEC 0.179; Claude
    /// Code: the `subagent_retry` of its `tool_progress`, until the one that says the retry
    /// resolved); absent otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry: Option<ApiRetry>,
    /// Only on a Workflow's row (since SPEC 0.415): its phases and agents as the runtime last
    /// said them; absent before it said any, or when they are too large for a message (SPEC
    /// §8.1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow: Option<WorkflowProgress>,
}

/// Where a Workflow is (SPEC §4, since 0.415; Claude Code: the `workflow_progress` of its
/// `task_progress`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct WorkflowProgress {
    /// The titles of its phases, in their order; empty: its script has none.
    pub phases: Vec<String>,
    /// Its agents so far, in the order the runtime numbers them.
    pub agents: Vec<WorkflowAgent>,
}

/// One agent of a Workflow (SPEC §4, since 0.415).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct WorkflowAgent {
    pub label: String,
    /// The index of its phase in [`WorkflowProgress::phases`]; absent: it is in none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase: Option<u32>,
    pub state: WorkflowAgentState,
    /// What it does now, its last tool and what the runtime says of that call; only while it
    /// runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity: Option<String>,
    /// Why it failed; only on a `failed` one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_uses: Option<u64>,
    /// From the start of the Workflow to its own start; absent while it is queued.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_ms: Option<u64>,
    /// How long it ran, or has run when this was sent; absent while it is queued.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
}

/// How an agent of a Workflow stands (SPEC §4, since 0.415): `stopped` is one the end of the
/// run cut off.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum WorkflowAgentState {
    Queued,
    Running,
    Done,
    Failed,
    Stopped,
    #[serde(other)]
    Unknown,
}

/// One schedule of `schedules.live` (SPEC §4, since 0.169): an enabled schedule of the session
/// with a next run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct LiveSchedule {
    pub schedule_id: Uuid,
    pub message: String,
    /// Milliseconds until its next run when the list was sent, by the hub's clock, 0 when due.
    pub due_in_ms: u64,
    /// The pattern of a recurring schedule; absent for a one-off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cron: Option<String>,
    /// The time of a one-off; absent for a recurring one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<DateTime<Utc>>,
    pub timezone: String,
}

/// The largest value of one key of a live card, in bytes of its JSON (SPEC 0.313).
pub const CARD_MAX_VALUE: usize = 256 * 1024;
/// The largest of all values of a live card together, in bytes of their JSON.
pub const CARD_MAX_VALUES: usize = 512 * 1024;

/// How a live card stands (SPEC 0.313, §4): `live` while its script runs; `done` when the script
/// exited with 0; `stopped` when the owner's ■, an archive or a replacement ended it; `failed`
/// when it exited with another code or on a signal; `lost` when it died with the worker.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "lowercase")]
pub enum CardState {
    Live,
    Done,
    Stopped,
    Failed,
    Lost,
    #[serde(other)]
    Unknown,
}

/// What a row of `subagents.live` is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum LiveKind {
    Agent,
    Command,
    /// A Monitor watcher of the agent (since SPEC 0.169).
    Monitor,
    /// The wakeup the agent armed with `ScheduleWakeup` (since SPEC 0.169).
    Wakeup,
    /// A job of the agent's `CronCreate` (since SPEC 0.169).
    Cron,
    /// A Workflow of the agent, many subagents run by a script (since SPEC 0.415).
    Workflow,
    #[serde(other)]
    Unknown,
}

/// A request to the model API that failed and will be retried (SPEC §4, §5.4; Claude Code:
/// `system/api_retry`, a subagent's `subagent_retry`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct ApiRetry {
    pub attempt: u32,
    pub max_retries: u32,
    /// How long the runtime waits before the next attempt.
    pub retry_delay_ms: u64,
    /// The HTTP status of the failed attempt; absent when it got no response.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_status: Option<u16>,
    /// When the usage limit that refused the attempt resets, Unix seconds (since SPEC 0.418;
    /// Claude Code: `usage_limit.resets_at`); absent when the answer named no such time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets_at: Option<i64>,
}

/// The subagent that asks in `approval.request` and `clarify.request` (SPEC §4, since 0.181):
/// its `task_id` as `subagents.live` names it, and its task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct RequestSubagent {
    pub task_id: String,
    pub description: String,
}

/// The session that decides a session's permission requests (since SPEC 0.300): its id and
/// address `<project-slug>/<session-slug>`. In `approval.request` and `approval.response` the
/// hub writes it from its own state, never from a worker's event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct ApproverRef {
    pub session_id: Uuid,
    pub address: String,
}

/// `peer.message.approval` (since SPEC 0.300): the hub's request to an approver, written for
/// the permission request `request_id` of the session `session_id`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct PeerApproval {
    pub session_id: Uuid,
    pub request_id: String,
}

/// Why a request that was with an approver went to the owner (since SPEC 0.300).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum HandoverWhy {
    /// The approver sent it back (`hqc_decide owner`).
    Declined,
    /// The approver did not answer in time.
    Timeout,
    /// The approver could not be asked, or was lost while the request was with it.
    Unavailable,
    /// The owner changed the session's mode or its approver.
    ModeChanged,
}

/// `approval.request.handover` (since SPEC 0.300): the request was with `approver` and is the
/// owner's now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct RequestHandover {
    pub why: HandoverWhy,
    pub approver: ApproverRef,
}

/// What a background task spent, in `system task_notification` (SPEC §4, since 0.181; Claude
/// Code: the `usage` of its `task_notification`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct TaskUsage {
    pub total_tokens: u64,
    pub tool_uses: u64,
    pub duration_ms: u64,
}

/// The tokens behind a `usage`'s `cost_usd` (SPEC §4, since 0.285).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct CostTokens {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
}

/// One model's part of a turn's `usage` (SPEC §4, since 0.397).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct ModelCost {
    pub model: String,
    pub tokens: CostTokens,
    /// Its part of `cost_usd`; absent for a runtime that gives no cost.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
}

/// How far a task of the agent's task list is (SPEC §4, since 0.223).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    Pending,
    InProgress,
    Completed,
    #[serde(other)]
    Unknown,
}

/// One task of the agent's task list in `tasks` (SPEC §4, since 0.223).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct AgentTask {
    pub subject: String,
    pub status: TaskStatus,
    /// What the agent is doing while the task is in progress, as the runtime names it
    /// (Claude Code: `activeForm`); absent when it names none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_form: Option<String>,
}

/// An answer in `clarify.response.answers`: one string, or several for `multi` questions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(untagged)]
pub enum ClarifyAnswer {
    One(String),
    Many(Vec<String>),
}

/// Event payloads, SPEC §4. The `type` discriminator uses the spec's dotted names.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(tag = "type", content = "payload")]
pub enum EventKind {
    #[serde(rename = "user.message")]
    UserMessage {
        text: String,
        #[serde(default)]
        artifact_ids: Vec<Uuid>,
        /// The hub cron sent it for this `ScheduledMessage` (SPEC §16), on behalf of the
        /// owner.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        schedule_id: Option<Uuid>,
        /// The hub stored it for this session's trigger (SPEC §16, since 0.354), on behalf of the
        /// owner: the message of a run or its reminder to save the memory.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        trigger_id: Option<Uuid>,
        /// Set by the hub: the agent's text or, since SPEC 0.208, its thinking was being
        /// written when the input came, so clients show it under that text (since SPEC 0.108);
        /// absent when false.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        during_text: bool,
        /// The runtime took it into the turn already running (SPEC §17.2): the hub sets it
        /// when the worker acks the input `joined`. Absent when false.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        joined: bool,
        /// The runtime wrote it into the agent's history without a turn, at the owner's Stop
        /// (SPEC 0.231) or as an owner's reaction without a turn (SPEC 0.303): the hub sets it when the
        /// worker acks the input `quiet`. Absent when false.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        quiet: bool,
        /// With `joined` or `quiet` (since SPEC 0.221): the `seq` of the last event of the
        /// session that is no input, stored before the hub took the ack; set by the hub in the
        /// same write (SPEC §6). Absent when there is none.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        joined_after: Option<i64>,
        /// The owner typed it in the input route (since SPEC 0.219): the only kind of message
        /// that can be taken back or sent now. Set by the hub; absent when false.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        human: bool,
        /// The text is the owner's reaction to a piece of an agent's text: the hub checks
        /// and stores it with the owner's input (SPEC §6). Absent on any other message.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reaction: Option<Reaction>,
        /// The owner asked for it after the turn that runs: the agent gets it as a turn of its
        /// own once that turn is over. Set by the hub; absent when false.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        after_turn: bool,
    },
    /// Transport only, never stored (SPEC §4, §5.2).
    #[serde(rename = "agent.delta")]
    AgentDelta {
        text: String,
        /// The runtime abandoned the attempt that wrote the text so far (since SPEC 0.161): the
        /// hub and clients drop that text, and the thinking being written with it; `text` is
        /// empty. Absent when false.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        reset: bool,
        /// A piece of the agent's thinking being written, not of its answer (since SPEC
        /// 0.208); absent when false.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        thinking: bool,
    },
    /// The subagents the agent runs now, the whole list in the order they started, then (since
    /// SPEC 0.127) its background shell commands, and (since SPEC 0.169) its Monitor watchers,
    /// its wakeup and its cron jobs; empty: none (since SPEC 0.101). Transport only, never
    /// stored (SPEC §4, §5.2).
    #[serde(rename = "subagents.live")]
    SubagentsLive { agents: Vec<LiveSubagent> },
    /// The output tokens per second the agent and its subagents spent over the last 20 s
    /// (text, thinking and tool input; reading context does not count; a subagent's response
    /// counts when it ends), sent when it changes and 0 once the agent stops. Transport only,
    /// never stored (SPEC §4, §5.2).
    #[serde(rename = "tokens.rate")]
    TokensRate { output_per_s: u32 },
    /// The session's enabled schedules (SPEC §16) with a next run, the next one first; empty:
    /// none (since SPEC 0.169). Written by the hub only, transport only, never stored (SPEC
    /// §4, §5.2).
    #[serde(rename = "schedules.live")]
    SchedulesLive { schedules: Vec<LiveSchedule> },
    #[serde(rename = "agent.message")]
    AgentMessage {
        text: String,
        r#final: bool,
        /// `event_id` of the input that started the turn.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        in_reply_to: Option<Uuid>,
        /// A reply the runtime wrote itself instead of the model (an API error, "Credit
        /// balance is too low"; since SPEC 0.67); absent when false.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        runtime: bool,
        /// An interrupt cut the reply off before the runtime finished it (Stop, "No" to a
        /// permission request; since SPEC 0.161); absent when false.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        interrupted: bool,
        /// The runtime's reply to a model refusal (`stop_reason: "refusal"`; since SPEC
        /// 0.168); absent when false.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        refusal: bool,
        /// Written by the hub (since SPEC 0.300): the turn this reply ends was started by a
        /// request to an approver (`session.input.approval`), so the reply is not a message for
        /// the owner; absent when false.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        approval_turn: bool,
    },
    #[serde(rename = "agent.thinking")]
    AgentThinking {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        duration_ms: Option<u64>,
    },
    #[serde(rename = "tool.call")]
    ToolCall {
        call_id: String,
        tool: String,
        args_preview: String,
    },
    #[serde(rename = "tool.result")]
    ToolResult {
        call_id: String,
        result_preview: String,
        error: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error_text: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        duration_ms: Option<u64>,
        /// A diff, or the whole text of a result longer than `result_preview` (Claude Code,
        /// since SPEC 0.180: its first 2 MiB).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        artifact_id: Option<Uuid>,
        /// The result's images, in order (since SPEC 0.180); absent when none.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        artifact_ids: Vec<Uuid>,
        /// The change to the file of an Edit, a MultiEdit or a Write of Claude Code; absent
        /// for a failed call, a change it gives no diff of (an unchanged file, one too large, a
        /// diff that took too long) and any other call.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        patch: Option<Patch>,
    },
    #[serde(rename = "approval.request")]
    ApprovalRequest {
        request_id: String,
        /// The `tool.call` the request is for (Claude Code, since SPEC 0.411); a subagent's call
        /// is not among the session's events. Absent from other runtimes and in the hub's cards.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        call_id: Option<String>,
        tool: String,
        description: String,
        /// The call's arguments as `tool.call.args_preview` carries them: the card shows the
        /// whole command and every argument from it (since SPEC 0.207).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        args_preview: Option<String>,
        options: Vec<ApprovalOption>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expires_at: Option<DateTime<Utc>>,
        /// What the worker's `[permissions]` say about this call (SPEC §8.1, §14); absent
        /// when no rule matches.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        policy_hint: Option<PolicyHint>,
        /// hqc rules the worker suggests for "Allow in this folder" (since SPEC 0.52, T48):
        /// one per simple part of a Bash command, the tool name for another tool; absent when
        /// the session has no workspace or the worker cannot split the command.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        rule_suggestions: Option<Vec<RuleSuggestion>>,
        /// What an `hqc_secret` asks for (since SPEC 0.147): only in the hub's own card (`tool:
        /// hqc_secret`); the hub drops it from a worker's event, so no card but its own asks
        /// the owner for a secret.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        secret: Option<SecretAsk>,
        /// Why the runtime asks (Claude Code: `decision_reason`, since SPEC 0.180; since 0.217,
        /// for a call an ask rule caught, the adapter's own text naming the rule and its source).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
        /// The runtime's name of the tool (Claude Code: `display_name`, since SPEC 0.180).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        display_name: Option<String>,
        /// Only a person may answer it (since SPEC 0.180): no stored rule and no
        /// `auto_approve`; absent when false.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        human_only: bool,
        /// The subagent whose call it is (since SPEC 0.181); absent for the agent itself and
        /// for a subagent the worker does not know.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        subagent: Option<RequestSubagent>,
        /// The session has an approver on the worker now (since SPEC 0.300); the hub gives a
        /// request to the approver only when this is set. Absent when false.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        approver_mode: bool,
        /// An ask rule of the owner's `permissions.ask` raised the request (since SPEC 0.300:
        /// the runtime's `decision_reason_type: "rule"` or `matched_ask_rule`); absent when false.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        ask_rule: bool,
        /// The runtime marks the call a safety check (since SPEC 0.300): Claude Code's
        /// `decision_reason_type: "safetyCheck"`, or `classifier_approvable` set, which it sends
        /// when a safety check sits anywhere in the reason, also nested in a compound command
        /// whose type is `subcommandResults`; absent when false.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        safety_check: bool,
        /// Written by the hub (since SPEC 0.300): the session the request is given to. The hub
        /// drops it from a worker's event.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        approver: Option<ApproverRef>,
        /// Written by the hub (since SPEC 0.300): the request went back from an approver to the
        /// owner. The hub drops it from a worker's event.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        handover: Option<RequestHandover>,
    },
    #[serde(rename = "approval.response")]
    ApprovalResponse {
        request_id: String,
        option_id: String,
        /// A user id, `auto` or (since SPEC 0.300) `approver`.
        by: String,
        /// The user's text with a deny option: "Reply with text instead" (T26). It
        /// goes to the runtime with the denial; the client shows it as the user's message.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<String>,
        /// The session that answered, with `by: "approver"` (since SPEC 0.300).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        approver: Option<ApproverRef>,
        /// The approver denied without a `message`, so the turn stops (since SPEC 0.300);
        /// absent when false.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        stopped: bool,
    },
    /// The hub's own event (since SPEC 0.300): the request `request_id` went from an approver
    /// back to the owner; `request` is a copy of the card fields of its `approval.request` (tool,
    /// description, arguments, options), so a client builds the card from this event alone.
    #[serde(rename = "approval.handover")]
    ApprovalHandover {
        request_id: String,
        why: HandoverWhy,
        /// The approver's text for the owner (`hqc_decide owner`); absent for the other reasons.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
        approver: ApproverRef,
        request: serde_json::Value,
    },
    #[serde(rename = "approval.cancel")]
    ApprovalCancel {
        request_id: String,
        reason: CancelReason,
    },
    #[serde(rename = "clarify.request")]
    ClarifyRequest {
        request_id: String,
        questions: Vec<ClarifyQuestion>,
        /// The MCP server that asks (Claude Code: `elicitation`, since SPEC 0.180); absent: the
        /// agent asks.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        server: Option<String>,
        /// The server's text above the questions.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<String>,
        /// The page the server sends the person to, with no questions.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        url: Option<String>,
        /// As in `approval.request` (since SPEC 0.181).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        subagent: Option<RequestSubagent>,
    },
    /// `answers` is keyed by `ClarifyQuestion::id`.
    #[serde(rename = "clarify.response")]
    ClarifyResponse {
        request_id: String,
        answers: BTreeMap<String, ClarifyAnswer>,
        /// `accept` only for an MCP server's request (since SPEC 0.180).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        action: Option<ClarifyAction>,
    },
    #[serde(rename = "clarify.cancel")]
    ClarifyCancel {
        request_id: String,
        reason: CancelReason,
    },
    #[serde(rename = "attachment")]
    Attachment {
        artifact_id: Uuid,
        kind: ArtifactKind,
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        caption: Option<String>,
    },
    #[serde(rename = "peer.message")]
    PeerMessage {
        from_session_id: Uuid,
        /// The sender's address `<project-slug>/<session-slug>` when it sent (since 0.34).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Option<String>,
        text: String,
        mode: PeerMode,
        /// Only for `mode: ask`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_id: Option<String>,
        /// Files the sender gave with `files` (since 0.46, T41): artifacts of the owner,
        /// downloaded into the target's inbox like a user's attachments (SPEC §12).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        artifact_ids: Vec<Uuid>,
        /// Set by the hub: the agent's text or, since SPEC 0.208, its thinking was being
        /// written when the message came, so clients show it under that text (since SPEC
        /// 0.108); absent when false.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        during_text: bool,
        /// As on `user.message`: on a room's input and on a message of mode `send` (since SPEC
        /// 0.172 and 0.174, §17.2), and of mode `ask` (since SPEC 0.302). Absent when false.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        joined: bool,
        /// As on `user.message` (since SPEC 0.231). Absent when false.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        quiet: bool,
        /// As on `user.message` (since SPEC 0.221).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        joined_after: Option<i64>,
        /// Written by the hub (since SPEC 0.300): the message is the hub's request to an approver
        /// to decide a permission request of the sender; absent otherwise.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        approval: Option<PeerApproval>,
        /// Written by the hub (since SPEC 0.302) on a send stored in the asker: the `request_id`
        /// of the ask this send answered while the ask's question joined the target's running
        /// turn; the ask's reply shows it, the feed leaves it out. Absent otherwise.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reply_to_ask: Option<String>,
        /// Only for `mode: reaction` (since SPEC 0.311).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reaction: Option<PeerReaction>,
    },
    #[serde(rename = "usage")]
    Usage {
        input_tokens: u64,
        output_tokens: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cache_read: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cache_write: Option<u64>,
        /// Cost of this turn (SPEC §4); Claude Code: the growth of `total_cost_usd`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cost_usd: Option<f64>,
        /// The tokens behind `cost_usd`, where they are not this turn's own: the growth of the
        /// runtime's cumulative per-model counts over the same span as the cost (Claude Code:
        /// `modelUsage` since the baseline of the cost), with what background subagents spent;
        /// since SPEC 0.285.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cost_tokens: Option<CostTokens>,
        /// The models the turn spent on with the part of each, where another one than `model`
        /// had a part in it (a subagent on another model), and for Codex where a subagent had;
        /// since SPEC 0.397.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        cost_models: Vec<ModelCost>,
        /// The runtime's cumulative cost of the whole runtime session after this turn
        /// (Claude Code: `result.total_cost_usd`, carried over `--resume`), if it reports one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_cost_usd: Option<f64>,
        /// The runtime's cumulative tokens of the whole runtime session after this turn:
        /// input, output, cache reads and cache writes summed (Claude Code:
        /// `result.modelUsage` summed over its models, carried over `--resume` and reset by
        /// `/clear` like `total_cost_usd`); since SPEC 0.229.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_tokens: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        /// Tokens the main agent's context holds after this turn's last API response (Claude
        /// Code: input, cache reads, cache writes and output of that response, or the size a
        /// compaction reported); since SPEC 0.222. Only on a turn's `usage` with tokens.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        context_tokens: Option<u64>,
        /// Tokens the context may hold before the runtime compacts it by itself (Claude Code:
        /// `contextWindow` less the output reserve and a margin); since SPEC 0.222.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        context_limit: Option<u64>,
        /// Seconds the runtime's prompt cache of the session has left when the turn ends,
        /// counted from the request (Claude Code: 3600 or 300, as the cache writes were made,
        /// less the seconds since the last response started); since SPEC 0.222.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cache_ttl_s: Option<u64>,
    },
    /// The agent's task list as it stands after a change, the whole list; empty: none (SPEC §4,
    /// since 0.223). Written by the worker, stored: the latest one is the list.
    #[serde(rename = "tasks")]
    Tasks { items: Vec<AgentTask> },
    #[serde(rename = "status")]
    Status {
        state: SessionState,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
        /// On the `idle` that ends a turn: `event_id` of the input that started it (since SPEC
        /// 0.67); absent on other statuses and from older workers.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        in_reply_to: Option<Uuid>,
    },
    #[serde(rename = "system")]
    System {
        text: String,
        code: String,
        /// Only with `worker_log`, a log line of the worker (SPEC §10.2): `warn` or `error`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        level: Option<String>,
        /// Only with `task_notification`: `call_id` of the `tool.call` that started the task
        /// (since SPEC 0.135); absent when the runtime does not name it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        call_id: Option<String>,
        /// Only with `task_notification`: how the task ended, as the runtime says it
        /// (Claude Code: `completed`, `failed`, `stopped`; since SPEC 0.135).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        status: Option<String>,
        /// Only with `task_notification`: the runtime's id of the task (Claude Code: its
        /// `task_id`, a subagent's `agentId`; since SPEC 0.135).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        task_id: Option<String>,
        /// Only with `room_passed`, in a room: the agent's session that passed (since SPEC
        /// 0.172, §7.1.1).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from_session_id: Option<Uuid>,
        /// Only with `task_notification`: what the task spent, when the runtime says it
        /// (since SPEC 0.181).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        usage: Option<TaskUsage>,
        /// Only with `task_notification` of a Workflow: its last state (since SPEC 0.415),
        /// absent when it is too large for a message (SPEC §8.1).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        workflow: Option<WorkflowProgress>,
        /// Only with [`SESSION_FORKED`]: its fields sit next to `text` and `code`.
        // ts-rs cannot flatten an `Option`: client/src/wire-check.ts adds these fields.
        #[cfg_attr(test, ts(skip))]
        #[serde(flatten, default, skip_serializing_if = "Option::is_none")]
        fork: Option<SessionForked>,
        /// Only with `context_compacted`, when the runtime said (since SPEC 0.179): its fields
        /// sit next to `text` and `code`.
        // ts-rs cannot flatten an `Option`: client/src/wire-check.ts adds these fields.
        #[cfg_attr(test, ts(skip))]
        #[serde(flatten, default, skip_serializing_if = "Option::is_none")]
        compaction: Option<ContextCompacted>,
        /// Only with `model_not_switched` (since SPEC 0.179): the model the runtime kept, which
        /// the hub makes the session's.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        /// Only with [`GOAL`] (since SPEC 0.218): the goal and how it stands.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        goal: Option<GoalStatus>,
        /// Only with `secret_shared` (since SPEC 0.346): the secret the agent made for the
        /// owner's Copy; never its value.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        shared_secret: Option<SharedSecret>,
        /// Only with `mcp_not_connected` and `mcp_server_status` (since SPEC 0.416): the MCP
        /// servers the line speaks of, each with its status.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mcp_servers: Option<Vec<McpServerStatus>>,
    },
    /// Events of the session the runtime took back (since SPEC 0.179; Claude Code: the
    /// answer of a model that refused, replaced by another model's): clients do not show
    /// them. Nothing is deleted.
    #[serde(rename = "retraction")]
    Retraction { event_ids: Vec<Uuid> },
    /// A side question the owner asked the session's agent (SPEC 0.232, §4): written by the
    /// hub only. The agent never gets it in its input; the feed shows it with its answer.
    #[serde(rename = "side.question")]
    SideQuestion {
        text: String,
        /// Set by the hub: the agent's text or thinking was being written when the question
        /// came, so clients show its block under that text, as an input's (SPEC 0.108);
        /// absent when false.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        during_text: bool,
    },
    /// What the runtime answered to side question `question` (the `event_id` of its
    /// `side.question`), written by the worker (SPEC 0.232, §4): the answer in `text`, or in
    /// `error` why there is none (the runtime's error or notice, a process that ended, no
    /// answer); exactly one of them is set.
    #[serde(rename = "side.answer")]
    SideAnswer {
        question: Uuid,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// The session's agent reacted to a piece of a message of the owner or of another session
    /// in this session (`hqc_react`, SPEC 0.311), written by the hub only. The latest one for
    /// the same `seq`, `at` and `len` counts; one without `emoji` takes the reaction back.
    #[serde(rename = "agent.reaction")]
    AgentReaction {
        /// The `seq` of the `user.message` or `peer.message` the piece is in.
        seq: u64,
        /// Letters and digits in the message before the piece, and in the piece (as an owner's
        /// reaction counts them); 0 and the message's count for the whole message.
        at: u32,
        len: u32,
        /// The piece as the agent quoted it; absent for the whole message.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        quote: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        emoji: Option<String>,
        /// The meaning of `emoji` in the list when the agent reacted.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        meaning: Option<String>,
        /// The reacting session, and its address then.
        from_session_id: Uuid,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Option<String>,
    },
    /// A live card started (since SPEC 0.313, §4): a page of the agent that a script keeps up
    /// to date (`hqc_card`). Written by the worker when it runs `command`; the feed shows the
    /// card at this place. `request_id` is the `hqc_card` call, `artifact_id` the page (an
    /// artifact of kind `html`, which the event keeps from the artifact cleanup), `boot_id` the
    /// worker's start the script runs under.
    #[serde(rename = "card")]
    Card {
        card_id: Uuid,
        request_id: String,
        title: String,
        command: String,
        artifact_id: Uuid,
        boot_id: Uuid,
    },
    /// A live card ended (since SPEC 0.313, §4): `state` is `done`, `stopped`, `failed` or
    /// `lost`; `code` the script's exit code and `signal` the signal that killed it, when
    /// there is one; `error_tail` the last of its stderr; `values` the card's last values (a
    /// `data:` string over 32 KiB is replaced by a mark in the stored event, `<image N bytes>`).
    #[serde(rename = "card.ended")]
    CardEnded {
        card_id: Uuid,
        state: CardState,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        code: Option<i32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        signal: Option<String>,
        error_tail: String,
        values: serde_json::Map<String, serde_json::Value>,
        artifact_id: Uuid,
    },
    /// The values of a live card (since SPEC 0.313, §4). Transport only, never stored, like
    /// `subagents.live`: the worker sends it after the hub acked the card's `card` event, and
    /// again, whole, for every live card after a reconnect. With `full: false` `values` holds
    /// only the keys that changed and a `null` deletes its key; with `full: true` it is every
    /// value and replaces the hub's. `error_tail` is the card's stderr tail, when it changed.
    #[serde(rename = "card.state")]
    CardState {
        card_id: Uuid,
        values: serde_json::Map<String, serde_json::Value>,
        full: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error_tail: Option<String>,
    },
    /// An event type this build does not know; stored and passed on as is, not rendered.
    /// Never matches a known type: a known type with a bad payload is an error.
    #[serde(untagged)]
    Unknown {
        #[serde(deserialize_with = "unknown_type")]
        r#type: String,
        #[serde(default)]
        payload: serde_json::Value,
    },
}

impl EventKind {
    /// `type` values of the known variants, in SPEC §4 order.
    pub const TYPES: &'static [&'static str] = &[
        "user.message",
        "agent.delta",
        "subagents.live",
        "tokens.rate",
        "schedules.live",
        "agent.message",
        "agent.thinking",
        "tool.call",
        "tool.result",
        "approval.request",
        "approval.response",
        "approval.handover",
        "approval.cancel",
        "clarify.request",
        "clarify.response",
        "clarify.cancel",
        "attachment",
        "peer.message",
        "usage",
        "tasks",
        "status",
        "system",
        "retraction",
        "side.question",
        "side.answer",
        "agent.reaction",
        "card",
        "card.ended",
        "card.state",
    ];
}

/// Serde falls back to the untagged `Unknown` on any error of the tagged variants;
/// rejecting known names here keeps a malformed known event an error.
fn unknown_type<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let t = String::deserialize(d)?;
    if EventKind::TYPES.contains(&t.as_str()) {
        return Err(serde::de::Error::custom(format!(
            "invalid payload for event type `{t}`"
        )));
    }
    Ok(t)
}

/// A stored event (SPEC §3 Event). `seq` is assigned by the hub and absent on the wire
/// from worker to hub.
///
/// For the hub's logic only: the hub stores and serves the payload as received and never
/// writes it back from this type, since `Unknown` enum values do not round-trip (SPEC §5.2).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Event {
    pub session_id: Uuid,
    pub event_id: Uuid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seq: Option<u64>,
    pub ts: DateTime<Utc>,
    pub author: Author,
    #[serde(flatten)]
    pub kind: EventKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chain: Option<Chain>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_op_id: Option<String>,
    /// Only on `user.message` and `peer.message`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery: Option<Delivery>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivered_at: Option<DateTime<Utc>>,
    /// Only on the final `agent.message` that answered an `hqc_ask`, from the hub to clients:
    /// when the asking worker acknowledged the reply (SPEC §6, §7.1). Never stored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_delivered_at: Option<DateTime<Utc>>,
}

/// `system.code` of a fork in a Claude Code transcript (SPEC §4, §9.3). The payload carries,
/// besides `text` and `code`, the fields of [`SessionForked`].
pub const SESSION_FORKED: &str = "session_forked";

/// `system.code` of a session that waits for a slot of its worker (SPEC §17.3).
pub const WAITING_FOR_SLOT: &str = "waiting_for_slot";

/// `system.code` of a model switch the runtime refused (SPEC §4, since 0.179). The payload
/// carries `model`, the model the runtime kept, which the hub makes the session's.
pub const MODEL_NOT_SWITCHED: &str = "model_not_switched";

/// `system.code` of a change in the session's goal (`/goal`, SPEC §4, since 0.218). The payload
/// carries [`GoalStatus`] as `goal`.
pub const GOAL: &str = "goal";

/// The goal of a session and how it stands (SPEC §4, since 0.218): the condition the runtime
/// keeps the agent working until it holds, and the runtime's own check of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct GoalStatus {
    pub condition: String,
    /// `set`, `unmet` (a check that did not pass), `met`, `failed` (the runtime judged the
    /// condition impossible) or `cleared`.
    pub state: String,
    /// The runtime's reason of a check, when it gave one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// With `met` and `failed`: how many checks it took.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checks: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens: Option<u64>,
}

/// A secret the agent made and handed to the owner with `hqc_share_secret` (SPEC §4, since
/// 0.346). The value is not in the event: the hub keeps it in memory and gives it to the
/// owner's `POST /api/sessions/{id}/secrets/{secret_id}/value`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct SharedSecret {
    pub secret_id: Uuid,
    pub name: String,
    pub purpose: String,
}

/// An MCP server of `system mcp_not_connected` and `mcp_server_status` (SPEC §4, since 0.416):
/// its name and the status the runtime gives it (Claude Code: `connected`, `failed`,
/// `needs-auth`, `pending`, `disabled`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct McpServerStatus {
    pub name: String,
    pub status: String,
}

/// Extra payload of `system session_forked` (SPEC §4, §9.3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct SessionForked {
    /// The record that got a second line of turns.
    pub at_uuid: Uuid,
    /// Who started the later line: `vscode` (anyone outside hqc) or `hqc`.
    pub branch_from: String,
    /// Turns (prompts) of the other line, missing from the context of the new one.
    pub orphaned_turns: u32,
}

/// Extra payload of `system context_compacted` (SPEC §4, since 0.179; Claude Code: the
/// `compact_metadata` of `system/compact_boundary`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct ContextCompacted {
    /// `auto` | `manual` (`/compact`).
    pub trigger: String,
    /// The context's tokens before the compaction.
    pub pre_tokens: u64,
    /// And after it; absent when the runtime did not say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub post_tokens: Option<u64>,
}

impl Event {
    /// Id of `system session_forked` at record `at_uuid`: one event per fork point, whoever
    /// reports it and however often (SPEC §9.3).
    pub fn id_of_fork(at_uuid: &Uuid) -> Uuid {
        Uuid::new_v5(&CLAUDE_RECORD_NS, format!("{at_uuid}/fork").as_bytes())
    }

    /// Deterministic event id for an event derived from a Claude Code jsonl record (SPEC §3).
    pub fn id_from_claude_record(record_uuid: &Uuid) -> Uuid {
        Uuid::new_v5(&CLAUDE_RECORD_NS, record_uuid.as_bytes())
    }

    /// Event id of content block `index` of a jsonl record (SPEC §3 Event, §9.2): block 0 is
    /// [`Event::id_from_claude_record`], block `i > 0` v5 of `"<uuid>/<i>"`. The adapter,
    /// the mirror and the import all use it, so one fact from two sources has one id.
    pub fn id_from_claude_block(record_uuid: &Uuid, index: usize) -> Uuid {
        if index == 0 {
            Self::id_from_claude_record(record_uuid)
        } else {
            Uuid::new_v5(
                &CLAUDE_RECORD_NS,
                format!("{record_uuid}/{index}").as_bytes(),
            )
        }
    }

    /// Event id of a further event `part` drawn from content block `index` of a jsonl record,
    /// beside the block's own ([`Event::id_from_claude_block`]): v5 of
    /// `"<uuid>/<index>/<part>"`. The mirror names the `clarify.request` and
    /// `clarify.response` of an answered `AskUserQuestion` so (SPEC §3 Event, §9.1).
    pub fn id_from_claude_part(record_uuid: &Uuid, index: usize, part: &str) -> Uuid {
        Uuid::new_v5(
            &CLAUDE_RECORD_NS,
            format!("{record_uuid}/{index}/{part}").as_bytes(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    /// Every `type` from the SPEC §4 table, written out by hand.
    const SPEC_EVENT_TYPES: &[&str] = &[
        "user.message",
        "agent.delta",
        "subagents.live",
        "tokens.rate",
        "schedules.live",
        "agent.message",
        "agent.thinking",
        "tool.call",
        "tool.result",
        "approval.request",
        "approval.response",
        "approval.handover",
        "approval.cancel",
        "clarify.request",
        "clarify.response",
        "clarify.cancel",
        "attachment",
        "peer.message",
        "usage",
        "tasks",
        "status",
        "system",
        "retraction",
        "side.question",
        "side.answer",
        "agent.reaction",
        "card",
        "card.ended",
        "card.state",
    ];

    /// Wire examples shared with the TS client (`examples/wire/event.<type>.json`).
    const EXAMPLES: &[(&str, &str)] = &[
        (
            "user.message",
            include_str!("../examples/wire/event.user.message.json"),
        ),
        (
            "agent.delta",
            include_str!("../examples/wire/event.agent.delta.json"),
        ),
        (
            "subagents.live",
            include_str!("../examples/wire/event.subagents.live.json"),
        ),
        (
            "tokens.rate",
            include_str!("../examples/wire/event.tokens.rate.json"),
        ),
        (
            "schedules.live",
            include_str!("../examples/wire/event.schedules.live.json"),
        ),
        (
            "agent.message",
            include_str!("../examples/wire/event.agent.message.json"),
        ),
        (
            "agent.thinking",
            include_str!("../examples/wire/event.agent.thinking.json"),
        ),
        (
            "tool.call",
            include_str!("../examples/wire/event.tool.call.json"),
        ),
        (
            "tool.result",
            include_str!("../examples/wire/event.tool.result.json"),
        ),
        (
            "approval.request",
            include_str!("../examples/wire/event.approval.request.json"),
        ),
        (
            "approval.response",
            include_str!("../examples/wire/event.approval.response.json"),
        ),
        (
            "approval.handover",
            include_str!("../examples/wire/event.approval.handover.json"),
        ),
        (
            "approval.cancel",
            include_str!("../examples/wire/event.approval.cancel.json"),
        ),
        (
            "clarify.request",
            include_str!("../examples/wire/event.clarify.request.json"),
        ),
        (
            "clarify.response",
            include_str!("../examples/wire/event.clarify.response.json"),
        ),
        (
            "clarify.cancel",
            include_str!("../examples/wire/event.clarify.cancel.json"),
        ),
        (
            "attachment",
            include_str!("../examples/wire/event.attachment.json"),
        ),
        (
            "peer.message",
            include_str!("../examples/wire/event.peer.message.json"),
        ),
        ("usage", include_str!("../examples/wire/event.usage.json")),
        ("tasks", include_str!("../examples/wire/event.tasks.json")),
        ("status", include_str!("../examples/wire/event.status.json")),
        ("system", include_str!("../examples/wire/event.system.json")),
        (
            "retraction",
            include_str!("../examples/wire/event.retraction.json"),
        ),
        (
            "side.question",
            include_str!("../examples/wire/event.side.question.json"),
        ),
        (
            "side.answer",
            include_str!("../examples/wire/event.side.answer.json"),
        ),
        (
            "agent.reaction",
            include_str!("../examples/wire/event.agent.reaction.json"),
        ),
        ("card", include_str!("../examples/wire/event.card.json")),
        (
            "card.ended",
            include_str!("../examples/wire/event.card.ended.json"),
        ),
        (
            "card.state",
            include_str!("../examples/wire/event.card.state.json"),
        ),
    ];

    const UNKNOWN_EXAMPLE: &str = include_str!("../examples/wire/event.unknown.json");

    /// Exhaustive on purpose: a new variant does not compile until it gets a spec name here.
    fn spec_type(k: &EventKind) -> Option<&'static str> {
        Some(match k {
            EventKind::UserMessage { .. } => "user.message",
            EventKind::AgentDelta { .. } => "agent.delta",
            EventKind::SubagentsLive { .. } => "subagents.live",
            EventKind::TokensRate { .. } => "tokens.rate",
            EventKind::SchedulesLive { .. } => "schedules.live",
            EventKind::AgentMessage { .. } => "agent.message",
            EventKind::AgentThinking { .. } => "agent.thinking",
            EventKind::ToolCall { .. } => "tool.call",
            EventKind::ToolResult { .. } => "tool.result",
            EventKind::ApprovalRequest { .. } => "approval.request",
            EventKind::ApprovalResponse { .. } => "approval.response",
            EventKind::ApprovalHandover { .. } => "approval.handover",
            EventKind::ApprovalCancel { .. } => "approval.cancel",
            EventKind::ClarifyRequest { .. } => "clarify.request",
            EventKind::ClarifyResponse { .. } => "clarify.response",
            EventKind::ClarifyCancel { .. } => "clarify.cancel",
            EventKind::Attachment { .. } => "attachment",
            EventKind::PeerMessage { .. } => "peer.message",
            EventKind::Usage { .. } => "usage",
            EventKind::Tasks { .. } => "tasks",
            EventKind::Status { .. } => "status",
            EventKind::System { .. } => "system",
            EventKind::Retraction { .. } => "retraction",
            EventKind::SideQuestion { .. } => "side.question",
            EventKind::SideAnswer { .. } => "side.answer",
            EventKind::AgentReaction { .. } => "agent.reaction",
            EventKind::Card { .. } => "card",
            EventKind::CardEnded { .. } => "card.ended",
            EventKind::CardState { .. } => "card.state",
            EventKind::Unknown { .. } => return None,
        })
    }

    /// A thinking's time round-trips; without it the field is absent.
    #[test]
    fn agent_thinking_duration_roundtrips_and_is_absent_without_one() {
        let mut wire: Value =
            serde_json::from_str(include_str!("../examples/wire/event.agent.thinking.json"))
                .unwrap();
        for ms in [Some(12400), None] {
            let e: Event = serde_json::from_value(wire.clone()).unwrap();
            let EventKind::AgentThinking { duration_ms, .. } = e.kind else {
                panic!("not agent.thinking: {:?}", e.kind);
            };
            assert_eq!(duration_ms, ms);
            assert_eq!(serde_json::to_value(&e).unwrap(), wire);
            wire["payload"]
                .as_object_mut()
                .unwrap()
                .remove("duration_ms");
        }
    }

    /// T26: a denial with the user's text; without `message` the field is absent.
    #[test]
    fn approval_response_message_roundtrips() {
        let src = include_str!("../examples/wire/event.approval.response.message.json");
        let wire: Value = serde_json::from_str(src).unwrap();
        let e: Event = serde_json::from_value(wire.clone()).unwrap();
        let EventKind::ApprovalResponse { message, .. } = &e.kind else {
            panic!("not approval.response: {:?}", e.kind);
        };
        assert_eq!(
            message.as_deref(),
            Some("Leave the root alone, look only at ~/work/hqc")
        );
        assert_eq!(serde_json::to_value(&e).unwrap(), wire);
    }

    /// SPEC 0.300: the fields a request carries for an approver, the hub's `approver` and
    /// `handover`, an approver's answer and the handover event round-trip; a plain request,
    /// answer and reply have none of them.
    #[test]
    fn approver_fields_roundtrip_and_are_absent_by_default() {
        for src in [
            include_str!("../examples/wire/event.approval.request.approver.json"),
            include_str!("../examples/wire/event.approval.response.approver.json"),
            include_str!("../examples/wire/event.approval.handover.json"),
        ] {
            let wire: Value = serde_json::from_str(src).unwrap();
            let e: Event = serde_json::from_value(wire.clone()).unwrap();
            assert_eq!(serde_json::to_value(&e).unwrap(), wire);
        }
        let e: Event = serde_json::from_str(include_str!(
            "../examples/wire/event.approval.request.approver.json"
        ))
        .unwrap();
        let EventKind::ApprovalRequest {
            approver_mode,
            ask_rule,
            safety_check,
            approver,
            handover,
            ..
        } = &e.kind
        else {
            panic!("not approval.request");
        };
        assert!(*approver_mode && *ask_rule && *safety_check);
        assert_eq!(approver.as_ref().unwrap().address, "ops/approver");
        assert_eq!(handover.as_ref().unwrap().why, HandoverWhy::Timeout);
        let e: Event = serde_json::from_str(include_str!(
            "../examples/wire/event.approval.response.approver.json"
        ))
        .unwrap();
        let EventKind::ApprovalResponse {
            by,
            approver,
            stopped,
            ..
        } = &e.kind
        else {
            panic!("not approval.response");
        };
        assert_eq!(by, "approver");
        assert!(approver.is_some() && *stopped);

        for src in [
            include_str!("../examples/wire/event.approval.request.json"),
            include_str!("../examples/wire/event.approval.response.json"),
            include_str!("../examples/wire/event.agent.message.json"),
        ] {
            let wire: Value = serde_json::from_str(src).unwrap();
            let p = &wire["payload"];
            for key in [
                "approver_mode",
                "ask_rule",
                "safety_check",
                "approver",
                "handover",
                "stopped",
                "approval_turn",
            ] {
                assert!(p.get(key).is_none(), "{key}");
            }
            let e: Event = serde_json::from_value(wire.clone()).unwrap();
            assert_eq!(serde_json::to_value(&e).unwrap(), wire);
        }
        let reply: Event = serde_json::from_value(json!({
            "session_id": Uuid::nil(), "event_id": Uuid::nil(), "seq": 1,
            "ts": "2026-11-30T10:00:00Z", "author": {"kind": "agent", "id": Uuid::nil()},
            "type": "agent.message",
            "payload": {"text": "ok", "final": true, "approval_turn": true}
        }))
        .unwrap();
        assert!(matches!(
            reply.kind,
            EventKind::AgentMessage {
                approval_turn: true,
                ..
            }
        ));
    }

    /// SPEC 0.180: a request only a person may answer, with the runtime's reason and tool
    /// name; an MCP server's form (a question `required`, one with `input`) and link; a declined
    /// one. Without the fields they are absent.
    #[test]
    fn request_variants_roundtrip() {
        for src in [
            include_str!("../examples/wire/event.approval.request.human_only.json"),
            include_str!("../examples/wire/event.clarify.request.elicitation.json"),
            include_str!("../examples/wire/event.clarify.request.elicitation_url.json"),
            include_str!("../examples/wire/event.clarify.response.decline.json"),
        ] {
            let wire: Value = serde_json::from_str(src).unwrap();
            let e: Event = serde_json::from_value(wire.clone()).unwrap();
            assert_eq!(serde_json::to_value(&e).unwrap(), wire);
        }
        let e: Event = serde_json::from_str(include_str!(
            "../examples/wire/event.approval.request.human_only.json"
        ))
        .unwrap();
        let EventKind::ApprovalRequest {
            reason,
            display_name,
            human_only,
            ..
        } = &e.kind
        else {
            panic!("{:?}", e.kind);
        };
        assert!(*human_only);
        assert_eq!(display_name.as_deref(), Some("Fetch"));
        assert!(reason.is_some());
        let e: Event = serde_json::from_str(include_str!(
            "../examples/wire/event.clarify.response.decline.json"
        ))
        .unwrap();
        assert!(matches!(
            e.kind,
            EventKind::ClarifyResponse {
                action: Some(ClarifyAction::Decline),
                ..
            }
        ));
        let plain: Event =
            serde_json::from_str(include_str!("../examples/wire/event.approval.request.json"))
                .unwrap();
        let p = &serde_json::to_value(&plain).unwrap()["payload"];
        assert!(p.get("human_only").is_none() && p.get("reason").is_none());
    }

    /// SPEC 0.180: a tool result's images; without them the field is absent.
    #[test]
    fn tool_result_images_roundtrip() {
        let src = include_str!("../examples/wire/event.tool.result.images.json");
        let wire: Value = serde_json::from_str(src).unwrap();
        let e: Event = serde_json::from_value(wire.clone()).unwrap();
        let EventKind::ToolResult { artifact_ids, .. } = &e.kind else {
            panic!("{:?}", e.kind);
        };
        assert_eq!(artifact_ids.len(), 1);
        assert_eq!(serde_json::to_value(&e).unwrap(), wire);
        let plain: Event =
            serde_json::from_str(include_str!("../examples/wire/event.tool.result.json")).unwrap();
        let p = &serde_json::to_value(&plain).unwrap()["payload"];
        assert!(p.get("artifact_ids").is_none());
    }

    /// A result's `patch`, cut; without one the field is absent.
    #[test]
    fn tool_result_patch_roundtrip() {
        let src = include_str!("../examples/wire/event.tool.result.patch.json");
        let wire: Value = serde_json::from_str(src).unwrap();
        let e: Event = serde_json::from_value(wire.clone()).unwrap();
        let EventKind::ToolResult { patch: Some(p), .. } = &e.kind else {
            panic!("{:?}", e.kind);
        };
        assert_eq!((p.added, p.removed, p.cut), (2, 1, true));
        assert_eq!((p.hunks[0].old_start, p.hunks[0].new_start), (12, 12));
        assert_eq!(serde_json::to_value(&e).unwrap(), wire);
        let plain: Event =
            serde_json::from_str(include_str!("../examples/wire/event.tool.result.json")).unwrap();
        let p = &serde_json::to_value(&plain).unwrap()["payload"];
        assert!(p.get("patch").is_none());
    }

    /// SPEC 0.199: each option's preview, in the order and number of `options`, `""` for an
    /// option without one.
    #[test]
    fn clarify_request_previews_roundtrip() {
        let src = include_str!("../examples/wire/event.clarify.request.preview.json");
        let wire: Value = serde_json::from_str(src).unwrap();
        let e: Event = serde_json::from_value(wire.clone()).unwrap();
        let EventKind::ClarifyRequest { questions, .. } = &e.kind else {
            panic!("not clarify.request: {:?}", e.kind);
        };
        let previews = questions[0].option_previews.as_deref().unwrap();
        assert_eq!(previews.len(), questions[0].options.as_ref().unwrap().len());
        assert!(previews[0].starts_with("+--------+") && previews[2].is_empty());
        assert_eq!(serde_json::to_value(&e).unwrap(), wire);
    }

    #[test]
    fn known_types_match_spec() {
        assert_eq!(EventKind::TYPES, SPEC_EVENT_TYPES);
        let names: Vec<&str> = EXAMPLES.iter().map(|(n, _)| *n).collect();
        assert_eq!(names, SPEC_EVENT_TYPES);
    }

    /// SPEC 0.147: the hub's `hqc_secret` card carries what it asks for.
    #[test]
    fn a_secret_card_roundtrips() {
        let src = include_str!("../examples/wire/event.approval.request.secret.json");
        let wire: serde_json::Value = serde_json::from_str(src).unwrap();
        let ev: Event = serde_json::from_value(wire.clone()).unwrap();
        let EventKind::ApprovalRequest { secret, tool, .. } = &ev.kind else {
            panic!("not approval.request");
        };
        assert_eq!(tool, "hqc_secret");
        assert_eq!(secret.as_ref().unwrap().name, "WIFI_PASS");
        assert_eq!(serde_json::to_value(&ev).unwrap(), wire);
    }

    /// SPEC 0.207: the call's arguments and what an option grants ride on the request.
    #[test]
    fn a_request_with_grants_roundtrips() {
        let src = include_str!("../examples/wire/event.approval.request.grants.json");
        let wire: serde_json::Value = serde_json::from_str(src).unwrap();
        let ev: Event = serde_json::from_value(wire.clone()).unwrap();
        let EventKind::ApprovalRequest {
            args_preview,
            options,
            ..
        } = &ev.kind
        else {
            panic!("not approval.request");
        };
        assert!(args_preview.as_deref().unwrap().contains("npm test"));
        assert_eq!(options[0].grant, None);
        let session = options[1].grant.as_ref().unwrap();
        assert_eq!(session.place, GrantPlace::Session);
        assert!(session.exact);
        let always = options[2].grant.as_ref().unwrap();
        assert_eq!(always.place, GrantPlace::LocalSettings);
        assert!(!always.exact);
        assert_eq!(serde_json::to_value(&ev).unwrap(), wire);
    }

    #[test]
    fn examples_roundtrip_exactly() {
        for (name, src) in EXAMPLES {
            let wire: Value = serde_json::from_str(src).unwrap();
            let e: Event =
                serde_json::from_value(wire.clone()).unwrap_or_else(|err| panic!("{name}: {err}"));
            assert_eq!(spec_type(&e.kind), Some(*name));
            let back = serde_json::to_value(&e).unwrap();
            assert_eq!(back, wire, "{name}: wire form changed");
            assert_eq!(back["type"], *name);
            assert_eq!(serde_json::from_value::<Event>(back).unwrap(), e);
        }
    }

    /// SPEC 0.181: the end of a background task with what it spent, and a request a subagent
    /// makes, naming it.
    #[test]
    fn task_usage_and_request_subagent_roundtrip() {
        let src = include_str!("../examples/wire/event.system.task_notification.json");
        let wire: Value = serde_json::from_str(src).unwrap();
        let e: Event = serde_json::from_value(wire.clone()).unwrap();
        let EventKind::System { usage, .. } = &e.kind else {
            panic!("not system: {:?}", e.kind);
        };
        assert_eq!(
            *usage,
            Some(TaskUsage {
                total_tokens: 155300,
                tool_uses: 188,
                duration_ms: 253000
            })
        );
        assert_eq!(serde_json::to_value(&e).unwrap(), wire);

        let src = include_str!("../examples/wire/event.approval.request.subagent.json");
        let wire: Value = serde_json::from_str(src).unwrap();
        let e: Event = serde_json::from_value(wire.clone()).unwrap();
        let EventKind::ApprovalRequest { subagent, .. } = &e.kind else {
            panic!("not approval.request: {:?}", e.kind);
        };
        assert_eq!(
            subagent.as_ref().map(|s| s.task_id.as_str()),
            Some("a52af2b436ded4cea")
        );
        assert_eq!(serde_json::to_value(&e).unwrap(), wire);
    }

    /// SPEC 0.415: a Workflow's row and its end carry its phases and agents.
    #[test]
    fn workflow_events_roundtrip() {
        let src = include_str!("../examples/wire/event.subagents.live.workflow.json");
        let wire: Value = serde_json::from_str(src).unwrap();
        let e: Event = serde_json::from_value(wire.clone()).unwrap();
        let EventKind::SubagentsLive { agents } = &e.kind else {
            panic!("not subagents.live: {:?}", e.kind);
        };
        assert_eq!(agents[0].kind, Some(LiveKind::Workflow));
        let states: Vec<_> = agents[0]
            .workflow
            .as_ref()
            .unwrap()
            .agents
            .iter()
            .map(|a| a.state)
            .collect();
        assert_eq!(
            states,
            [
                WorkflowAgentState::Done,
                WorkflowAgentState::Failed,
                WorkflowAgentState::Running,
                WorkflowAgentState::Queued,
            ]
        );
        assert_eq!(serde_json::to_value(&e).unwrap(), wire);

        let src = include_str!("../examples/wire/event.system.workflow_notification.json");
        let wire: Value = serde_json::from_str(src).unwrap();
        let e: Event = serde_json::from_value(wire.clone()).unwrap();
        let EventKind::System { workflow, .. } = &e.kind else {
            panic!("not system: {:?}", e.kind);
        };
        assert_eq!(
            workflow.as_ref().map(|w| w.agents[1].state),
            Some(WorkflowAgentState::Stopped)
        );
        assert_eq!(serde_json::to_value(&e).unwrap(), wire);
    }

    /// SPEC 0.209: the attachment of a published page (`kind: site`) and the hub's card that
    /// asks the owner to allow `hqc_publish`.
    #[test]
    fn publication_events_roundtrip() {
        let src = include_str!("../examples/wire/event.attachment.site.json");
        let wire: Value = serde_json::from_str(src).unwrap();
        let e: Event = serde_json::from_value(wire.clone()).unwrap();
        assert!(matches!(
            e.kind,
            EventKind::Attachment {
                kind: ArtifactKind::Site,
                ..
            }
        ));
        assert_eq!(serde_json::to_value(&e).unwrap(), wire);
        let src = include_str!("../examples/wire/event.approval.request.publish.json");
        let wire: Value = serde_json::from_str(src).unwrap();
        let e: Event = serde_json::from_value(wire.clone()).unwrap();
        let EventKind::ApprovalRequest { tool, .. } = &e.kind else {
            panic!("not approval.request: {:?}", e.kind);
        };
        assert_eq!(tool, crate::mcp::PUBLISH);
        assert_eq!(serde_json::to_value(&e).unwrap(), wire);
    }

    /// SPEC 0.311: an agent's reaction keeps the meaning it was sent with; a peer's reaction is
    /// a `peer.message` of mode `reaction`.
    #[test]
    fn agent_reactions_roundtrip() {
        let src = include_str!("../examples/wire/event.agent.reaction.json");
        let wire: Value = serde_json::from_str(src).unwrap();
        let e: Event = serde_json::from_value(wire.clone()).unwrap();
        let EventKind::AgentReaction {
            seq,
            emoji,
            meaning,
            ..
        } = &e.kind
        else {
            panic!("not agent.reaction");
        };
        assert_eq!(
            (*seq, emoji.as_deref(), meaning.as_deref()),
            (46, Some("✅"), Some("Done"))
        );
        assert_eq!(serde_json::to_value(&e).unwrap(), wire);
        let src = include_str!("../examples/wire/event.peer.message.reaction.json");
        let wire: Value = serde_json::from_str(src).unwrap();
        let e: Event = serde_json::from_value(wire.clone()).unwrap();
        let EventKind::PeerMessage { mode, reaction, .. } = &e.kind else {
            panic!("not peer.message");
        };
        assert_eq!(*mode, PeerMode::Reaction);
        assert_eq!(reaction.as_ref().unwrap().meaning.as_deref(), Some("Done"));
        assert_eq!(serde_json::to_value(&e).unwrap(), wire);
        assert_eq!(default_agent_reactions().len(), 5);
    }

    /// SPEC 0.303: the owner's reaction is stored next to `text` and comes back as it was.
    #[test]
    fn a_reaction_on_a_user_message_roundtrips() {
        let src = include_str!("../examples/wire/event.user.message.reaction.json");
        let wire: Value = serde_json::from_str(src).unwrap();
        let e: Event = serde_json::from_value(wire.clone()).unwrap();
        let EventKind::UserMessage { reaction, .. } = &e.kind else {
            panic!("not user.message");
        };
        let r = reaction.as_ref().unwrap();
        assert_eq!(
            (r.emoji.as_str(), r.meaning.as_str(), r.quiet, r.seq, r.at),
            (
                "👌",
                "Noted: do not remind me of it again, I remember",
                true,
                42,
                120
            )
        );
        assert!(default_reactions().iter().any(|o| o.emoji == r.emoji));
        assert_eq!(serde_json::to_value(&e).unwrap(), wire);
    }

    #[test]
    fn a_scheduled_user_message_roundtrips() {
        let src = include_str!("../examples/wire/event.user.message.scheduled.json");
        let wire: Value = serde_json::from_str(src).unwrap();
        let e: Event = serde_json::from_value(wire.clone()).unwrap();
        assert!(matches!(
            e.kind,
            EventKind::UserMessage {
                schedule_id: Some(_),
                ..
            }
        ));
        assert_eq!(serde_json::to_value(&e).unwrap(), wire);
    }

    /// SPEC §16: the message of a trigger's run names the trigger.
    #[test]
    fn a_trigger_run_message_roundtrips() {
        let src = include_str!("../examples/wire/event.user.message.trigger.json");
        let wire: Value = serde_json::from_str(src).unwrap();
        let e: Event = serde_json::from_value(wire.clone()).unwrap();
        assert!(matches!(
            e.kind,
            EventKind::UserMessage {
                trigger_id: Some(_),
                schedule_id: None,
                ..
            }
        ));
        assert_eq!(serde_json::to_value(&e).unwrap(), wire);
    }

    /// SPEC §17.2: a message the runtime took into the turn already running carries
    /// `joined: true`; any other leaves it out.
    #[test]
    fn a_joined_user_message_roundtrips() {
        let src = include_str!("../examples/wire/event.user.message.joined.json");
        let wire: Value = serde_json::from_str(src).unwrap();
        let e: Event = serde_json::from_value(wire.clone()).unwrap();
        assert!(matches!(
            e.kind,
            EventKind::UserMessage { joined: true, .. }
        ));
        assert_eq!(serde_json::to_value(&e).unwrap(), wire);
        let plain: Event =
            serde_json::from_str(include_str!("../examples/wire/event.user.message.json")).unwrap();
        assert!(matches!(
            plain.kind,
            EventKind::UserMessage { joined: false, .. }
        ));
        assert!(serde_json::to_value(&plain).unwrap()["payload"]
            .get("joined")
            .is_none());
    }

    /// What the hub writes into a stored input's payload: `joined_after` with `joined` (SPEC
    /// 0.221), `human` on what the owner typed (SPEC 0.219), the same on a `peer.message`;
    /// `level` on a worker's log line (SPEC §10.2).
    #[test]
    fn delivery_marks_and_log_levels_roundtrip() {
        let read = |src: &str| {
            let wire: Value = serde_json::from_str(src).unwrap();
            let e: Event = serde_json::from_value(wire.clone()).unwrap();
            assert_eq!(serde_json::to_value(&e).unwrap(), wire);
            e.kind
        };
        let k = read(include_str!(
            "../examples/wire/event.user.message.joined.json"
        ));
        assert!(matches!(
            k,
            EventKind::UserMessage {
                joined: true,
                joined_after: Some(46),
                human: false,
                ..
            }
        ));
        let k = read(include_str!(
            "../examples/wire/event.user.message.human.json"
        ));
        assert!(matches!(
            k,
            EventKind::UserMessage {
                human: true,
                joined: false,
                joined_after: None,
                ..
            }
        ));
        let k = read(include_str!(
            "../examples/wire/event.peer.message.joined.json"
        ));
        assert!(matches!(
            k,
            EventKind::PeerMessage {
                joined: true,
                quiet: false,
                joined_after: Some(49),
                ..
            }
        ));
        let src = include_str!("../examples/wire/event.peer.message.approval.json");
        let wire: Value = serde_json::from_str(src).unwrap();
        let e: Event = serde_json::from_value(wire.clone()).unwrap();
        let EventKind::PeerMessage { approval, .. } = &e.kind else {
            panic!("not peer.message");
        };
        assert_eq!(approval.as_ref().unwrap().request_id, "req-2");
        assert_eq!(serde_json::to_value(&e).unwrap(), wire);
        // SPEC 0.302: the send that answered an ask whose question joined the target's turn.
        let src = include_str!("../examples/wire/event.peer.message.reply_to_ask.json");
        let wire: Value = serde_json::from_str(src).unwrap();
        let e: Event = serde_json::from_value(wire.clone()).unwrap();
        let EventKind::PeerMessage { reply_to_ask, .. } = &e.kind else {
            panic!("not peer.message");
        };
        assert_eq!(
            reply_to_ask.as_deref(),
            Some("0199f3a2-7c10-7000-8000-0000000000a7")
        );
        assert_eq!(serde_json::to_value(&e).unwrap(), wire);
        let k = read(include_str!(
            "../examples/wire/event.system.worker_log.json"
        ));
        assert!(matches!(k, EventKind::System { level: Some(l), .. } if l == "warn"));
    }

    /// SPEC 0.231: a message written into the history at a Stop carries `quiet: true`; any other
    /// leaves it out.
    #[test]
    fn a_quiet_user_message_roundtrips() {
        let src = include_str!("../examples/wire/event.user.message.quiet.json");
        let wire: Value = serde_json::from_str(src).unwrap();
        let e: Event = serde_json::from_value(wire.clone()).unwrap();
        assert!(matches!(e.kind, EventKind::UserMessage { quiet: true, .. }));
        assert_eq!(serde_json::to_value(&e).unwrap(), wire);
        let plain: Event =
            serde_json::from_str(include_str!("../examples/wire/event.user.message.json")).unwrap();
        assert!(serde_json::to_value(&plain).unwrap()["payload"]
            .get("quiet")
            .is_none());
    }

    /// SPEC 0.161: a reply an interrupt cut off carries `interrupted: true`; any other leaves
    /// it out.
    #[test]
    fn an_interrupted_agent_message_roundtrips() {
        let src = include_str!("../examples/wire/event.agent.message.interrupted.json");
        let wire: Value = serde_json::from_str(src).unwrap();
        let e: Event = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(serde_json::to_value(&e).unwrap(), wire);
        let plain: Event =
            serde_json::from_str(include_str!("../examples/wire/event.agent.message.json"))
                .unwrap();
        assert!(serde_json::to_value(&plain).unwrap()["payload"]
            .get("interrupted")
            .is_none());
    }

    /// SPEC 0.161: a delta that drops the text so far carries `reset: true`; any other leaves it
    /// out.
    #[test]
    fn a_reset_agent_delta_roundtrips() {
        let src = include_str!("../examples/wire/event.agent.delta.reset.json");
        let wire: Value = serde_json::from_str(src).unwrap();
        let e: Event = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(serde_json::to_value(&e).unwrap(), wire);
        let plain: Event =
            serde_json::from_str(include_str!("../examples/wire/event.agent.delta.json")).unwrap();
        assert!(serde_json::to_value(&plain).unwrap()["payload"]
            .get("reset")
            .is_none());
    }

    /// SPEC §4, §7.1.1: a room's `system room_passed` names the agent that passed by its
    /// session; any other line leaves `from_session_id` out.
    #[test]
    fn a_room_passed_line_roundtrips() {
        let src = include_str!("../examples/wire/event.system.room_passed.json");
        let wire: Value = serde_json::from_str(src).unwrap();
        let e: Event = serde_json::from_value(wire.clone()).unwrap();
        let EventKind::System {
            code,
            from_session_id,
            ..
        } = &e.kind
        else {
            panic!("{e:?}");
        };
        assert_eq!(
            (code.as_str(), *from_session_id),
            (
                "room_passed",
                Some(Uuid::parse_str("0199f3a2-7c10-7000-8000-000000000002").unwrap())
            )
        );
        assert_eq!(serde_json::to_value(&e).unwrap(), wire);
        let plain: Event =
            serde_json::from_str(include_str!("../examples/wire/event.system.json")).unwrap();
        assert!(serde_json::to_value(&plain).unwrap()["payload"]
            .get("from_session_id")
            .is_none());
    }

    /// SPEC 0.179: a subagent's row carries its API retry, `error_status` absent without a
    /// response; a row without one has none.
    #[test]
    fn a_subagent_retry_roundtrips() {
        let src = include_str!("../examples/wire/event.subagents.live.retry.json");
        let wire: Value = serde_json::from_str(src).unwrap();
        let e: Event = serde_json::from_value(wire.clone()).unwrap();
        let EventKind::SubagentsLive { agents } = &e.kind else {
            panic!("not subagents.live: {:?}", e.kind);
        };
        assert_eq!(
            agents[0].retry,
            Some(ApiRetry {
                attempt: 2,
                max_retries: 10,
                retry_delay_ms: 4000,
                error_status: None,
                resets_at: None,
            })
        );
        assert_eq!(serde_json::to_value(&e).unwrap(), wire);
        let plain: Event =
            serde_json::from_str(include_str!("../examples/wire/event.subagents.live.json"))
                .unwrap();
        let EventKind::SubagentsLive { agents } = &plain.kind else {
            panic!("not subagents.live");
        };
        assert!(agents.iter().all(|a| a.retry.is_none()));
    }

    /// SPEC 0.313: a live card's end keeps its code or its signal, `card.state` is transport
    /// only (no `seq`), a `null` in a partial one deletes a key, and a full one replaces them all.
    #[test]
    fn live_card_events_roundtrip() {
        let read = |src: &str| {
            let wire: Value = serde_json::from_str(src).unwrap();
            let e: Event = serde_json::from_value(wire.clone()).unwrap();
            assert_eq!(serde_json::to_value(&e).unwrap(), wire);
            e
        };
        let e = read(include_str!(
            "../examples/wire/event.card.ended.failed.json"
        ));
        let EventKind::CardEnded {
            state,
            code,
            signal,
            error_tail,
            ..
        } = &e.kind
        else {
            panic!("not card.ended: {:?}", e.kind);
        };
        assert_eq!(
            (*state, *code, signal.as_deref()),
            (CardState::Failed, Some(1), None)
        );
        assert!(error_tail.contains("ValueError"));
        let e = read(include_str!(
            "../examples/wire/event.card.ended.signal.json"
        ));
        let EventKind::CardEnded { code, signal, .. } = &e.kind else {
            panic!("not card.ended");
        };
        assert_eq!((*code, signal.as_deref()), (None, Some("SIGKILL")));

        let e = read(include_str!("../examples/wire/event.card.state.json"));
        assert!(e.seq.is_none(), "card.state is not stored");
        let EventKind::CardState {
            values,
            full,
            error_tail,
            ..
        } = &e.kind
        else {
            panic!("not card.state");
        };
        assert!(!*full && error_tail.is_none());
        assert_eq!(
            values.get("eta"),
            Some(&Value::Null),
            "a null stays on the wire"
        );
        let e = read(include_str!("../examples/wire/event.card.state.full.json"));
        let EventKind::CardState {
            full, error_tail, ..
        } = &e.kind
        else {
            panic!("not card.state");
        };
        assert!(*full);
        assert_eq!(error_tail.as_deref(), Some("hqc: bad channel line"));

        // The five states by name, and one from a newer worker reads as `Unknown`.
        for (st, name) in [
            (CardState::Live, "live"),
            (CardState::Done, "done"),
            (CardState::Stopped, "stopped"),
            (CardState::Failed, "failed"),
            (CardState::Lost, "lost"),
        ] {
            assert_eq!(serde_json::to_value(st).unwrap(), json!(name));
            assert_eq!(
                serde_json::from_value::<CardState>(json!(name)).unwrap(),
                st
            );
        }
        assert_eq!(
            serde_json::from_value::<CardState>(json!("paused")).unwrap(),
            CardState::Unknown
        );
    }

    /// SPEC 0.232: a side question without an answer carries why in `error`, and no `text`.
    #[test]
    fn a_side_answer_error_roundtrips() {
        let src = include_str!("../examples/wire/event.side.answer.error.json");
        let wire: Value = serde_json::from_str(src).unwrap();
        let e: Event = serde_json::from_value(wire.clone()).unwrap();
        let EventKind::SideAnswer { text, error, .. } = &e.kind else {
            panic!("not side.answer");
        };
        assert!(text.is_none() && error.as_deref() == Some("Side question cancelled"));
        assert_eq!(serde_json::to_value(&e).unwrap(), wire);
    }

    /// SPEC 0.179: a compaction carries its `trigger`, `pre_tokens` and `post_tokens` next to
    /// `text` and `code`; a `system` event without them has none.
    #[test]
    fn a_compaction_carries_its_tokens() {
        let src = include_str!("../examples/wire/event.system.context_compacted.json");
        let wire: Value = serde_json::from_str(src).unwrap();
        let e: Event = serde_json::from_value(wire.clone()).unwrap();
        let EventKind::System { compaction, .. } = &e.kind else {
            panic!("not system: {:?}", e.kind);
        };
        assert_eq!(
            compaction,
            &Some(ContextCompacted {
                trigger: "auto".into(),
                pre_tokens: 165000,
                post_tokens: Some(12400),
            })
        );
        assert_eq!(serde_json::to_value(&e).unwrap(), wire);
        let plain: Event =
            serde_json::from_str(include_str!("../examples/wire/event.system.json")).unwrap();
        assert!(matches!(
            plain.kind,
            EventKind::System {
                compaction: None,
                ..
            }
        ));
    }

    #[test]
    fn unknown_type_is_kept_as_is() {
        let wire: Value = serde_json::from_str(UNKNOWN_EXAMPLE).unwrap();
        let e: Event = serde_json::from_value(wire.clone()).unwrap();
        let EventKind::Unknown { r#type, payload } = &e.kind else {
            panic!("expected Unknown, got {:?}", e.kind);
        };
        assert!(!EventKind::TYPES.contains(&r#type.as_str()));
        assert_eq!(payload, &wire["payload"]);
        assert_eq!(serde_json::to_value(&e).unwrap(), wire);
    }

    #[test]
    fn malformed_known_event_is_an_error() {
        for (name, src) in EXAMPLES {
            let mut wire: Value = serde_json::from_str(src).unwrap();
            wire["payload"] = json!({"bogus": true});
            assert!(
                serde_json::from_value::<Event>(wire).is_err(),
                "{name}: bad payload must not become Unknown"
            );
        }
    }

    #[test]
    fn unknown_enum_values_are_tolerated() {
        let v = |s: &str| Value::String(s.into());
        assert_eq!(
            serde_json::from_value::<SessionState>(v("sleeping")).unwrap(),
            SessionState::Unknown
        );
        assert_eq!(
            serde_json::from_value::<ApprovalCanonical>(v("ask_later")).unwrap(),
            ApprovalCanonical::Unknown
        );
        assert_eq!(
            serde_json::from_value::<CancelReason>(v("superseded")).unwrap(),
            CancelReason::Unknown
        );
        assert_eq!(
            serde_json::from_value::<ClarifyAction>(v("snooze")).unwrap(),
            ClarifyAction::Unknown
        );
        assert_eq!(
            serde_json::from_value::<PeerMode>(v("broadcast")).unwrap(),
            PeerMode::Unknown
        );
        assert_eq!(
            serde_json::from_value::<ArtifactKind>(v("audio")).unwrap(),
            ArtifactKind::Unknown
        );
        assert_eq!(
            serde_json::from_value::<LiveKind>(v("dream")).unwrap(),
            LiveKind::Unknown
        );
        assert_eq!(
            serde_json::from_value::<WorkflowAgentState>(v("paused")).unwrap(),
            WorkflowAgentState::Unknown
        );
        assert_eq!(
            serde_json::from_value::<AnswerInput>(v("date")).unwrap(),
            AnswerInput::Unknown
        );
        assert_eq!(
            serde_json::from_value::<TaskStatus>(v("blocked")).unwrap(),
            TaskStatus::Unknown
        );
    }

    #[test]
    fn enum_wire_values() {
        let states = [
            (SessionState::Archived, "archived"),
            (SessionState::LockedVscode, "locked_vscode"),
            (SessionState::WorkerOffline, "worker_offline"),
            (SessionState::Waiting, "waiting"),
            (SessionState::Error, "error"),
            (SessionState::Running, "running"),
            (SessionState::Paused, "paused"),
            (SessionState::Queued, "queued"),
            (SessionState::Idle, "idle"),
        ];
        for (s, n) in states {
            assert_eq!(serde_json::to_value(s).unwrap(), n);
        }
        let reasons = [
            (CancelReason::Timeout, "timeout"),
            (CancelReason::Stopped, "stopped"),
            (CancelReason::WorkerRestart, "worker_restart"),
            (CancelReason::Archived, "archived"),
            (CancelReason::Withdrawn, "withdrawn"),
            (CancelReason::Message, "message"),
        ];
        for (r, n) in reasons {
            assert_eq!(serde_json::to_value(r).unwrap(), n);
        }
        for (a, n) in [
            (ClarifyAction::Accept, "accept"),
            (ClarifyAction::Decline, "decline"),
        ] {
            assert_eq!(serde_json::to_value(a).unwrap(), n);
        }
        let canon = [
            (ApprovalCanonical::Once, "once"),
            (ApprovalCanonical::Session, "session"),
            (ApprovalCanonical::Always, "always"),
            (ApprovalCanonical::Deny, "deny"),
            (ApprovalCanonical::DenyAlways, "deny_always"),
        ];
        for (c, n) in canon {
            assert_eq!(serde_json::to_value(c).unwrap(), n);
        }
        for (d, n) in [
            (Delivery::Pending, "pending"),
            (Delivery::Delivered, "delivered"),
            (Delivery::Failed, "failed"),
        ] {
            assert_eq!(serde_json::to_value(d).unwrap(), n);
        }
        for (k, n) in [
            (LiveKind::Agent, "agent"),
            (LiveKind::Command, "command"),
            (LiveKind::Monitor, "monitor"),
            (LiveKind::Wakeup, "wakeup"),
            (LiveKind::Cron, "cron"),
            (LiveKind::Workflow, "workflow"),
        ] {
            assert_eq!(serde_json::to_value(k).unwrap(), n);
        }
    }

    #[test]
    fn author_wire_shape() {
        let id = Uuid::nil();
        assert_eq!(
            serde_json::to_value(Author::User { id }).unwrap(),
            json!({"kind": "user", "id": id})
        );
        assert_eq!(
            serde_json::to_value(Author::Agent { id }).unwrap(),
            json!({"kind": "agent", "id": id})
        );
        assert_eq!(
            serde_json::to_value(Author::System).unwrap(),
            json!({"kind": "system"})
        );
    }

    #[test]
    fn unknown_payload_fields_are_ignored() {
        let e: Event = serde_json::from_value(json!({
            "session_id": Uuid::nil(), "event_id": Uuid::nil(),
            "ts": "2026-10-22T10:00:00Z", "author": {"kind": "system"},
            "type": "system", "payload": {"text": "t", "code": "c", "extra": 1}
        }))
        .unwrap();
        assert_eq!(
            e.kind,
            EventKind::System {
                level: None,
                text: "t".into(),
                code: "c".into(),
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
                mcp_servers: None
            }
        );
    }

    /// SPEC §4 (0.179): `system model_not_switched` names the model the runtime kept; other
    /// lines name none.
    #[test]
    fn a_refused_model_switch_names_the_model() {
        let src = include_str!("../examples/wire/event.system.model_not_switched.json");
        let wire: Value = serde_json::from_str(src).unwrap();
        let e: Event = serde_json::from_value(wire.clone()).unwrap();
        let EventKind::System { code, model, .. } = &e.kind else {
            panic!("not system: {:?}", e.kind);
        };
        assert_eq!(code, MODEL_NOT_SWITCHED);
        assert_eq!(model.as_deref(), Some("claude-opus-5-5"));
        assert_eq!(serde_json::to_value(&e).unwrap(), wire);
        let plain: Event =
            serde_json::from_str(include_str!("../examples/wire/event.system.json")).unwrap();
        assert!(matches!(plain.kind, EventKind::System { model: None, .. }));
    }

    /// SPEC §4 (0.416): `system mcp_server_status` lists the server it speaks of with its status.
    #[test]
    fn a_server_status_line_lists_its_servers() {
        let src = include_str!("../examples/wire/event.system.mcp_server_status.json");
        let wire: Value = serde_json::from_str(src).unwrap();
        let e: Event = serde_json::from_value(wire.clone()).unwrap();
        let EventKind::System {
            code, mcp_servers, ..
        } = &e.kind
        else {
            panic!("not system: {:?}", e.kind);
        };
        assert_eq!(code, "mcp_server_status");
        assert_eq!(
            mcp_servers.as_deref(),
            Some(
                &[McpServerStatus {
                    name: "gworkspace".into(),
                    status: "connected".into()
                }][..]
            )
        );
        assert_eq!(serde_json::to_value(&e).unwrap(), wire);
    }

    /// SPEC §4 (0.346): `system secret_shared` names the secret and its purpose, and has no value.
    #[test]
    fn a_shared_secret_line_names_it_without_its_value() {
        let src = include_str!("../examples/wire/event.system.secret_shared.json");
        let wire: Value = serde_json::from_str(src).unwrap();
        let e: Event = serde_json::from_value(wire.clone()).unwrap();
        let EventKind::System {
            code,
            shared_secret,
            ..
        } = &e.kind
        else {
            panic!("not system: {:?}", e.kind);
        };
        assert_eq!(code, "secret_shared");
        let s = shared_secret.as_ref().unwrap();
        assert_eq!(
            (s.name.as_str(), s.purpose.as_str()),
            ("db_pass", "the password of the new database user")
        );
        assert_eq!(serde_json::to_value(&e).unwrap(), wire);
        let plain: Event =
            serde_json::from_str(include_str!("../examples/wire/event.system.json")).unwrap();
        assert!(matches!(
            plain.kind,
            EventKind::System {
                shared_secret: None,
                mcp_servers: None,
                ..
            }
        ));
    }

    /// SPEC §4 (0.218): `system goal` carries the goal as a nested object, whose empty fields
    /// are left out; other lines carry none.
    #[test]
    fn a_goal_line_carries_the_goal() {
        let src = include_str!("../examples/wire/event.system.goal.json");
        let wire: Value = serde_json::from_str(src).unwrap();
        let e: Event = serde_json::from_value(wire.clone()).unwrap();
        let EventKind::System { code, goal, .. } = &e.kind else {
            panic!("not system: {:?}", e.kind);
        };
        assert_eq!(code, GOAL);
        assert_eq!(
            goal,
            &Some(GoalStatus {
                condition: "all tests in packages/api pass".into(),
                state: "met".into(),
                reason: Some(
                    "The last run of npm test in packages/api passed all 214 tests.".into()
                ),
                checks: Some(3),
                duration_ms: Some(54786),
                tokens: Some(918),
            })
        );
        assert_eq!(serde_json::to_value(&e).unwrap(), wire);
        let set = GoalStatus {
            condition: "c".into(),
            state: "set".into(),
            reason: None,
            checks: None,
            duration_ms: None,
            tokens: None,
        };
        assert_eq!(
            serde_json::to_value(&set).unwrap(),
            serde_json::json!({"condition": "c", "state": "set"})
        );
        let plain: Event =
            serde_json::from_str(include_str!("../examples/wire/event.system.json")).unwrap();
        assert!(matches!(plain.kind, EventKind::System { goal: None, .. }));
    }

    #[test]
    fn claude_record_id_is_stable() {
        let u = Uuid::parse_str("36c72c19-b4ad-4d95-a482-ce4e281952cb").unwrap();
        assert_eq!(
            Event::id_from_claude_record(&u),
            Event::id_from_claude_record(&u)
        );
        assert_ne!(Event::id_from_claude_record(&u), u);
    }

    /// The ids of the events drawn from one block are fixed (a resend dedupes by them) and
    /// differ from each other and from the block's own.
    #[test]
    fn claude_part_id_is_stable() {
        let u = Uuid::parse_str("36c72c19-b4ad-4d95-a482-ce4e281952cb").unwrap();
        let (req, resp) = (
            Event::id_from_claude_part(&u, 0, "clarify.request"),
            Event::id_from_claude_part(&u, 0, "clarify.response"),
        );
        assert_eq!(req.to_string(), "6035cfda-c03f-5f8e-8027-0f3d69125170");
        assert_eq!(resp.to_string(), "c2a3d750-3b5a-5be9-8a81-587f88e43e22");
        assert_ne!(req, Event::id_from_claude_block(&u, 0));
        assert_ne!(req, Event::id_from_claude_part(&u, 1, "clarify.request"));
    }
}
