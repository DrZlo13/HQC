//! OpenAI's Codex through its App Server (SPEC §8.6, iteration 10): `codex app-server`, one
//! process per session, JSON-RPC over stdio (no `"jsonrpc"` field), read as plain JSON.
//!
//! The protocol is experimental and changes between Codex releases: the worker supports
//! [`SUPPORTED`] only, checked against `codex --version` at its start (the schema of that
//! version: `docs/notes/codex-app-server.md`).
//!
//! - `start`/`resume`: the process in the session's working folder with its environment (§14),
//!   `initialize` and `initialized`, `account/read` (signed in on the machine?), then
//!   `thread/resume` of the session's `runtime_session_id` or `thread/start`, with the mode's
//!   approval policy and sandbox, the model and hqc's MCP servers in `config.mcp_servers`; the
//!   session's system prompt (an agent's role in a room) as `developerInstructions` of both.
//! - `input`: `turn/start` (with the approval policy and sandbox policy only when they changed,
//!   which keeps the user's `network_access`); `turn/completed` ends it. An input written during
//!   a turn goes in by `turn/steer`.
//! - `stop`: `turn/interrupt`; a process that does not end its turn is ended.
//! - Approvals: the worker's `deny` and allow rules on a command's script (a shell wrapper
//!   unwrapped), else a card with Codex's own decisions; in a turn in `auto` the worker accepts
//!   what passes `deny` and what it cannot check is a card.
//! - MCP: hqc's own `hqc` server and the tools the worker's allow rules name run without
//!   approval, the tools its deny rules name are not offered (`mcp_servers.<name>` config); a
//!   tool call Codex asks to approve (`mcpServer/elicitation/request` marked
//!   `codex_approval_kind: mcp_tool_call`) goes through the worker's rules, else a card; a
//!   server's own form or link is a `clarify.request` with `server`.
//! - The feed: a command, a file change and a web search are calls with JSON arguments as the
//!   client reads Claude Code's (a web search once Codex filled it, at its end, with its
//!   results); a compaction is the `Compacting` activity, then `system context_compacted`; a
//!   retried request is the `Retrying` activity; a warning in a turn is `system
//!   runtime_notice`, a rerouted model `system model_fallback`; the account's usage limits go
//!   as `worker.limits` with `runtime: codex`.
//! - Subagents: a child thread Codex starts (`subAgentActivity`) is an `Agent` call launched in
//!   the background, a row of `subagents.live` fed by the child thread's own notifications on
//!   the same connection, and its end a `system task_notification`; its requests name it; its
//!   ■ is `turn/interrupt` of its turn.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{bail, Context};
use async_trait::async_trait;
use hqc_proto::event::{
    AgentTask, ApiRetry, ApprovalCanonical, ApprovalOption, Author, CancelReason, ClarifyAction,
    ClarifyAnswer, ClarifyQuestion, ContextCompacted, CostTokens, EventKind, LiveKind,
    LiveSubagent, ModelCost, RequestSubagent, SessionState, TaskStatus, TaskUsage,
};
use hqc_proto::frame::{Activity, LimitWindow, Limits, PermissionMode, Runtime, SessionInput};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, BufReader};
use uuid::Uuid;

use super::acp::{AGENT_SIGNED_OUT, CONVERSATION_LOST, POLICY_DENIED};
use super::claude_code::engine::{
    content, form_fields, preview, text, Fields, CONTEXT_COMPACTED, CONTEXT_COMPACTED_TEXT,
    ELICITATION_LIMIT, ELICITATION_UNSUPPORTED, MODEL_FALLBACK, PREVIEW_LIMIT, RUNTIME_NOTICE,
    SERVER_NAME_LIMIT, TASK_NOTIFICATION,
};
use super::claude_code::process::{CommandSpec, OsSpawner, Sig, SignalFn, Spawner};
use super::claude_code::McpLaunch;
use super::jsonrpc::{read_loop, Handler, NoHandler, Rpc, RpcError, METHOD_NOT_FOUND};
use super::{
    new_event, Adapter, AdapterEvent, AdapterFactory, EventSink, ResultFiles, QUESTION_DECLINED,
};
use crate::config::{CodexConfig, Config, StartSpec};
use crate::permissions::Policy;

/// The Codex versions this worker speaks the App Server protocol of: `[from, to)`.
pub const SUPPORTED: ((u32, u32, u32), (u32, u32, u32)) = ((0, 177, 0), (0, 178, 0));

/// Whether `version` (`0.177.0`) is one [`SUPPORTED`].
pub fn supported(version: &str) -> bool {
    let n: Vec<u32> = version.split('.').map(|p| p.parse().unwrap_or(0)).collect();
    let v = (
        *n.first().unwrap_or(&0),
        *n.get(1).unwrap_or(&0),
        *n.get(2).unwrap_or(&0),
    );
    v >= SUPPORTED.0 && v < SUPPORTED.1
}

/// Codex's settings of hqc's mode (SPEC §8.6).
struct ModePolicy {
    approval: &'static str,
    /// The sandbox mode of `thread/start` and `thread/resume`.
    sandbox: &'static str,
    /// The same as `turn/start`'s `sandboxPolicy`.
    sandbox_policy: Value,
    /// Who answers what the sandbox asks: always the worker (`user`), never Codex's own
    /// reviewer, whose decisions the worker's `deny` would not see.
    reviewer: &'static str,
}

fn policy_of(mode: PermissionMode) -> ModePolicy {
    let (approval, sandbox, sandbox_policy, reviewer) = match mode {
        PermissionMode::Ask => (
            "on-request",
            "read-only",
            json!({"type": "readOnly"}),
            "user",
        ),
        PermissionMode::Auto => (
            "on-request",
            "workspace-write",
            json!({"type": "workspaceWrite"}),
            "user",
        ),
        PermissionMode::AllowAll => (
            "never",
            "danger-full-access",
            json!({"type": "dangerFullAccess"}),
            "user",
        ),
    };
    ModePolicy {
        approval,
        sandbox,
        sandbox_policy,
        reviewer,
    }
}

/// `_meta.codex_approval_kind` of an `mcpServer/elicitation/request` that is Codex's own
/// question, not the server's; `mcp_tool_call` asks to approve a tool call.
const APPROVAL_KIND: &str = "codex_approval_kind";

/// hqc's own MCP server, which every mode allows: Codex has no classifier to give `hqc_card`,
/// `hqc_api`, `hqc_spawn` and `hqc_room` to as Claude Code's `auto` does, and a card for each would be the
/// per-call card the owner turns off (SPEC 0.333, §8.6).
const HQC_SERVER: &str = "hqc";

#[derive(Clone)]
pub struct CodexOptions {
    pub codex: Option<Arc<CodexConfig>>,
    pub mcp: Option<McpLaunch>,
    pub ssh: crate::ssh::Store,
    pub setup_timeout: Duration,
    /// How long `turn/steer` and `turn/interrupt` may go unanswered before the process is
    /// taken for wedged and ended (T3 Code's lesson).
    pub answer_timeout: Duration,
    pub stop_grace: Duration,
    pub kill_grace: Duration,
}

impl CodexOptions {
    pub fn from_config(cfg: &Config) -> Self {
        Self {
            codex: cfg.codex.clone(),
            mcp: None,
            ssh: cfg.ssh.clone(),
            setup_timeout: Duration::from_secs(60),
            answer_timeout: Duration::from_secs(10),
            stop_grace: Duration::from_secs(10),
            kill_grace: Duration::from_secs(5),
        }
    }
}

#[derive(Clone)]
pub struct CodexAdapters {
    opts: Arc<CodexOptions>,
    spawner: Arc<dyn Spawner>,
}

impl CodexAdapters {
    pub fn new(opts: CodexOptions, spawner: Arc<dyn Spawner>) -> Self {
        Self {
            opts: Arc::new(opts),
            spawner,
        }
    }

    pub fn from_config(cfg: &Config) -> Self {
        Self::new(CodexOptions::from_config(cfg), Arc::new(OsSpawner))
    }

    pub fn with_mcp(mut self, mcp: McpLaunch) -> Self {
        Arc::make_mut(&mut self.opts).mcp = Some(mcp);
        self
    }
}

impl AdapterFactory for CodexAdapters {
    fn supports(&self, runtime: Runtime) -> bool {
        runtime == Runtime::Codex && self.opts.codex.is_some()
    }

    fn create(&self, spec: &StartSpec, events: EventSink) -> Box<dyn Adapter> {
        Box::new(CodexAdapter {
            session_id: spec.session_id,
            opts: self.opts.clone(),
            spawner: self.spawner.clone(),
            events,
            run: None,
        })
    }

    fn mcp_program(&self) -> Option<PathBuf> {
        self.opts.mcp.as_ref().map(|m| m.program.clone())
    }
}

/// What the worker learns of Codex at its start, for `hello` (SPEC §5.4).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Probe {
    pub version: String,
    pub signed_in: bool,
    /// `model/list`: `{id, name, default, efforts}` each.
    pub models: Vec<Value>,
}

/// `codex --version`, then a short-lived App Server for `account/read` and `model/list`.
/// `Err`: no binary, a version not [`SUPPORTED`], or no answer.
pub async fn probe(codex: &CodexConfig, cwd: PathBuf, timeout: Duration) -> anyhow::Result<Probe> {
    let out = tokio::time::timeout(
        timeout,
        tokio::process::Command::new(&codex.command)
            .arg("--version")
            .kill_on_drop(true)
            .output(),
    )
    .await
    .context("`codex --version` timed out")?
    .with_context(|| format!("running {}", codex.command.display()))?;
    let version = crate::capabilities::parse_version(&String::from_utf8_lossy(&out.stdout))
        .context("unrecognised `codex --version` output")?;
    if !supported(&version) {
        bail!(
            "Codex {version} is not one this worker speaks the App Server of ({}.{}.x); install that version",
            SUPPORTED.0 .0,
            SUPPORTED.0 .1
        );
    }
    let env = crate::adapter::claude_code::child_env(std::env::vars());
    let spawned = OsSpawner.spawn(&CommandSpec {
        program: codex.command.clone(),
        args: vec!["app-server".into()],
        cwd,
        env,
    })?;
    let signal = spawned.signal;
    let rpc = Rpc::new(spawned.stdin, false);
    let reader = tokio::spawn(read_loop(spawned.stdout, rpc.clone(), Arc::new(NoHandler)));
    let asked = async {
        rpc.request("initialize", initialize_params()).await?;
        rpc.notify("initialized", json!({})).await?;
        let account = rpc.request("account/read", json!({})).await?;
        let models = rpc.request("model/list", json!({})).await?;
        Ok::<_, RpcError>((account, models))
    };
    let r = tokio::time::timeout(timeout, asked).await;
    let _ = signal(Sig::Terminate);
    reader.abort();
    let (account, models) = r
        .context("the App Server did not answer")?
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    Ok(Probe {
        version,
        signed_in: signed_in(&account),
        models: model_list(&models),
    })
}

fn initialize_params() -> Value {
    json!({"clientInfo": {"name": "hqc", "version": env!("CARGO_PKG_VERSION")}})
}

/// `account/read`: signed in unless Codex needs OpenAI's sign-in and has no account.
fn signed_in(account: &Value) -> bool {
    !(account["requiresOpenaiAuth"] == true && account["account"].is_null())
}

/// `model/list` as `hello` gives it to the client: the visible models.
fn model_list(models: &Value) -> Vec<Value> {
    models["data"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter(|m| m["hidden"] != true)
        .filter_map(|m| {
            Some(json!({
                "id": m["model"].as_str().or(m["id"].as_str())?,
                "name": m["displayName"].as_str().unwrap_or(""),
                "default": m["isDefault"] == true,
                "efforts": m["supportedReasoningEfforts"]
                    .as_array()
                    .map(|e| e.iter().filter_map(|x| x["reasoningEffort"].as_str().map(str::to_owned)).collect::<Vec<_>>())
                    .unwrap_or_default(),
            }))
        })
        .collect()
}

/// A request Codex waits on the person for.
enum AskedKind {
    /// A command or file change: answered with one of Codex's decisions.
    Approval,
    /// `item/tool/requestUserInput`, with the ids of its questions.
    Input { questions: Vec<String> },
    /// An MCP tool call to approve (`mcpServer/elicitation/request`): answered with an
    /// elicitation's action.
    McpApproval,
    /// An MCP server's own form (its fields by position) or link (`link`).
    Elicitation { fields: Fields, link: bool },
}

struct Asked {
    rpc_id: Value,
    kind: AskedKind,
    /// The subagent's thread that asks; `None`: the session's own thread.
    thread: Option<String>,
}

struct Turn {
    /// The mode the turn runs in: it cannot change during the turn.
    mode: PermissionMode,
    input: Uuid,
    /// Codex's id of the turn, from `turn/start`'s answer or `turn/started`.
    id: Option<String>,
    text: String,
    thinking: String,
    /// When the thinking being written began.
    thinking_since: Option<std::time::Instant>,
    tools: HashMap<String, std::time::Instant>,
    /// The model Codex rerouted the turn to (`model/rerouted`): its usage names it.
    model: Option<String>,
    /// The tokens of the turn's requests so far ([`Shared::count_tokens`]).
    spent: TokenCounts,
}

/// A subagent of the session's thread (SPEC §8.6): a thread Codex started for it, whose
/// notifications come on the same connection.
struct Child {
    /// Its thread: the task of its row and of its end.
    thread: String,
    /// The `subAgentActivity` item that started it (Codex's spawn call): its `Agent` call.
    call_id: String,
    /// The last segment of its `agentPath`, at most 200 bytes.
    name: String,
    /// Its row is shown: from its start, or a turn of its own after its end, to that end.
    running: bool,
    since: std::time::Instant,
    /// Its turn (`turn/started` of its thread): what its ■ interrupts.
    turn: Option<String>,
    /// What it does now: its latest tool item.
    activity: Option<String>,
    /// The model it was started on.
    model: Option<String>,
    /// Its thread's tokens so far.
    total_tokens: Option<u64>,
    /// The session's totals when it started: its own thread's, when it has the session's
    /// context, until its first request is counted.
    inherited: Option<TokenCounts>,
    /// Its thread's totals as last counted ([`grown`]).
    counted: Option<TokenCounts>,
    tool_uses: u64,
    /// Its latest agent message while its row is shown: the text of its end, empty after it.
    text: String,
}

impl Child {
    /// A turn of its own after its end: a new row.
    fn restart(&mut self) {
        self.running = true;
        self.since = std::time::Instant::now();
        self.activity = None;
        self.tool_uses = 0;
    }
}

/// The counts of a `tokenUsage` breakdown (`total` or `last`); `input` holds the cached input
/// and the cache writes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct TokenCounts {
    input: u64,
    cached: u64,
    written: u64,
    output: u64,
}

impl TokenCounts {
    fn of(v: &Value) -> Self {
        let n = |k: &str| v[k].as_u64().unwrap_or(0);
        Self {
            input: n("inputTokens"),
            cached: n("cachedInputTokens"),
            written: n("cacheWriteInputTokens"),
            output: n("outputTokens"),
        }
    }

    fn plus(self, other: Self) -> Self {
        Self {
            input: self.input.saturating_add(other.input),
            cached: self.cached.saturating_add(other.cached),
            written: self.written.saturating_add(other.written),
            output: self.output.saturating_add(other.output),
        }
    }

    /// The growth since `base`, per count; never negative.
    fn since(self, base: Self) -> Self {
        Self {
            input: self.input.saturating_sub(base.input),
            cached: self.cached.saturating_sub(base.cached),
            written: self.written.saturating_sub(base.written),
            output: self.output.saturating_sub(base.output),
        }
    }

    /// By kind, as hqc reports them. Codex counts the input read from the cache and the input
    /// written to it inside `inputTokens` (both come from its `input_tokens_details`); `input`
    /// is the part outside the cache, as for every runtime.
    fn by_kind(self) -> CostTokens {
        CostTokens {
            input: self
                .input
                .saturating_sub(self.cached)
                .saturating_sub(self.written),
            output: self.output,
            cache_read: self.cached,
            cache_write: self.written,
        }
    }
}

/// What a thread's totals grew by with the request that `usage` (a `tokenUsage`) counts since
/// `counted`, its totals before, which moves to them. A thread not counted yet had `total` less
/// `last`: a resumed one goes on from its count, a subagent's from its parent's when it has the
/// parent's context. Codex starts `total` over when the context overflows: a total below the
/// one before gives nothing, losing that step only.
fn grown(counted: &mut Option<TokenCounts>, usage: &Value) -> TokenCounts {
    let total = TokenCounts::of(&usage["total"]);
    let base = counted.unwrap_or_else(|| total.since(TokenCounts::of(&usage["last"])));
    *counted = Some(total);
    total.since(base)
}

struct Shared {
    session_id: Uuid,
    events: EventSink,
    policy: Policy,
    folder_rules: Option<crate::permissions::FolderRules>,
    workspace: PathBuf,
    /// The session's working folder (`<workspace>/<cwd>`).
    workdir: PathBuf,
    thread: Option<String>,
    turn: Option<Turn>,
    asked: BTreeMap<String, Asked>,
    usage: Value,
    /// The thread's totals as last counted; `None` until Codex's first count in this process.
    counted: Option<TokenCounts>,
    /// The mode the next `turn/start` runs in, and the one the last turn ran in.
    mode: PermissionMode,
    sent_mode: Option<PermissionMode>,
    model: Option<String>,
    sent_model: Option<String>,
    /// The model the thread started on, as Codex answered `thread/start` or `thread/resume`:
    /// the one of a session that names none.
    thread_model: Option<String>,
    /// What the agent waits on that its output does not show, as last sent.
    activity: Option<Activity>,
    /// A compaction under way: the context's tokens before it, and after it once Codex counted
    /// the compacted history.
    compaction: Option<(Option<u64>, Option<u64>)>,
    /// The account's usage limits as Codex reported them so far.
    limits: Limits,
    /// An update left a reached limit unnamed: `account/rateLimits/read` is to be asked.
    read_limits: bool,
    /// The subagents of the session's thread, in the order they started.
    children: Vec<Child>,
    /// What they spent since the last `usage`, by model: the next one has it.
    children_spent: BTreeMap<String, TokenCounts>,
    /// The changes of each file-change item under way, of the session's thread and of its
    /// subagents', for its approval card: a subagent's card may come after the session's turn.
    changes: HashMap<String, Value>,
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
            workflow: None,
            fork: None,
            compaction: None,
            model: None,
            goal: None,
            shared_secret: None,
            mcp_servers: None,
        })
    }

    fn signed_out(&self) -> AdapterEvent {
        self.system(
            AGENT_SIGNED_OUT,
            "Codex is not signed in on this machine: sign it in there with `codex login --device-auth` (RUNBOOK)".into(),
        )
    }

    fn flush_thinking(&mut self, out: &mut Vec<AdapterEvent>) {
        let Some(t) = self.turn.as_mut() else {
            return;
        };
        let text = std::mem::take(&mut t.thinking);
        let since = t.thinking_since.take();
        if !text.trim().is_empty() {
            let duration_ms = since.map(|s| s.elapsed().as_millis() as u64);
            out.push(self.event(EventKind::AgentThinking { text, duration_ms }));
        }
    }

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
                in_reply_to: Some(input),
                runtime: false,
                interrupted: false,
                refusal: false,
                approval_turn: false,
            }));
        }
    }

    /// A call, timed from its item's start: now, or the `item/started` of a web search, whose
    /// call goes at its end.
    fn tool_call(&mut self, id: &str, tool: String, args: String, out: &mut Vec<AdapterEvent>) {
        self.flush_text(out);
        if let Some(t) = self.turn.as_mut() {
            t.tools
                .entry(id.to_string())
                .or_insert_with(std::time::Instant::now);
        }
        out.push(self.event(EventKind::ToolCall {
            call_id: id.to_string(),
            tool,
            args_preview: preview(&args, PREVIEW_LIMIT),
        }));
    }

    /// `item` is the completed item: its `durationMs` (Codex's own time of a command or an MCP
    /// call) wins over the time since `item/started`, which may reach the worker late.
    fn tool_result(&mut self, item: &Value, error: bool, text: String) -> AdapterEvent {
        let id = item["id"].as_str().unwrap_or("");
        let started = self.turn.as_mut().and_then(|t| t.tools.remove(id));
        let duration_ms = item["durationMs"]
            .as_u64()
            .or_else(|| started.map(|s| s.elapsed().as_millis() as u64));
        let full = (text.len() > PREVIEW_LIMIT).then(|| preview(&text, super::FULL_RESULT_LIMIT));
        AdapterEvent::ToolResult {
            event: new_event(
                self.session_id,
                Author::Agent {
                    id: self.session_id,
                },
                EventKind::ToolResult {
                    call_id: id.to_string(),
                    result_preview: preview(&text, PREVIEW_LIMIT),
                    error,
                    error_text: None,
                    duration_ms,
                    artifact_id: None,
                    artifact_ids: vec![],
                    patch: None,
                },
            ),
            files: ResultFiles {
                text: full,
                images: vec![],
            },
        }
    }

    fn notification(&mut self, method: &str, p: &Value) -> Vec<AdapterEvent> {
        let mut out = Vec::new();
        if method == "serverRequest/resolved" {
            // Codex settled a request itself (an interrupt, its reviewer), of this thread or of
            // a subagent's: the card goes.
            let rid = &p["requestId"];
            let ids: Vec<String> = self
                .asked
                .iter()
                .filter(|(_, a)| &a.rpc_id == rid)
                .map(|(k, _)| k.clone())
                .collect();
            for request_id in ids {
                if let Some(a) = self.asked.remove(&request_id) {
                    out.push(self.cancel_event(request_id, &a, CancelReason::Withdrawn));
                }
            }
            return out;
        }
        if let Some(t) = p["threadId"]
            .as_str()
            .filter(|t| Some(*t) != self.thread.as_deref())
        {
            self.child_notification(t, method, p, &mut out);
            return out;
        }
        if matches!(self.activity, Some(Activity::Retrying(_)))
            && matches!(
                method,
                "item/agentMessage/delta"
                    | "item/reasoning/summaryTextDelta"
                    | "item/started"
                    | "item/completed"
            )
        {
            // The retried request answered.
            self.set_activity(None, &mut out);
        }
        match method {
            "turn/started" => {
                if let (Some(t), Some(id)) = (self.turn.as_mut(), p["turn"]["id"].as_str()) {
                    t.id = Some(id.to_string());
                }
            }
            "item/agentMessage/delta" => {
                if let Some(text) = p["delta"].as_str().map(str::to_owned) {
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
            "item/reasoning/summaryTextDelta" => {
                if let Some(text) = p["delta"].as_str().map(str::to_owned) {
                    if let Some(t) = self.turn.as_mut() {
                        t.thinking_since.get_or_insert_with(std::time::Instant::now);
                        t.thinking.push_str(&text);
                    }
                    out.push(self.event(EventKind::AgentDelta {
                        text,
                        reset: false,
                        thinking: true,
                    }));
                }
            }
            "item/started" => self.item_started(&p["item"], &mut out),
            "item/completed" => self.item_completed(&p["item"], &mut out),
            "turn/plan/updated" => {
                let items = p["plan"]
                    .as_array()
                    .map(Vec::as_slice)
                    .unwrap_or_default()
                    .iter()
                    .map(|s| AgentTask {
                        subject: preview(s["step"].as_str().unwrap_or(""), PREVIEW_LIMIT),
                        status: match s["status"].as_str() {
                            Some("pending") => TaskStatus::Pending,
                            Some("inProgress") => TaskStatus::InProgress,
                            Some("completed") => TaskStatus::Completed,
                            _ => TaskStatus::Unknown,
                        },
                        active_form: None,
                    })
                    .collect();
                out.push(self.event(EventKind::Tasks { items }));
            }
            "thread/tokenUsage/updated" => {
                self.usage = p["tokenUsage"].clone();
                self.count_tokens(p["turnId"].as_str());
                // During a compaction Codex counts the compacted history, before the item ends.
                if let Some((_, post)) = self.compaction.as_mut() {
                    *post = self.usage["last"]["totalTokens"].as_u64();
                }
            }
            "thread/name/updated" => {
                if let Some(t) = p["threadName"].as_str() {
                    let t = preview(t.lines().next().unwrap_or("").trim(), 200);
                    if !t.is_empty() {
                        out.push(AdapterEvent::Title(t));
                    }
                }
            }
            "turn/completed" => out.extend(self.end_turn(&p["turn"])),
            "account/rateLimits/updated" => {
                if let Some(l) = self.rate_limits(&p["rateLimits"]) {
                    out.push(AdapterEvent::Limits(l));
                }
            }
            "error" => {
                // A request Codex retries ("Reconnecting... 2/5"); an error it does not retry is
                // followed by a failed `turn/completed`, which says it.
                match (p["willRetry"] == true)
                    .then(|| codex_retry(&p["error"]))
                    .flatten()
                {
                    Some(r) => self.set_activity(Some(Activity::Retrying(r)), &mut out),
                    None => {
                        tracing::info!(session_id = %self.session_id, will_retry = %p["willRetry"], "Codex error: {}", preview(p["error"]["message"].as_str().unwrap_or(""), 500))
                    }
                }
            }
            "warning" | "guardianWarning" => {
                let msg = p["message"].as_str().unwrap_or("").trim();
                if self.turn.is_some() && !msg.is_empty() {
                    self.flush_text(&mut out);
                    out.push(self.system(RUNTIME_NOTICE, text(msg)));
                } else {
                    tracing::info!(session_id = %self.session_id, method, "Codex: {}", preview(msg, 500));
                }
            }
            // Sent at each start and settings change: the worker's log only.
            "configWarning" | "deprecationNotice" => {
                tracing::info!(session_id = %self.session_id, method, details = %preview(p["details"].as_str().unwrap_or(""), 500), "Codex: {}", preview(p["summary"].as_str().unwrap_or(""), 500))
            }
            "model/rerouted" => {
                let to = p["toModel"].as_str().unwrap_or("").to_string();
                self.flush_text(&mut out);
                out.push(self.system(
                    MODEL_FALLBACK,
                    text(&format!(
                        "{} → {to}: {}",
                        p["fromModel"].as_str().unwrap_or(""),
                        p["reason"].as_str().unwrap_or("")
                    )),
                ));
                if let Some(t) = self.turn.as_mut() {
                    t.model = Some(to);
                }
            }
            _ => {}
        }
        out
    }

    /// Sends the activity when it changed.
    fn set_activity(&mut self, a: Option<Activity>, out: &mut Vec<AdapterEvent>) {
        if self.activity != a {
            self.activity = a.clone();
            out.push(AdapterEvent::Activity(a));
        }
    }

    /// `account/rateLimits/updated` (SPEC §8.6): Codex's `codex` limit merged into what it said
    /// before, as Codex asks of an update that may leave values out: a window by its length (5
    /// hours, 7 days; another length, or a window without a reset time, is left out) with its
    /// `usedPercent` as the used share; a limit an update says is reached is `rejected`, named
    /// by Codex's type, and resets with its fullest window used up. `None` while no window and
    /// no limit is known.
    fn rate_limits(&mut self, r: &Value) -> Option<Limits> {
        if r["limitId"].as_str().is_some_and(|id| id != "codex") {
            return None;
        }
        // An update that no longer names the reached limit does not say it is gone (an absent
        // value keeps the old one): only a full read does.
        if self.limits.status.is_some() && r["rateLimitReachedType"].as_str().is_none() {
            self.read_limits = true;
        }
        for w in [&r["primary"], &r["secondary"]] {
            let (Some(mins), Some(used), Some(resets_at)) = (
                w["windowDurationMins"].as_i64(),
                w["usedPercent"].as_f64(),
                w["resetsAt"].as_i64(),
            ) else {
                continue;
            };
            let window = Some(LimitWindow {
                utilization: used / 100.0,
                resets_at,
            });
            match mins {
                300 => self.limits.five_hour = window,
                10080 => self.limits.seven_day = window,
                _ => {}
            }
        }
        if let Some(kind) = r["rateLimitReachedType"].as_str() {
            let l = &mut self.limits;
            let full = [&l.five_hour, &l.seven_day]
                .into_iter()
                .flatten()
                .filter(|w| w.utilization >= 1.0)
                .max_by(|a, b| a.utilization.total_cmp(&b.utilization))
                .map(|w| w.resets_at);
            l.status = Some("rejected".into());
            l.rate_limit_type = Some(text(kind));
            l.resets_at = full;
        }
        let l = &self.limits;
        (l.five_hour.is_some() || l.seven_day.is_some() || l.status.is_some()).then(|| l.clone())
    }

    /// The answer of `account/rateLimits/read`: Codex's whole state of the account's limits,
    /// which replaces what its updates merged; sent also when it is empty, so that a reached
    /// limit goes.
    fn read_rate_limits(&mut self, r: &Value) -> Limits {
        self.limits = no_limits();
        let codex = &r["rateLimitsByLimitId"]["codex"];
        self.rate_limits(if codex.is_object() {
            codex
        } else {
            &r["rateLimits"]
        });
        self.limits.clone()
    }

    fn item_started(&mut self, item: &Value, out: &mut Vec<AdapterEvent>) {
        let Some(id) = item["id"].as_str() else {
            return;
        };
        match item["type"].as_str() {
            Some("reasoning") => {
                if let Some(t) = self.turn.as_mut() {
                    t.thinking_since = Some(std::time::Instant::now());
                }
            }
            Some("commandExecution") => {
                // Codex runs each command as `/bin/zsh -lc '<script>'`: the card shows the
                // script, or the whole line when it is not such a wrapper.
                let script = self.script(item);
                self.tool_call(
                    id,
                    "Bash".into(),
                    json!({ "command": script }).to_string(),
                    out,
                )
            }
            Some("fileChange") => {
                self.changes.insert(id.to_string(), item["changes"].clone());
                let args = change_args(&item["changes"]);
                self.tool_call(id, "Edit".into(), args.to_string(), out)
            }
            Some("mcpToolCall") => {
                let tool = format!(
                    "mcp__{}__{}",
                    item["server"].as_str().unwrap_or(""),
                    item["tool"].as_str().unwrap_or("")
                );
                let args = item["arguments"].to_string();
                self.tool_call(id, tool, args, out)
            }
            Some("webSearch") => {
                // Codex fills the item only at its end: the call goes then, timed from now.
                self.flush_text(out);
                if let Some(t) = self.turn.as_mut() {
                    t.tools.insert(id.to_string(), std::time::Instant::now());
                }
            }
            Some("contextCompaction") => {
                self.flush_text(out);
                // The context's tokens before it: Codex's last count.
                self.compaction = Some((self.usage["last"]["totalTokens"].as_u64(), None));
                self.set_activity(Some(Activity::Compacting), out);
            }
            _ => {}
        }
    }

    /// A command item's script: Codex runs each command as `/bin/zsh -lc '<script>'`; the whole
    /// line when it is not such a wrapper.
    fn script(&self, item: &Value) -> String {
        let cmd = item["command"].as_str().unwrap_or("");
        crate::permissions::shell_script(cmd, &self.workspace).unwrap_or_else(|| cmd.to_string())
    }

    fn item_completed(&mut self, item: &Value, out: &mut Vec<AdapterEvent>) {
        let Some(id) = item["id"].as_str() else {
            return;
        };
        let status = item["status"].as_str().unwrap_or("completed");
        let failed = matches!(status, "failed" | "declined");
        match item["type"].as_str() {
            Some("reasoning") => self.flush_thinking(out),
            Some("commandExecution") => {
                let mut text = item["aggregatedOutput"].as_str().unwrap_or("").to_string();
                if let Some(code) = item["exitCode"].as_i64().filter(|c| *c != 0) {
                    text.push_str(&format!("\n(exit code {code})"));
                }
                if status == "declined" {
                    text = "Declined".into();
                }
                let error = failed || item["exitCode"].as_i64().is_some_and(|c| c != 0);
                out.push(self.tool_result(item, error, text));
            }
            Some("fileChange") => {
                self.changes.remove(id);
                out.push(self.tool_result(item, failed, change_diffs(&item["changes"])));
            }
            Some("mcpToolCall") => {
                let text = match item["error"]["message"].as_str() {
                    Some(e) => e.to_string(),
                    None => item["result"]["content"]
                        .as_array()
                        .map(Vec::as_slice)
                        .unwrap_or_default()
                        .iter()
                        .filter_map(|c| c["text"].as_str())
                        .collect::<Vec<_>>()
                        .join("\n"),
                };
                let error = failed || !item["error"].is_null();
                out.push(self.tool_result(item, error, text));
            }
            Some("webSearch") => {
                self.tool_call(
                    id,
                    "WebSearch".into(),
                    web_search_args(item).to_string(),
                    out,
                );
                out.push(self.tool_result(item, false, web_search_results(&item["results"])));
            }
            Some("contextCompaction") => {
                self.set_activity(None, out);
                let (pre, post) = self.compaction.take().unwrap_or_default();
                out.push(self.event(EventKind::System {
                    level: None,
                    text: CONTEXT_COMPACTED_TEXT.into(),
                    code: CONTEXT_COMPACTED.into(),
                    call_id: None,
                    status: None,
                    task_id: None,
                    from_session_id: None,
                    usage: None,
                    workflow: None,
                    fork: None,
                    compaction: pre.map(|pre_tokens| ContextCompacted {
                        trigger: "auto".into(),
                        pre_tokens,
                        post_tokens: post,
                    }),
                    model: None,
                    goal: None,
                    shared_secret: None,
                    mcp_servers: None,
                }));
            }
            Some("subAgentActivity") => self.sub_agent_activity(item, out),
            _ => {}
        }
    }

    /// A `subAgentActivity` item of the session's thread (SPEC §8.6): `started` is an `Agent`
    /// call launched in the background, and the subagent's row; `interrupted` ends it as
    /// stopped, `completed` as completed unless its own `turn/completed` ended it already.
    /// `interacted` changes nothing: Codex sends it for a message that waits in the subagent's
    /// mailbox without a turn too; a turn it starts comes as its own `turn/started`.
    fn sub_agent_activity(&mut self, item: &Value, out: &mut Vec<AdapterEvent>) {
        let Some(thread) = item["agentThreadId"].as_str() else {
            return;
        };
        let known = self.children.iter().position(|c| c.thread == thread);
        match (item["kind"].as_str(), known) {
            (Some("started"), None) => {
                let id = item["id"].as_str().unwrap_or(thread);
                let path = item["agentPath"].as_str().unwrap_or("");
                // Its row's and its card's name, as the Claude Code adapter bounds a subagent's.
                let name = preview(
                    path.rsplit('/')
                        .find(|s| !s.is_empty())
                        .unwrap_or("subagent"),
                    200,
                );
                let mut args = json!({"description": name, "agent_path": text(path),
                    "run_in_background": true});
                if let Some(m) = item["model"].as_str() {
                    args["model"] = json!(m);
                }
                self.tool_call(id, "Agent".into(), args.to_string(), out);
                // As Claude Code answers a background `Agent` call: the client draws the launch.
                out.push(self.tool_result(
                    item,
                    false,
                    format!("Async agent launched successfully.\nagentId: {thread}"),
                ));
                self.children.push(Child {
                    thread: thread.to_string(),
                    call_id: id.to_string(),
                    name,
                    running: true,
                    since: std::time::Instant::now(),
                    turn: None,
                    activity: None,
                    model: item["model"]
                        .as_str()
                        .map(str::to_owned)
                        .or_else(|| self.sent_model.clone())
                        .or_else(|| self.thread_model.clone()),
                    total_tokens: None,
                    inherited: self.counted,
                    counted: None,
                    tool_uses: 0,
                    text: String::new(),
                });
                self.children_events(out);
            }
            (Some("interrupted"), Some(i)) => self.end_child(i, "stopped", None, out),
            (Some("completed"), Some(i)) => {
                // `subagent-completed-<its turn>`: the end of an earlier turn of its thread does
                // not end a row of a later one.
                let c = &self.children[i];
                let turn = item["id"]
                    .as_str()
                    .and_then(|id| id.strip_prefix("subagent-completed-"));
                if turn.is_none() || c.turn.is_none() || turn == c.turn.as_deref() {
                    self.end_child(i, "completed", None, out);
                }
            }
            _ => {}
        }
    }

    /// A notification of another thread: a subagent's feeds its row and ends it; any other
    /// thread's is not this session's.
    fn child_notification(
        &mut self,
        thread: &str,
        method: &str,
        p: &Value,
        out: &mut Vec<AdapterEvent>,
    ) {
        // A file change's changes, for the card of its request, from its start to its end, of
        // any thread: a subagent's item can start before the session's `started` item makes the
        // subagent known.
        let item = &p["item"];
        if let (Some("fileChange"), Some(id)) = (item["type"].as_str(), item["id"].as_str()) {
            match method {
                "item/started" => {
                    self.changes.insert(id.to_string(), item["changes"].clone());
                }
                "item/completed" => {
                    self.changes.remove(id);
                }
                _ => {}
            }
        }
        let Some(i) = self.children.iter().position(|c| c.thread == thread) else {
            return;
        };
        self.child_turn(p);
        match method {
            "turn/started" => {
                let c = &mut self.children[i];
                c.turn = p["turn"]["id"].as_str().map(str::to_owned);
                if !c.running {
                    c.restart();
                    self.children_events(out);
                }
            }
            "item/started" => {
                let Some(activity) = self.child_activity(item) else {
                    return;
                };
                let c = &mut self.children[i];
                if c.running {
                    c.activity = Some(activity);
                    c.tool_uses += 1;
                    self.children_events(out);
                }
            }
            "item/completed" if item["type"] == "agentMessage" => {
                let c = &mut self.children[i];
                // A message after its end is of the ended turn: no end reads it.
                if let Some(t) = item["text"]
                    .as_str()
                    .filter(|t| c.running && !t.trim().is_empty())
                {
                    c.text = t.to_string();
                }
            }
            "thread/tokenUsage/updated" => {
                let c = &mut self.children[i];
                if let Some(n) = p["tokenUsage"]["total"]["totalTokens"].as_u64() {
                    c.total_tokens = Some(n);
                }
                // Codex sends the count also after a request that failed: before the first one
                // that answered, it is the inherited one, with the session's request as `last`.
                if c.counted.is_none()
                    && c.inherited == Some(TokenCounts::of(&p["tokenUsage"]["total"]))
                {
                    c.counted = c.inherited;
                }
                let grown = grown(&mut c.counted, &p["tokenUsage"]);
                if let Some(model) = c.model.clone().filter(|_| grown != TokenCounts::default()) {
                    let spent = self.children_spent.entry(model).or_default();
                    *spent = spent.plus(grown);
                }
                if c.running {
                    self.children_events(out);
                }
            }
            "turn/completed" => {
                let t = &p["turn"];
                let c = &self.children[i];
                // The end of a turn before the one its row is of.
                if c.turn.is_some() && c.turn.as_deref() != t["id"].as_str() {
                    return;
                }
                let status = match t["status"].as_str() {
                    Some("interrupted") => "stopped",
                    Some("failed") => "failed",
                    _ => "completed",
                };
                // Its final answer, else its last message; a failed turn's error.
                let answer = t["items"]
                    .as_array()
                    .map(Vec::as_slice)
                    .unwrap_or_default()
                    .iter()
                    .rev()
                    .find(|it| it["type"] == "agentMessage")
                    .and_then(|it| it["text"].as_str());
                let text = match (status, t["error"]["message"].as_str(), answer) {
                    ("failed", Some(e), _) => Some(e.to_string()),
                    (_, _, Some(a)) if !a.trim().is_empty() => Some(a.to_string()),
                    _ => None,
                };
                self.end_child(i, status, text, out);
            }
            _ => {}
        }
    }

    /// The turn of the subagent whose notification or request `p` is, from its `turnId`, while
    /// its turn is not known: its `turn/started` can come before the session's `started` item
    /// made it known, and is then not seen.
    fn child_turn(&mut self, p: &Value) {
        let (Some(thread), Some(turn)) = (p["threadId"].as_str(), p["turnId"].as_str()) else {
            return;
        };
        if let Some(c) = self
            .children
            .iter_mut()
            .find(|c| c.thread == thread && c.turn.is_none())
        {
            c.turn = Some(turn.to_string());
        }
    }

    /// What a subagent's item that started says it does, for its row: a tool's; none for the
    /// rest.
    fn child_activity(&self, item: &Value) -> Option<String> {
        let what = match item["type"].as_str()? {
            "commandExecution" => {
                let script = self.script(item);
                format!("Running {}", script.lines().next().unwrap_or(""))
            }
            "fileChange" => format!(
                "Editing {}",
                change_args(&item["changes"])["file_path"]
                    .as_str()
                    .unwrap_or("")
            ),
            "mcpToolCall" => format!(
                "mcp__{}__{}",
                item["server"].as_str().unwrap_or(""),
                item["tool"].as_str().unwrap_or("")
            ),
            "webSearch" => "Searching the web".into(),
            _ => return None,
        };
        Some(preview(&what, 200))
    }

    /// Subagent `i` ended: its `system task_notification`, as the Claude Code adapter's
    /// (SPEC §8.1), with `report` as its text, else its last message, then the rows without it.
    /// The message is not kept past the end.
    fn end_child(
        &mut self,
        i: usize,
        status: &str,
        report: Option<String>,
        out: &mut Vec<AdapterEvent>,
    ) {
        let c = &mut self.children[i];
        if !c.running {
            return;
        }
        c.running = false;
        let last = std::mem::take(&mut c.text);
        let report = report.unwrap_or(last);
        let usage = c.total_tokens.map(|total_tokens| TaskUsage {
            total_tokens,
            tool_uses: c.tool_uses,
            duration_ms: c.since.elapsed().as_millis() as u64,
        });
        let (call_id, task_id) = (c.call_id.clone(), c.thread.clone());
        out.push(self.event(EventKind::System {
            level: None,
            text: text(&report),
            code: TASK_NOTIFICATION.into(),
            call_id: Some(call_id),
            status: Some(status.into()),
            task_id: Some(task_id),
            from_session_id: None,
            usage,
            workflow: None,
            fork: None,
            compaction: None,
            model: None,
            goal: None,
            shared_secret: None,
            mcp_servers: None,
        }));
        self.children_events(out);
    }

    /// How many subagents work, and their rows.
    fn children_events(&self, out: &mut Vec<AdapterEvent>) {
        let rows: Vec<LiveSubagent> = self
            .children
            .iter()
            .filter(|c| c.running)
            .map(|c| LiveSubagent {
                task_id: c.thread.clone(),
                description: c.name.clone(),
                activity: c.activity.clone(),
                total_tokens: c.total_tokens,
                tool_uses: Some(c.tool_uses),
                duration_ms: c.since.elapsed().as_millis() as u64,
                call_id: Some(c.call_id.clone()),
                kind: Some(LiveKind::Agent),
                stoppable: true,
                due_in_ms: None,
                retry: None,
                workflow: None,
                long_run_notes: None,
            })
            .collect();
        out.push(AdapterEvent::Subagents(rows.len() as u32));
        out.push(AdapterEvent::LiveSubagents(rows));
    }

    /// The subagent a request of thread `p["threadId"]` comes from: its thread and how its card
    /// names it; `None` for the session's own thread.
    fn requester(&self, p: &Value) -> Option<(String, RequestSubagent)> {
        let thread = p["threadId"].as_str()?;
        let c = self.children.iter().find(|c| c.thread == thread)?;
        Some((
            c.thread.clone(),
            RequestSubagent {
                task_id: c.thread.clone(),
                description: c.name.clone(),
            },
        ))
    }

    /// Adds to the running turn what the thread's totals grew by with the request
    /// `thread/tokenUsage/updated` counts. An update of another turn (Codex replays the stored
    /// count after `thread/resume`, with the earlier turn's id) only moves the base to its
    /// totals.
    fn count_tokens(&mut self, turn_id: Option<&str>) {
        let grown = grown(&mut self.counted, &self.usage);
        let running = self
            .turn
            .as_mut()
            .filter(|t| t.id.is_some() && t.id.as_deref() == turn_id);
        if let Some(turn) = running {
            turn.spent = turn.spent.plus(grown);
        }
    }

    /// `turn/completed`: the final message, usage, `status idle`, the end.
    fn end_turn(&mut self, t: &Value) -> Vec<AdapterEvent> {
        let mut out = Vec::new();
        self.flush_thinking(&mut out);
        self.compaction = None;
        self.set_activity(None, &mut out);
        let Some(turn) = self.turn.take() else {
            return out;
        };
        let status = t["status"].as_str().unwrap_or("completed");
        match status {
            "interrupted" => {
                if !turn.text.trim().is_empty() {
                    out.push(self.event(EventKind::AgentMessage {
                        text: turn.text.clone(),
                        r#final: false,
                        in_reply_to: Some(turn.input),
                        runtime: false,
                        interrupted: true,
                        refusal: false,
                        approval_turn: false,
                    }));
                }
            }
            "failed" => {
                if t["error"]["codexErrorInfo"] == "unauthorized" {
                    out.push(self.signed_out());
                } else {
                    out.push(self.event(EventKind::AgentMessage {
                        text: format!(
                            "Codex failed the turn: {}",
                            t["error"]["message"].as_str().unwrap_or("an error")
                        ),
                        r#final: true,
                        in_reply_to: Some(turn.input),
                        runtime: true,
                        interrupted: false,
                        refusal: false,
                        approval_turn: false,
                    }));
                }
            }
            _ => out.push(self.event(EventKind::AgentMessage {
                text: turn.text.clone(),
                r#final: true,
                in_reply_to: Some(turn.input),
                runtime: false,
                interrupted: false,
                refusal: false,
                approval_turn: false,
            })),
        }
        // All the requests of the turn: none when Codex counted nothing in it.
        let spent = turn.spent;
        if spent != TokenCounts::default() {
            let has = |k: &str| !self.usage["total"][k].is_null();
            let model = turn
                .model
                .clone()
                .or_else(|| self.sent_model.clone())
                .or_else(|| self.thread_model.clone());
            let mut by_model = std::mem::take(&mut self.children_spent);
            if let Some(model) = model.clone().filter(|_| !by_model.is_empty()) {
                let own = by_model.entry(model).or_default();
                *own = own.plus(spent);
            }
            let tokens = spent.by_kind();
            out.push(
                self.event(EventKind::Usage {
                    input_tokens: tokens.input,
                    output_tokens: tokens.output,
                    cache_read: has("cachedInputTokens").then_some(tokens.cache_read),
                    cache_write: has("cacheWriteInputTokens").then_some(tokens.cache_write),
                    cost_usd: None,
                    cost_tokens: None,
                    cost_models: by_model
                        .into_iter()
                        .map(|(model, spent)| ModelCost {
                            model,
                            tokens: spent.by_kind(),
                            cost_usd: None,
                        })
                        .collect(),
                    session_cost_usd: None,
                    session_tokens: self.usage["total"]["totalTokens"].as_u64(),
                    model,
                    context_tokens: self.usage["last"]["totalTokens"].as_u64(),
                    context_limit: self.usage["modelContextWindow"].as_u64(),
                    cache_ttl_s: None,
                }),
            );
        }
        // A subagent's requests stay: it may go on after the turn.
        out.extend(
            self.cancel_asked(CancelReason::Stopped, |a| a.thread.is_none())
                .1,
        );
        out.push(self.event(EventKind::Status {
            state: SessionState::Idle,
            detail: None,
            in_reply_to: Some(turn.input),
        }));
        out.push(AdapterEvent::TurnEnded {
            carried: vec![],
            dropped: vec![],
        });
        out
    }

    fn cancel_event(&self, request_id: String, a: &Asked, reason: CancelReason) -> AdapterEvent {
        match a.kind {
            AskedKind::Approval | AskedKind::McpApproval => {
                self.event(EventKind::ApprovalCancel { request_id, reason })
            }
            AskedKind::Input { .. } | AskedKind::Elicitation { .. } => {
                self.event(EventKind::ClarifyCancel { request_id, reason })
            }
        }
    }

    /// The open requests `which` picks closed: Codex's ids with the answer each takes, and the
    /// events.
    fn cancel_asked(
        &mut self,
        reason: CancelReason,
        which: impl Fn(&Asked) -> bool,
    ) -> (Vec<(Value, Value)>, Vec<AdapterEvent>) {
        let (asked, kept): (BTreeMap<_, _>, BTreeMap<_, _>) = std::mem::take(&mut self.asked)
            .into_iter()
            .partition(|(_, a)| which(a));
        self.asked = kept;
        let mut answers = Vec::new();
        let mut out = Vec::new();
        for (request_id, a) in asked {
            let answer = match a.kind {
                AskedKind::Approval => json!({"decision": "cancel"}),
                AskedKind::Input { .. } => json!({"answers": {}}),
                AskedKind::McpApproval | AskedKind::Elicitation { .. } => {
                    json!({"action": "cancel"})
                }
            };
            out.push(self.cancel_event(request_id, &a, reason));
            answers.push((a.rpc_id, answer));
        }
        (answers, out)
    }

    /// `item/commandExecution/requestApproval` and `item/fileChange/requestApproval` (SPEC §8.6):
    /// the worker's `deny` declines what it matches: a command (the script of a shell wrapper,
    /// every part of it), a file change by a tool-wide `Edit` or `Write` rule. In a turn in `auto`
    /// what the deny rules could check and passed is accepted: a command whose script splits into
    /// simple commands, none of them a shell; anything else (no command, a network or file-change
    /// request, a script it cannot read) is a card, as in `ask`, where an allow rule in the
    /// session's folder accepts a command.
    fn approval(
        &mut self,
        rpc_id: Value,
        method: &str,
        p: &Value,
    ) -> (Option<Value>, Vec<AdapterEvent>) {
        let mut out = Vec::new();
        let command = (method == "item/commandExecution/requestApproval")
            .then(|| p["command"].as_str().map(str::to_owned))
            .flatten();
        let script = command
            .as_deref()
            .and_then(|c| crate::permissions::shell_script(c, &self.workspace));
        let deny = if method == "item/fileChange/requestApproval" {
            ["Edit", "Write"]
                .iter()
                .find_map(|t| self.policy.denied_by(t, &json!({})))
                .map(|rule| (rule.to_string(), "a file change".to_string()))
        } else {
            [command.as_deref(), script.as_deref()]
                .into_iter()
                .flatten()
                .find_map(|c| self.policy.denied_by("Bash", &json!({ "command": c })))
                .map(|rule| {
                    (
                        rule.to_string(),
                        preview(command.as_deref().unwrap_or(""), 200),
                    )
                })
        };
        if let Some((rule, what)) = deny {
            out.push(self.system(
                POLICY_DENIED,
                format!("Denied by the worker's rule {rule}: {what}"),
            ));
            return (Some(json!({"decision": "decline"})), out);
        }
        // `auto`: run what passed the deny rules; Codex's sandbox bounds what runs without a
        // request.
        let checked = script.as_deref().is_some_and(|s| {
            crate::permissions::split_command(s, &self.workspace).is_some_and(|parts| {
                parts.iter().all(|p| {
                    p.words
                        .first()
                        .is_none_or(|w| !crate::permissions::is_shell(w))
                })
            })
        });
        if self.turn_mode() == PermissionMode::Auto && checked {
            return (Some(json!({"decision": "accept"})), out);
        }
        // Where the command runs, resolved (a symlink or `..` inside the workspace leads out of
        // it): only in the workspace or the session's folder an allow rule accepts it, the rules
        // being read against the workspace, and anywhere but the session's folder, the folder the
        // approver is told the session works in, the card names its `cwd` (SPEC §8.6).
        let real = p["cwd"]
            .as_str()
            .and_then(|c| crate::sys::canonical(c).ok());
        let same =
            |dir: &std::path::Path| real.is_some() && crate::sys::canonical(dir).ok() == real;
        let in_workdir = same(&self.workdir);
        let here = in_workdir || same(&self.workspace);
        if let Some(cmd) = &script {
            let input = json!({ "command": cmd });
            // Any other `cwd`, or one that does not resolve, is a card.
            let allowed = here
                && (self.policy.allowed_by("Bash", &input).is_some()
                    || self.folder_rules.as_ref().is_some_and(|f| {
                        self.policy
                            .folder_allows(f, &self.workspace, "Bash", &input)
                            .is_some()
                    }));
            if allowed {
                return (Some(json!({"decision": "accept"})), out);
            }
        }
        // The arguments as JSON, the way the request card and the hub's approver read a call's,
        // with what decides what the call does: a command's `cwd` outside the session's folder
        // and the network access it asks for, each changed file's kind and the root a file
        // change asks to write under. What hqc cannot put so is a bare string, which the hub reads
        // as cut arguments and hands to the owner, never to its approver: input to a running
        // command or a managed checkpoint (a `kind` other than `command`) as `<kind>: <command>`
        // (prefixed, so that no input reads as JSON), a request with neither a command nor a host,
        // a file change whose changes were not seen.
        let reason = |default: &str| p["reason"].as_str().unwrap_or(default).to_string();
        // A managed-network prompt: the host and protocol the call asks to reach.
        let network = p["networkApprovalContext"]
            .is_object()
            .then(|| p["networkApprovalContext"].clone());
        let (tool, description, args) = if method == "item/fileChange/requestApproval" {
            let changes = p["itemId"]
                .as_str()
                .and_then(|i| self.changes.get(i))
                .filter(|c| c.as_array().is_some_and(|a| !a.is_empty()));
            // Writes under this root for the rest of the session, not only these files.
            let root = p["grantRoot"].as_str().filter(|r| !r.is_empty());
            let args = match (changes, root) {
                (Some(changes), _) => {
                    let mut args = change_args(changes);
                    args["diff"] = json!(change_diffs(changes));
                    if let Some(root) = root {
                        args["grant_root"] = json!(root);
                    }
                    args.to_string()
                }
                (None, Some(root)) => {
                    format!("changes not known; writes under {root} for the rest of the session")
                }
                (None, None) => "changes not known".to_string(),
            };
            ("Edit".to_string(), reason("Change files"), args)
        } else {
            let kind = p["kind"].as_str().filter(|k| *k != "command");
            let what = if command.is_none() && network.is_some() {
                "Reach a host over the network"
            } else {
                "Run a command"
            };
            let args = match (&command, kind) {
                (Some(c), None) => {
                    let mut args = json!({ "command": script.as_deref().unwrap_or(c) });
                    if !in_workdir && !p["cwd"].is_null() {
                        args["cwd"] = p["cwd"].clone();
                    }
                    if let Some(network) = network {
                        args["network"] = network;
                    }
                    args.to_string()
                }
                (Some(c), Some(kind)) => format!("{kind}: {c}"),
                // A network approval comes without a command: the host is all it asks for.
                (None, _) => match network {
                    Some(network) => json!({ "network": network }).to_string(),
                    None => "command not known".to_string(),
                },
            };
            ("Bash".to_string(), reason(what), args)
        };
        let request_id = Uuid::now_v7().to_string();
        let opt = |id: &str, label: &str, canonical| ApprovalOption {
            id: id.into(),
            label: label.into(),
            canonical,
            grant: None,
        };
        let (thread, subagent) = self.requester(p).unzip();
        out.push(self.event(EventKind::ApprovalRequest {
            request_id: request_id.clone(),
            call_id: None,
            tool,
            description: preview(&description, PREVIEW_LIMIT),
            args_preview: Some(preview(&args, PREVIEW_LIMIT)),
            options: vec![
                opt("accept", "Allow", ApprovalCanonical::Once),
                opt(
                    "acceptForSession",
                    "Allow for this session",
                    ApprovalCanonical::Session,
                ),
                opt("decline", "Deny", ApprovalCanonical::Deny),
                opt("cancel", "Deny and stop", ApprovalCanonical::Deny),
            ],
            expires_at: None,
            policy_hint: None,
            rule_suggestions: None,
            secret: None,
            reason: None,
            display_name: None,
            human_only: false,
            subagent,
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
                kind: AskedKind::Approval,
                thread,
            },
        );
        (None, out)
    }

    /// `item/tool/requestUserInput`: Codex's questions to the person.
    fn user_input(&mut self, rpc_id: Value, p: &Value) -> Vec<AdapterEvent> {
        let questions: Vec<ClarifyQuestion> = p["questions"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default()
            .iter()
            .filter_map(|q| {
                let opts = q["options"].as_array();
                Some(ClarifyQuestion {
                    id: q["id"].as_str()?.to_string(),
                    text: q["question"].as_str().unwrap_or("").to_string(),
                    header: q["header"].as_str().map(str::to_owned),
                    options: opts.map(|o| {
                        o.iter()
                            .map(|x| x["label"].as_str().unwrap_or("").to_string())
                            .collect()
                    }),
                    option_descriptions: opts.map(|o| {
                        o.iter()
                            .map(|x| x["description"].as_str().unwrap_or("").to_string())
                            .collect()
                    }),
                    option_previews: None,
                    multi: None,
                    required: false,
                    input: None,
                })
            })
            .collect();
        let ids = questions.iter().map(|q| q.id.clone()).collect();
        let request_id = Uuid::now_v7().to_string();
        let (thread, subagent) = self.requester(p).unzip();
        let ev = self.event(EventKind::ClarifyRequest {
            request_id: request_id.clone(),
            questions,
            server: None,
            message: None,
            url: None,
            subagent,
        });
        self.asked.insert(
            request_id,
            Asked {
                rpc_id,
                kind: AskedKind::Input { questions: ids },
                thread,
            },
        );
        vec![ev]
    }
}

impl Shared {
    /// The mode of the running turn, else the one the thread runs in.
    fn turn_mode(&self) -> PermissionMode {
        self.turn
            .as_ref()
            .map(|t| t.mode)
            .unwrap_or(self.sent_mode.unwrap_or(self.mode))
    }

    /// `mcpServer/elicitation/request`: Codex asking to approve an MCP tool call
    /// ([`Self::mcp_tool_approval`]), another question of Codex's own (declined: none is
    /// offered), or a server's own form or link → `clarify.request` with `server`, the way
    /// the Claude Code adapter asks it; a form the card cannot ask, or one too large, is
    /// answered `cancel` with a `system elicitation_unsupported` line.
    fn elicitation(&mut self, rpc_id: Value, p: &Value) -> (Option<Value>, Vec<AdapterEvent>) {
        let server = preview(p["serverName"].as_str().unwrap_or(""), SERVER_NAME_LIMIT);
        match p["_meta"][APPROVAL_KIND].as_str() {
            Some("mcp_tool_call") => return self.mcp_tool_approval(rpc_id, &server, p),
            Some(kind) => {
                tracing::info!(session_id = %self.session_id, %server, kind, "Codex's request not offered; declined");
                return (Some(json!({"action": "decline"})), vec![]);
            }
            None => {}
        }
        let link = p["mode"] == "url";
        let url = p["url"]
            .as_str()
            .filter(|u| link && !u.is_empty())
            .map(text);
        let form = match p["mode"].as_str() {
            Some("url") => url.is_some().then(|| (vec![], vec![])),
            Some("form") => form_fields(&json!({"requested_schema": p["requestedSchema"]})),
            _ => None,
        };
        let cancelled = |s: &Self, why: &str| {
            tracing::warn!(session_id = %s.session_id, %server, "MCP server's request {why}; cancelled");
            (
                Some(json!({"action": "cancel"})),
                vec![s.system(
                    ELICITATION_UNSUPPORTED,
                    format!(
                        "The MCP server {server} asked for input {why}; its request was cancelled."
                    ),
                )],
            )
        };
        let Some((questions, fields)) = form else {
            return cancelled(self, "that hqc cannot show");
        };
        let request_id = Uuid::now_v7().to_string();
        let (thread, subagent) = self.requester(p).unzip();
        let kind = EventKind::ClarifyRequest {
            request_id: request_id.clone(),
            questions,
            server: Some(server.clone()),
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
            url,
            subagent,
        };
        if serde_json::to_vec(&kind).map_or(0, |v| v.len()) > ELICITATION_LIMIT {
            return cancelled(self, "too large for hqc to show");
        }
        let ev = self.event(kind);
        self.asked.insert(
            request_id,
            Asked {
                rpc_id,
                kind: AskedKind::Elicitation { fields, link },
                thread,
            },
        );
        (None, vec![ev])
    }

    /// Codex asks to approve a call of `server`'s tool (SPEC §8.6), as `mcp__<server>__<tool>`
    /// to the worker's rules: a deny rule → `decline` and a `system policy_denied` line; `hqc`,
    /// a turn in `auto` or `allow_all` (any server), an allow rule of `[permissions]` or the folder's →
    /// `accept`; else a card whose answer goes back as the elicitation's action.
    fn mcp_tool_approval(
        &mut self,
        rpc_id: Value,
        server: &str,
        p: &Value,
    ) -> (Option<Value>, Vec<AdapterEvent>) {
        let meta = &p["_meta"];
        let tool_name = meta["tool_name"].as_str().unwrap_or("");
        let tool = format!("mcp__{server}__{tool_name}");
        let input = json!({});
        if let Some(rule) = self.policy.denied_by(&tool, &input) {
            let ev = self.system(
                POLICY_DENIED,
                format!("Denied by the worker's rule {rule}: {tool}"),
            );
            return (Some(json!({"action": "decline"})), vec![ev]);
        }
        let allowed = server == HQC_SERVER
            || self.turn_mode() != PermissionMode::Ask
            || self.policy.allowed_by(&tool, &input).is_some()
            || self.folder_rules.as_ref().is_some_and(|f| {
                self.policy
                    .folder_allows(f, &self.workspace, &tool, &input)
                    .is_some()
            });
        if allowed {
            return (Some(json!({"action": "accept", "content": {}})), vec![]);
        }
        let persist = &meta["persist"];
        let for_session = persist == "session"
            || persist
                .as_array()
                .is_some_and(|a| a.iter().any(|v| v == "session"));
        let opt = |id: &str, label: &str, canonical| ApprovalOption {
            id: id.into(),
            label: label.into(),
            canonical,
            grant: None,
        };
        let mut options = vec![opt("accept", "Allow", ApprovalCanonical::Once)];
        if for_session {
            options.push(opt(
                "acceptForSession",
                "Allow for this session",
                ApprovalCanonical::Session,
            ));
        }
        options.push(opt("decline", "Deny", ApprovalCanonical::Deny));
        let params = &meta["tool_params"];
        let request_id = Uuid::now_v7().to_string();
        let (thread, subagent) = self.requester(p).unzip();
        let ev = self.event(EventKind::ApprovalRequest {
            request_id: request_id.clone(),
            call_id: None,
            tool,
            description: preview(
                p["message"].as_str().unwrap_or("Run an MCP tool"),
                PREVIEW_LIMIT,
            ),
            args_preview: (!params.is_null()).then(|| preview(&params.to_string(), PREVIEW_LIMIT)),
            options,
            expires_at: None,
            policy_hint: None,
            rule_suggestions: None,
            secret: None,
            reason: None,
            display_name: None,
            human_only: false,
            subagent,
            approver_mode: false,
            ask_rule: false,
            safety_check: false,
            approver: None,
            handover: None,
        });
        self.asked.insert(
            request_id,
            Asked {
                rpc_id,
                kind: AskedKind::McpApproval,
                thread,
            },
        );
        (None, vec![ev])
    }
}

/// The answer to an MCP server's form or link: `accept` with the answers typed by its schema
/// (a link's without `content`), `decline`, or, for empty `answers` without `action` (the hub
/// cancelled the card), `cancel` — as the Claude Code adapter answers one.
fn elicitation_answer(
    fields: &Fields,
    link: bool,
    answers: &BTreeMap<String, ClarifyAnswer>,
    action: Option<ClarifyAction>,
) -> Value {
    let accept = match action {
        Some(ClarifyAction::Accept) => true,
        None => !answers.is_empty(),
        Some(_) => false,
    };
    match action {
        Some(ClarifyAction::Decline) => json!({"action": "decline"}),
        _ if accept && link => json!({"action": "accept"}),
        _ if accept => json!({"action": "accept", "content": content(fields, answers)}),
        _ => json!({"action": "cancel"}),
    }
}

/// A file change's arguments, as the feed and the request card read an Edit's: the first changed
/// file as `file_path`, every one in `paths` when there are several.
fn change_args(changes: &Value) -> Value {
    let paths: Vec<&str> = changes
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter_map(|c| c["path"].as_str())
        .collect();
    let mut args = json!({ "file_path": paths.first().copied().unwrap_or("") });
    if paths.len() > 1 {
        args["paths"] = json!(paths);
    }
    args
}

/// A file change's diffs as text, each file's under a line naming what it does to the file:
/// `Add <path>`, `Delete <path>`, `Update <path>`, `Update <path>, moved to <move_path>`.
fn change_diffs(changes: &Value) -> String {
    changes
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .map(|c| {
            let path = c["path"].as_str().unwrap_or("");
            let kind = &c["kind"];
            let head = match kind["type"].as_str() {
                Some("add") => format!("Add {path}"),
                Some("delete") => format!("Delete {path}"),
                Some("update") => match kind["move_path"].as_str().filter(|m| !m.is_empty()) {
                    Some(to) => format!("Update {path}, moved to {to}"),
                    None => format!("Update {path}"),
                },
                _ => path.to_string(),
            };
            format!("{head}\n{}", c["diff"].as_str().unwrap_or(""))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// A finished `webSearch` item's arguments, as the feed reads a call's (SPEC §8.6): an opened
/// page's `url`; a search's `query`, with its `queries` when there are several; else the item's
/// `query`, which for a find in a page is Codex's own "'<pattern>' in <url>".
fn web_search_args(item: &Value) -> Value {
    let a = &item["action"];
    let filled = |v: &Value| v.as_str().filter(|s| !s.is_empty()).map(str::to_owned);
    let query = filled(&item["query"]);
    match a["type"].as_str() {
        Some("openPage") => match filled(&a["url"]).or(query) {
            Some(url) => json!({ "url": url }),
            None => json!({}),
        },
        Some("search") => {
            let queries: Vec<&str> = a["queries"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default()
                .iter()
                .filter_map(Value::as_str)
                .collect();
            let mut v = json!({ "query": filled(&a["query"]).or(query).unwrap_or_default() });
            if queries.len() > 1 {
                v["queries"] = json!(queries);
            }
            v
        }
        _ => match query {
            Some(q) => json!({ "query": q }),
            None => json!({}),
        },
    }
}

/// A finished `webSearch` item's result: how many results, then each as "title — url" (a title
/// or a URL alone when it has only that), a title on one line; "No results" without any.
fn web_search_results(results: &Value) -> String {
    let list = results.as_array().map(Vec::as_slice).unwrap_or_default();
    if list.is_empty() {
        return "No results".into();
    }
    let mut out = format!(
        "{} result{}",
        list.len(),
        if list.len() == 1 { "" } else { "s" }
    );
    for r in list {
        let title = r["title"]
            .as_str()
            .map(|t| t.split_whitespace().collect::<Vec<_>>().join(" "))
            .filter(|t| !t.is_empty());
        let url = r["url"].as_str().filter(|u| !u.is_empty());
        let line = match (title, url) {
            (Some(t), Some(u)) => format!("{t} — {u}"),
            (Some(t), None) => t,
            (None, Some(u)) => u.to_string(),
            (None, None) => continue,
        };
        out.push('\n');
        out.push_str(&line);
    }
    out
}

/// A request Codex retries, from its `error`: "Reconnecting... 2/5" (its own text) and the HTTP
/// status of the stream that broke; `None` without the count.
fn codex_retry(error: &Value) -> Option<ApiRetry> {
    let (attempt, max) = error["message"]
        .as_str()?
        .split_whitespace()
        .next_back()?
        .split_once('/')?;
    Some(ApiRetry {
        attempt: attempt.parse().ok()?,
        max_retries: max.parse().ok()?,
        retry_delay_ms: 0,
        error_status: error["codexErrorInfo"]["responseStreamDisconnected"]["httpStatusCode"]
            .as_u64()
            .and_then(|s| u16::try_from(s).ok()),
        resets_at: None,
    })
}

/// Codex's limits before it reported any.
fn no_limits() -> Limits {
    Limits {
        runtime: Some(Runtime::Codex),
        five_hour: None,
        seven_day: None,
        status: None,
        rate_limit_type: None,
        resets_at: None,
    }
}

struct SessionHandler {
    shared: Arc<Mutex<Shared>>,
    rpc: Arc<Rpc>,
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
        self.shared.lock().unwrap().child_turn(&params);
        match method {
            "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" => {
                let (answer, events) =
                    self.shared
                        .lock()
                        .unwrap()
                        .approval(id.clone(), method, &params);
                self.send(events).await;
                if let Some(a) = answer {
                    rpc.respond(id, a).await;
                }
            }
            "item/tool/requestUserInput" => {
                let events = self.shared.lock().unwrap().user_input(id, &params);
                self.send(events).await;
            }
            "mcpServer/elicitation/request" => {
                let (answer, events) = self.shared.lock().unwrap().elicitation(id.clone(), &params);
                self.send(events).await;
                if let Some(a) = answer {
                    rpc.respond(id, a).await;
                }
            }
            _ => {
                rpc.respond_error(id, METHOD_NOT_FOUND, "not supported by this client")
                    .await
            }
        }
    }

    async fn notification(&self, method: &str, params: Value) {
        let (events, read_limits) = {
            let mut s = self.shared.lock().unwrap();
            let events = s.notification(method, &params);
            (events, std::mem::take(&mut s.read_limits))
        };
        self.send(events).await;
        if read_limits {
            // Its answer comes through this reader: it is awaited apart.
            let (rpc, shared) = (self.rpc.clone(), self.shared.clone());
            tokio::spawn(async move {
                match rpc.request("account/rateLimits/read", Value::Null).await {
                    Ok(r) => {
                        let (limits, sink) = {
                            let mut s = shared.lock().unwrap();
                            (s.read_rate_limits(&r), s.events.clone())
                        };
                        let _ = sink.send(AdapterEvent::Limits(limits)).await;
                    }
                    Err(e) => tracing::info!("account/rateLimits/read: {e}"),
                }
            });
        }
    }
}

struct Run {
    rpc: Arc<Rpc>,
    shared: Arc<Mutex<Shared>>,
    pid: Option<u32>,
    signal: Arc<SignalFn>,
    killing: Arc<AtomicBool>,
    exited: Arc<tokio::sync::Notify>,
    gone: Arc<AtomicBool>,
    _ssh_agent: Option<crate::ssh::SshAgent>,
    reader: tokio::task::JoinHandle<()>,
}

pub struct CodexAdapter {
    session_id: Uuid,
    opts: Arc<CodexOptions>,
    spawner: Arc<dyn Spawner>,
    events: EventSink,
    run: Option<Run>,
}

impl CodexAdapter {
    async fn launch(&mut self, spec: &StartSpec) -> anyhow::Result<()> {
        // A process that exited by itself leaves nothing to reuse: a new one is started.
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
        let codex = self.opts.codex.clone().context("codex is not configured")?;
        spec.recheck_workdir()?;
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
        let mut env = spec.environment.process_env();
        // For hqc's MCP servers (`env_vars` of their config); Codex's shell environment policy
        // keeps it from the model's commands (its default excludes `*TOKEN*`, and the thread's
        // config excludes `HQC_*` too).
        env.retain(|(k, _)| k != crate::mcp::TOKEN_ENV);
        env.push((
            crate::mcp::TOKEN_ENV.into(),
            spec.session_token.expose().to_string(),
        ));
        if let Some(a) = &ssh_agent {
            env.push((
                crate::ssh::SSH_AUTH_SOCK.into(),
                a.socket().display().to_string(),
            ));
        }
        let cmd = CommandSpec {
            program: codex.command.clone(),
            args: vec!["app-server".into()],
            cwd: spec.workdir.clone(),
            env,
        };
        let spawned = self
            .spawner
            .spawn(&cmd)
            .with_context(|| format!("spawning {}", cmd.program.display()))?;
        tracing::info!(session_id = %self.session_id, cwd = %spec.workdir.display(), environment = %spec.environment.name, mode = spec.permission_mode.as_str(), "Codex App Server started");
        let rpc = Rpc::new(spawned.stdin, false);
        let shared = Arc::new(Mutex::new(Shared {
            session_id: self.session_id,
            events: self.events.clone(),
            policy: Policy::new(&spec.environment.permissions),
            folder_rules: spec.folder_rules.clone(),
            workspace: spec.workspace.clone(),
            workdir: spec.workdir.clone(),
            thread: None,
            turn: None,
            asked: BTreeMap::new(),
            usage: Value::Null,
            counted: None,
            mode: spec.permission_mode,
            sent_mode: None,
            model: spec.model.clone(),
            sent_model: None,
            thread_model: None,
            activity: None,
            compaction: None,
            limits: no_limits(),
            read_limits: false,
            children: Vec::new(),
            children_spent: BTreeMap::new(),
            changes: HashMap::new(),
        }));
        let reader = tokio::spawn(read_loop(
            spawned.stdout,
            rpc.clone(),
            Arc::new(SessionHandler {
                shared: shared.clone(),
                rpc: rpc.clone(),
            }),
        ));
        if let Some(stderr) = spawned.stderr {
            let sid = self.session_id;
            tokio::spawn(async move {
                let mut lines = BufReader::new(stderr).lines();
                while let Ok(Some(l)) = lines.next_line().await {
                    tracing::debug!(session_id = %sid, "codex stderr: {}", preview(&l, 500));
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
                let cancels = shared
                    .lock()
                    .unwrap()
                    .cancel_asked(CancelReason::Stopped, |_| true)
                    .1;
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
        self.run = Some(Run {
            rpc,
            shared,
            pid: spawned.pid,
            signal,
            killing,
            exited,
            gone,
            _ssh_agent: ssh_agent,
            reader,
        });
        match tokio::time::timeout(self.opts.setup_timeout, self.setup(spec)).await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(e)) => {
                let _ = self.kill().await;
                Err(e)
            }
            Err(_) => {
                let _ = self.kill().await;
                bail!(
                    "Codex did not set the session up in {} s",
                    self.opts.setup_timeout.as_secs()
                )
            }
        }
    }

    async fn setup(&mut self, spec: &StartSpec) -> anyhow::Result<()> {
        let run = self.run.as_ref().expect("launched");
        let (rpc, shared) = (run.rpc.clone(), run.shared.clone());
        let e = |e: RpcError| anyhow::anyhow!("{e}");
        rpc.request("initialize", initialize_params())
            .await
            .map_err(e)?;
        rpc.notify("initialized", json!({})).await.map_err(e)?;
        let account = rpc.request("account/read", json!({})).await.map_err(e)?;
        if !signed_in(&account) {
            let ev = shared.lock().unwrap().signed_out();
            let _ = self.events.send(ev).await;
            bail!("Codex is not signed in on this machine");
        }
        let mode = spec.permission_mode;
        let ModePolicy {
            approval,
            sandbox,
            reviewer,
            ..
        } = policy_of(mode);
        let policy = Policy::new(&spec.environment.permissions);
        let config = json!({
            "mcp_servers": mcp_servers(self.opts.mcp.as_ref(), spec, &policy),
            "shell_environment_policy": {"exclude": ["HQC_*"]},
        });
        let cwd = spec.workdir.display().to_string();
        // The session's system prompt (an agent's role in a room): Codex's developer
        // instructions, given on every start as Claude Code's `--append-system-prompt` is.
        let role = spec
            .system_prompt
            .as_deref()
            .filter(|p| !p.trim().is_empty());
        let mut thread = None;
        let mut thread_model = None;
        let model_of = |v: &Value| v["model"].as_str().map(str::to_owned);
        if let Some(id) = &spec.runtime_session_id {
            let mut params = json!({"threadId": id, "cwd": cwd, "approvalPolicy": approval,
                "approvalsReviewer": reviewer, "sandbox": sandbox, "config": config,
                "excludeTurns": true});
            if let Some(m) = &spec.model {
                params["model"] = json!(m);
            }
            if let Some(r) = role {
                params["developerInstructions"] = json!(r);
            }
            match rpc.request("thread/resume", params).await {
                Ok(v) => {
                    thread = v["thread"]["id"].as_str().map(str::to_owned);
                    thread_model = model_of(&v);
                }
                Err(err) => {
                    tracing::warn!(session_id = %self.session_id, "Codex could not resume thread {id}: {err}");
                }
            }
            if thread.as_deref() != Some(id.as_str()) {
                thread = None;
                let ev = shared.lock().unwrap().system(
                    CONVERSATION_LOST,
                    "Codex could not continue the earlier conversation: it starts a new one".into(),
                );
                let _ = self.events.send(ev).await;
            }
        }
        let thread = match thread {
            Some(t) => t,
            None => {
                let mut params = json!({"cwd": cwd, "approvalPolicy": approval,
                    "approvalsReviewer": reviewer, "sandbox": sandbox, "config": config});
                if let Some(m) = &spec.model {
                    params["model"] = json!(m);
                }
                if let Some(r) = role {
                    params["developerInstructions"] = json!(r);
                }
                let v = rpc.request("thread/start", params).await.map_err(e)?;
                let id = v["thread"]["id"]
                    .as_str()
                    .context("thread/start answered without a thread id")?
                    .to_string();
                thread_model = model_of(&v);
                let _ = self
                    .events
                    .send(AdapterEvent::RuntimeSessionId(id.clone()))
                    .await;
                id
            }
        };
        {
            let mut s = shared.lock().unwrap();
            s.thread = Some(thread);
            // The thread runs in this mode and model from its start.
            s.sent_mode = Some(mode);
            s.sent_model = spec.model.clone();
            s.thread_model = thread_model;
        }
        let _ = self.events.send(AdapterEvent::PermissionMode(mode)).await;
        Ok(())
    }

    /// A request that must be answered soon: no answer in time means a wedged process, which
    /// is ended (T3 Code's lesson); the session starts again on its next input.
    async fn timed(&mut self, method: &str, params: Value) -> Result<Value, RpcError> {
        let run = self.run.as_ref().ok_or_else(RpcError::closed)?;
        match tokio::time::timeout(self.opts.answer_timeout, run.rpc.request(method, params)).await
        {
            Ok(r) => r,
            Err(_) => {
                tracing::warn!(session_id = %self.session_id, method, "Codex did not answer: ending the process");
                let (signal, kill_grace) = (run.signal.clone(), self.opts.kill_grace);
                let _ = signal(Sig::Terminate);
                tokio::spawn(async move {
                    tokio::time::sleep(kill_grace).await;
                    let _ = signal(Sig::Kill);
                });
                Err(RpcError::closed())
            }
        }
    }
}

/// hqc's MCP servers as Codex's `mcp_servers` config: the launchers of §8.1, with the worker's
/// rules on their tools (SPEC §8.6): a server its deny rules name as a whole is left out, the
/// tools they name are `disabled_tools`; `hqc` and a server its allow rules name as a whole run
/// their tools without approval (`default_tools_approval_mode: approve`), as do the tools they
/// name (`tools.<tool>.approval_mode`).
fn mcp_servers(mcp: Option<&McpLaunch>, spec: &StartSpec, policy: &Policy) -> Value {
    let Some(mcp) = mcp else {
        return json!({});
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
    let mut out = serde_json::Map::new();
    if let Some(servers) = config["mcpServers"].as_object() {
        for (name, s) in servers {
            let rules = policy.mcp_server_rules(name);
            if rules.deny.contains(&None) {
                continue;
            }
            let mut server = json!({
                "command": s["command"],
                "args": s["args"],
                // The token comes from the App Server's own environment by name: the
                // thread's config, which Codex may keep, carries no secret (SPEC §8.6).
                "env_vars": [crate::mcp::TOKEN_ENV],
            });
            let denied: Vec<&String> = rules.deny.iter().flatten().collect();
            if !denied.is_empty() {
                server["disabled_tools"] = json!(denied);
            }
            if name == HQC_SERVER || rules.allow.contains(&None) {
                server["default_tools_approval_mode"] = json!("approve");
            }
            // hqc's calls that wait for another session or the owner (`hqc_ask`, `hqc_move`,
            // `hqc_secret`…) are ended by the hub or the answer (SPEC §7.1); Codex's own limit,
            // 300 s, would cut them first.
            if name == HQC_SERVER {
                server["tool_timeout_sec"] = json!(super::claude_code::HQC_CALL_TIMEOUT_MS / 1000);
            }
            // The hub gave this session its API (SPEC 0.314): the `hqc` server lists `hqc_api`.
            // Not a secret, so it may sit in the thread's config.
            if name == HQC_SERVER && spec.agent_api {
                server["env"] = json!({ crate::mcp::AGENT_API_ENV: "1" });
            }
            for tool in rules.allow.iter().flatten() {
                server["tools"][tool] = json!({"approval_mode": "approve"});
            }
            out.insert(name.clone(), server);
        }
    }
    Value::Object(out)
}

#[async_trait]
impl Adapter for CodexAdapter {
    async fn start(&mut self, spec: &StartSpec) -> anyhow::Result<()> {
        self.launch(spec).await
    }

    async fn resume(&mut self, spec: &StartSpec) -> anyhow::Result<()> {
        self.launch(spec).await
    }

    async fn input(&mut self, input: &SessionInput) -> anyhow::Result<()> {
        let run = self.run.as_ref().context("no Codex process")?;
        let params = {
            let mut s = run.shared.lock().unwrap();
            let thread = s.thread.clone().context("no thread")?;
            let mut params = json!({"threadId": thread,
                "input": [{"type": "text", "text": input.text, "text_elements": []}]});
            // Only what changed: a sandbox policy sent on every turn would reset the user's
            // network access (T3 Code's lesson).
            // Recorded as sent only once Codex took the turn (below): a refused `turn/start`
            // leaves the next one to send them again.
            if s.sent_mode != Some(s.mode) {
                let m = policy_of(s.mode);
                params["approvalPolicy"] = json!(m.approval);
                params["approvalsReviewer"] = json!(m.reviewer);
                params["sandboxPolicy"] = m.sandbox_policy;
            }
            if s.model.is_some() && s.model != s.sent_model {
                params["model"] = json!(s.model);
            }
            let sending = (s.mode, s.model.clone());
            s.turn = Some(Turn {
                mode: s.mode,
                input: input.event_id,
                id: None,
                text: String::new(),
                thinking: String::new(),
                thinking_since: None,
                tools: HashMap::new(),
                model: None,
                spent: TokenCounts::default(),
            });
            (params, sending)
        };
        let (params, sending) = params;
        let rx = match run.rpc.send("turn/start", params).await {
            Ok(rx) => rx,
            Err(e) => {
                let mut s = run.shared.lock().unwrap();
                s.turn = None;
                s.sent_mode = None;
                s.sent_model = None;
                bail!("turn/start: {e}");
            }
        };
        let _ = self
            .events
            .send(AdapterEvent::InputAccepted {
                event_id: input.event_id,
                joined: false,
            })
            .await;
        let (shared, events, gone) = (run.shared.clone(), self.events.clone(), run.gone.clone());
        tokio::spawn(async move {
            match rx.await.unwrap_or_else(|_| Err(RpcError::closed())) {
                Ok(v) => {
                    let mut s = shared.lock().unwrap();
                    s.sent_mode = Some(sending.0);
                    if sending.1.is_some() {
                        s.sent_model = sending.1;
                    }
                    if let (Some(t), Some(id)) = (s.turn.as_mut(), v["turn"]["id"].as_str()) {
                        t.id.get_or_insert_with(|| id.to_string());
                    }
                }
                Err(_) if gone.load(Ordering::SeqCst) => {}
                Err(e) => {
                    // Refused: the turn ends here, and the next one sends its mode again.
                    let out = {
                        let mut s = shared.lock().unwrap();
                        s.sent_mode = None;
                        s.sent_model = None;
                        let fail = json!({"status": "failed", "error": {"message": e.message}});
                        s.end_turn(&fail)
                    };
                    for ev in out {
                        let _ = events.send(ev).await;
                    }
                }
            }
        });
        Ok(())
    }

    fn can_inject(&self) -> bool {
        self.run.as_ref().is_some_and(|r| {
            let s = r.shared.lock().unwrap();
            s.asked.is_empty() && s.turn.as_ref().is_some_and(|t| t.id.is_some())
        })
    }

    async fn inject_with(
        &mut self,
        input: &SessionInput,
        _files: &[crate::inbox::InboxFile],
    ) -> anyhow::Result<bool> {
        let Some(run) = &self.run else {
            return Ok(false);
        };
        let (thread, turn) = {
            let s = run.shared.lock().unwrap();
            match (s.thread.clone(), s.turn.as_ref().and_then(|t| t.id.clone())) {
                (Some(th), Some(tu)) => (th, tu),
                _ => return Ok(false),
            }
        };
        let params = json!({"threadId": thread, "expectedTurnId": turn,
            "input": [{"type": "text", "text": input.text, "text_elements": []}]});
        match self.timed("turn/steer", params).await {
            Ok(_) => {
                let _ = self
                    .events
                    .send(AdapterEvent::InputAccepted {
                        event_id: input.event_id,
                        joined: true,
                    })
                    .await;
                Ok(true)
            }
            // The turn ended meanwhile, or Codex cannot take a steer now (a review, a
            // compaction): the input waits for the next turn.
            Err(e) if e != RpcError::closed() => {
                tracing::info!(session_id = %self.session_id, "steer not taken: {e}");
                Ok(false)
            }
            Err(e) => bail!("turn/steer: {e}"),
        }
    }

    async fn stop(&mut self) -> anyhow::Result<()> {
        let Some(run) = &self.run else {
            return Ok(());
        };
        let (thread, turn, stopped, answers, cancels) = {
            let mut s = run.shared.lock().unwrap();
            // A subagent's requests stay: Stop ends the session's turn.
            let (answers, cancels) = s.cancel_asked(CancelReason::Stopped, |a| a.thread.is_none());
            (
                s.thread.clone(),
                s.turn.as_ref().and_then(|t| t.id.clone()),
                s.turn.as_ref().map(|t| t.input),
                answers,
                cancels,
            )
        };
        for (id, a) in answers {
            run.rpc.respond(id, a).await;
        }
        for e in cancels {
            let _ = self.events.send(e).await;
        }
        if let (Some(thread), Some(turn)) = (thread, turn) {
            let _ = self
                .timed(
                    "turn/interrupt",
                    json!({"threadId": thread, "turnId": turn}),
                )
                .await;
        }
        if let Some(stopped) = stopped {
            if let Some(run) = &self.run {
                let (shared, signal, grace, kill_grace) = (
                    run.shared.clone(),
                    run.signal.clone(),
                    self.opts.stop_grace,
                    self.opts.kill_grace,
                );
                tokio::spawn(async move {
                    tokio::time::sleep(grace).await;
                    // Only the turn that was stopped: the turn after it (a mode switch's
                    // continuation) is the runtime's own.
                    if shared.lock().unwrap().turn.as_ref().map(|t| t.input) == Some(stopped) {
                        tracing::warn!("Codex did not end its turn after turn/interrupt: ended");
                        let _ = signal(Sig::Terminate);
                        tokio::time::sleep(kill_grace).await;
                        let _ = signal(Sig::Kill);
                    }
                });
            }
        }
        Ok(())
    }

    /// A subagent's ■ (SPEC §8.6): its open requests are answered `cancel`, as [`Self::stop`]
    /// answers the session's, then `turn/interrupt` of its turn; its `turn/completed`
    /// (`interrupted`) ends its row as stopped.
    async fn stop_task(&mut self, task_id: &str) -> anyhow::Result<()> {
        let Some(run) = &self.run else {
            return Ok(());
        };
        let (turn, answers, cancels) = {
            let mut s = run.shared.lock().unwrap();
            let Some(c) = s.children.iter().find(|c| c.thread == task_id && c.running) else {
                return Ok(());
            };
            let turn = c
                .turn
                .clone()
                .context("the subagent's turn is not known yet")?;
            let (answers, cancels) = s.cancel_asked(CancelReason::Stopped, |a| {
                a.thread.as_deref() == Some(task_id)
            });
            (turn, answers, cancels)
        };
        tracing::info!(session_id = %self.session_id, ?task_id, "stopping a subagent");
        for (id, a) in answers {
            run.rpc.respond(id, a).await;
        }
        for e in cancels {
            let _ = self.events.send(e).await;
        }
        self.timed(
            "turn/interrupt",
            json!({"threadId": task_id, "turnId": turn}),
        )
        .await
        .map_err(|e| anyhow::anyhow!("turn/interrupt: {e}"))?;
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
        run.rpc.close();
        Ok(())
    }

    fn pid(&self) -> Option<u32> {
        self.run.as_ref().and_then(|r| r.pid)
    }

    fn turn_keeps_mode(&self, mode: PermissionMode) -> bool {
        self.run.as_ref().is_some_and(|r| {
            let s = r.shared.lock().unwrap();
            s.turn.as_ref().is_some_and(|t| t.mode != mode)
        })
    }

    /// Codex takes a mode with the next `turn/start`; so does a switch between turns, which
    /// is then confirmed at once. During a turn the turn keeps its mode: an error, and the
    /// supervisor asks again before the next turn (SPEC §8.6).
    async fn set_permission_mode(&mut self, mode: PermissionMode) -> anyhow::Result<()> {
        let Some(run) = &self.run else {
            return Ok(());
        };
        {
            let mut s = run.shared.lock().unwrap();
            if s.turn.is_some() && s.sent_mode != Some(mode) {
                bail!("Codex changes its mode between turns");
            }
            s.mode = mode;
        }
        let _ = self.events.send(AdapterEvent::PermissionMode(mode)).await;
        Ok(())
    }

    async fn set_model(&mut self, model: &str) -> anyhow::Result<()> {
        if let Some(run) = &self.run {
            run.shared.lock().unwrap().model = Some(model.to_string());
        }
        Ok(())
    }

    async fn answer_approval(
        &mut self,
        request_id: &str,
        option_id: &str,
        _message: Option<&str>,
    ) -> anyhow::Result<()> {
        let run = self.run.as_ref().context("no Codex process")?;
        let asked = run.shared.lock().unwrap().asked.remove(request_id);
        let Some(asked) = asked else {
            return Ok(());
        };
        if let AskedKind::McpApproval = asked.kind {
            let answer = match option_id {
                "accept" => json!({"action": "accept", "content": {}}),
                "acceptForSession" => {
                    json!({"action": "accept", "content": {}, "_meta": {"persist": "session"}})
                }
                _ => json!({"action": "decline"}),
            };
            run.rpc.respond(asked.rpc_id, answer).await;
            return Ok(());
        }
        let decision = match option_id {
            "accept" | "acceptForSession" | "decline" | "cancel" => option_id,
            // Not one of Codex's (the hub's own deny).
            _ => "decline",
        };
        run.rpc
            .respond(asked.rpc_id, json!({"decision": decision}))
            .await;
        Ok(())
    }

    async fn answer_clarify(
        &mut self,
        request_id: &str,
        answers: &BTreeMap<String, ClarifyAnswer>,
        action: Option<ClarifyAction>,
    ) -> anyhow::Result<()> {
        let run = self.run.as_ref().context("no Codex process")?;
        let asked = run.shared.lock().unwrap().asked.remove(request_id);
        let Some(asked) = asked else {
            return Ok(());
        };
        if let AskedKind::Elicitation { fields, link } = &asked.kind {
            run.rpc
                .respond(
                    asked.rpc_id,
                    elicitation_answer(fields, *link, answers, action),
                )
                .await;
            return Ok(());
        }
        let map: serde_json::Map<String, Value> = match (&asked.kind, action) {
            // Codex has no way to decline its questions: the answer to each says so.
            (AskedKind::Input { questions }, Some(ClarifyAction::Decline)) => questions
                .iter()
                .map(|id| (id.clone(), json!({ "answers": [QUESTION_DECLINED] })))
                .collect(),
            _ => answers
                .iter()
                .map(|(k, a)| {
                    let list = match a {
                        ClarifyAnswer::One(s) => vec![s.clone()],
                        ClarifyAnswer::Many(v) => v.clone(),
                    };
                    (k.clone(), json!({ "answers": list }))
                })
                .collect(),
        };
        run.rpc
            .respond(asked.rpc_id, json!({ "answers": map }))
            .await;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
