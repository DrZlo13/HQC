//! Claude Code adapter (SPEC §8.1, docs/ITERATION-1.md T4): one `claude -p` process per
//! session in stream-json mode, mapped to SPEC §4 events by [`engine::Core`].
//!
//! - `start`/`resume` spawn the CLI in `<workspace>/<cwd>`. The flag follows the transcript,
//!   not the call: `--resume <uuid>` if `<config>/projects/<encoded cwd>/<uuid>.jsonl`
//!   exists (the worker restarted, or the process ran before), else `--session-id <uuid>`
//!   (a process that never got a prompt left no transcript to resume).
//! - Every process gets `control_request {subtype: initialize}` first
//!   ([`engine::Core::initialize`]).
//! - `stop` sends `control_request {subtype: interrupt}`; a CLI that does not answer it within
//!   [`ClaudeOptions::interrupt_answer`] while the turn runs is hung: the process group gets
//!   SIGTERM, and SIGKILL 5 s after that. A CLI that connects an MCP server reads nothing, so
//!   that time counts only once no `mcp_reconnect` may still keep it busy
//!   ([`engine::Core::reconnecting`]). If it answers but no `result` follows within
//!   [`ClaudeOptions::stop_grace`], the process group gets SIGINT; if the turn still runs
//!   another `stop_grace` later, SIGTERM, and SIGKILL 5 s after that, so a process stuck in a
//!   tool call is stopped with what it started.
//! - `kill` sends SIGTERM to the process group, SIGKILL after 5 s.
//! - `close` lets a process with nothing running (no turn, subagent or background task) exit
//!   by itself: its stdin is closed, and if it is still there after
//!   [`ClaudeOptions::exit_grace`], it is killed as above; one that works is killed as above at
//!   once. A CLI that exits so can report what it could not write to the transcript.
//! - A process that exits by itself is reported as [`AdapterEvent::Exited`].
//! - While it runs, its token rate is counted every 2 s ([`rate`]).

pub mod engine;
pub mod paths;
pub mod process;
pub mod rate;
pub mod rules;
pub mod scripted;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Claude Code's built-in cross-session tools: they find other local Claude sessions and
/// inject messages into them directly, so the hub never sees that input (SPEC §7 routes
/// agent-to-agent traffic through `hqc_send`/`hqc_ask` instead).
pub const NATIVE_MESSAGING_TOOLS: &[&str] = &["ListAgents", "SendMessage"];

/// `system.code` of a session that had a conversation but whose transcript is gone, so the
/// agent starts without it (SPEC §4, §8.1).
pub const TRANSCRIPT_MISSING: &str = "transcript_missing";
pub const TRANSCRIPT_MISSING_TEXT: &str = "The Claude Code transcript of this session is gone \
    (Claude Code deletes transcripts older than its cleanupPeriodDays setting, 30 days by \
    default): the agent continues without the earlier conversation";

/// `system.code` of a session whose provider's description this worker cannot run: a model
/// that is not a model name, a `base_url` that is not http(s) (SPEC §4, §8.1).
pub const PROVIDER_REFUSED: &str = "provider_refused";
/// `system.code` of a session that asked for the browser this worker does not give (SPEC 0.148).
pub const BROWSER_REFUSED: &str = "browser_refused";
/// The browser tools a session with the browser never gets (SPEC 0.148): they send files of
/// the machine to a web page.
pub const BROWSER_DISALLOWED: &[&str] = &[
    "mcp__claude-in-chrome__file_upload",
    "mcp__claude-in-chrome__upload_image",
];

use anyhow::Context;
use async_trait::async_trait;
use hqc_proto::event::{Author, ClarifyAction, ClarifyAnswer, EventKind};
use hqc_proto::frame::{ForkFrom, Runtime, SessionInput};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::watch;
use tokio::task::JoinHandle;
use uuid::Uuid;

use self::engine::{resurrected_cron_jobs, resurrected_tasks, Action, Core, CronJob};
use self::process::{CommandSpec, ExitInfo, OsSpawner, Sig, SignalFn, Spawner};
use super::{Adapter, AdapterEvent, AdapterFactory, EventSink};
use crate::config::{Config, StartSpec, DEFAULT_LONG_RUN_NOTE};
use crate::inbox::InboxFile;
use crate::mcp::Offer;
use crate::mirror::OwnRecords;
use crate::permissions::{PermissionMode, Policy};

/// A live process of transcript `uuid` in [`OwnRecords`]; ends with the monitor, even an
/// aborted one.
struct Live(Arc<OwnRecords>, Uuid, Option<u32>);

impl Live {
    fn new(own: Arc<OwnRecords>, uuid: Uuid, pid: Option<u32>) -> Self {
        own.begin(uuid, pid);
        Self(own, uuid, pid)
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        self.0.end(self.1, self.2);
    }
}

/// A transcript the live process wrote before its `/clear`, in [`OwnRecords`] up to its
/// length at the switch (`until`): the mirror may read what it wrote there last only after
/// the switch.
struct Earlier(Arc<OwnRecords>, Uuid);

impl Earlier {
    fn new(own: Arc<OwnRecords>, uuid: Uuid, until: u64) -> Self {
        own.begin_earlier(uuid, until);
        Self(own, uuid)
    }
}

impl Drop for Earlier {
    fn drop(&mut self) {
        self.0.end_earlier(self.1);
    }
}

/// The transcript folder of a process that cleared its conversation, marked in [`OwnRecords`]
/// until the process names the new transcript, the turn of `/clear` ends or the process does.
struct Clearing(Arc<OwnRecords>, PathBuf);

impl Clearing {
    fn new(own: Arc<OwnRecords>, folder: PathBuf) -> Self {
        own.mark_clearing(&folder);
        Self(own, folder)
    }
}

impl Drop for Clearing {
    fn drop(&mut self) {
        self.0.unmark_clearing(&self.1);
    }
}

pub(crate) const KILL_GRACE: Duration = Duration::from_secs(5);
/// How often a Stop looks for the CLI's answer to its `interrupt`.
const INTERRUPT_POLL: Duration = Duration::from_millis(100);
/// How long the output of an exited process is still read when its stdout stays open
/// (held by a grandchild).
const EXIT_DRAIN: Duration = Duration::from_secs(2);
const STDERR_TAIL: usize = 2048;

/// Settings files the CLI reads: the user's own and `.claude/settings.local.json` (where
/// `always` writes, SPEC §8.1), not the repository's `.claude/settings.json` or `CLAUDE.md`;
/// in an environment with `project_settings` (SPEC §14) those too,
/// [`PROJECT_SETTING_SOURCES`].
pub const SETTING_SOURCES: &str = "user,local";
pub const PROJECT_SETTING_SOURCES: &str = "user,project,local";

/// The variable that gives the 5.x models the task list tools (`task_tools`, SPEC §14).
const TASK_TOOLS_ENV: &str = "CLAUDE_CODE_ENABLE_TODO_TOOLS";

/// The variable that takes Claude Code's Artifact tool (pages on claude.ai) from every agent
/// the worker starts (SPEC 0.268): the agent shows pages and files to the user with
/// `hqc_attach` and `hqc_publish`, as the hqc chat expects.
const ARTIFACT_OFF_ENV: &str = "CLAUDE_CODE_DISABLE_ARTIFACT";

/// The variable that turns Claude Code's telemetry off, `1` in every `claude` the worker starts
/// (SPEC §8.1): [`child_env`] does not pass the worker's own.
pub const TELEMETRY_OFF_ENV: &str = "DISABLE_TELEMETRY";

/// The variable that has the input of a call come as the model writes it (SPEC §8.1). Without it
/// the API holds a field of the input back until it is whole, so of a long command nothing comes
/// for as long as it is written. Claude Code itself turns it on only at Anthropic's own address,
/// by a feature flag of its server, which it does not load without telemetry
/// ([`TELEMETRY_OFF_ENV`]). It adds a field to each tool of a request, which another endpoint may
/// refuse.
const INPUT_STREAMING_ENV: &str = "CLAUDE_CODE_ENABLE_FINE_GRAINED_TOOL_STREAMING";

/// The variable that has Claude Code wait out a limit instead of ending the turn (SPEC §8.1): a
/// request refused with 429 or 529 goes out again until it is answered, in a subagent too, when
/// the limit resets or `Retry-After` says (in 6 hours at the latest), without either after a pause
/// of at most 5 minutes; a request that failed another way is retried 300 times instead of 10.
/// Claude Code 2.1.186 or later.
const RETRY_WATCHDOG_ENV: &str = "CLAUDE_CODE_RETRY_WATCHDOG";

/// Variables of the worker's own environment besides every `ANTHROPIC_*` one that a session with
/// a provider does not get (SPEC §8.1): the CLI would send these credentials to the provider's
/// endpoint, which since 0.370 is any URL the hub names (the subscription's OAuth tokens, the
/// client certificate of a gateway with mutual TLS), or they would send the agent to another
/// cloud instead of the provider (Bedrock, Vertex, Foundry), or add a field the endpoint may
/// refuse ([`INPUT_STREAMING_ENV`]).
const PROVIDER_DROPS: &[&str] = &[
    "CLAUDE_CODE_OAUTH_TOKEN",
    "CLAUDE_CODE_OAUTH_REFRESH_TOKEN",
    "CLAUDE_CODE_CLIENT_CERT",
    "CLAUDE_CODE_CLIENT_KEY",
    "CLAUDE_CODE_CLIENT_KEY_PASSPHRASE",
    "CLAUDE_CODE_USE_BEDROCK",
    "CLAUDE_CODE_USE_VERTEX",
    "CLAUDE_CODE_USE_FOUNDRY",
    INPUT_STREAMING_ENV,
];

/// Takes the worker's own Anthropic credentials and settings out of the environment of a process
/// of a session on a model provider: the agent's, and the script of a live card's (SPEC 0.313).
/// Every `ANTHROPIC_*` goes (`ANTHROPIC_API_KEY`, a gateway's `ANTHROPIC_AUTH_TOKEN` and
/// `ANTHROPIC_CUSTOM_HEADERS`, its `ANTHROPIC_BASE_URL`): the agent's are the provider's own
/// ([`provider_env`]). In any case of the letters, which Windows does not tell apart.
pub fn drop_provider_credentials(env: &mut Vec<(String, String)>) {
    env.retain(|(k, _)| {
        let k = k.to_ascii_uppercase();
        !k.starts_with("ANTHROPIC_") && !PROVIDER_DROPS.contains(&k.as_str())
    });
}

/// The CLI's variables for a provider (SPEC §8.1, since 0.144), on top of the environment's:
/// the endpoint, its key (a placeholder when it needs none: the CLI then sends no OAuth token
/// of the subscription), and every model name the CLI uses — the main model, the aliases, the
/// small fast model, subagents — on the provider's one model, so that a server which swaps
/// models on one GPU is never asked for another.
pub fn provider_env(p: &crate::config::SessionProvider) -> Vec<(String, String)> {
    let key = p.api_key.as_ref().map_or("hqc", |k| k.expose()).to_string();
    let mut env = vec![
        ("ANTHROPIC_BASE_URL".to_string(), p.base_url.clone()),
        ("ANTHROPIC_AUTH_TOKEN".to_string(), key),
        (
            "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC".to_string(),
            "1".to_string(),
        ),
    ];
    for k in [
        "ANTHROPIC_MODEL",
        "ANTHROPIC_DEFAULT_OPUS_MODEL",
        "ANTHROPIC_DEFAULT_SONNET_MODEL",
        "ANTHROPIC_DEFAULT_HAIKU_MODEL",
        "ANTHROPIC_DEFAULT_FABLE_MODEL",
        "ANTHROPIC_SMALL_FAST_MODEL",
        "CLAUDE_CODE_SUBAGENT_MODEL",
    ] {
        env.push((k.to_string(), p.model.clone()));
    }
    if let Some(n) = p.context_tokens {
        env.push(("CLAUDE_CODE_MAX_CONTEXT_TOKENS".to_string(), n.to_string()));
    }
    env
}

/// The agent's environment: only these variables of the worker's (SPEC §8.1), never `HQC_*`
/// (the worker's token store, config) or other secrets the worker runs with. `SHELL` and
/// `LOGNAME` are what the CLI's Bash tool and the Keychain lookup need. Not the user's
/// `SSH_AUTH_SOCK` either (T44): a session gets the socket of its own ssh-agent, and only in
/// an environment with `ssh_keys`. The `env` of the session's environment comes on top (T43,
/// [`ClaudeCodeAdapter::command`]).
///
/// On Windows also what programs there cannot start or find their folders without (none of
/// them a secret). Windows compares names without case (`Path` is `PATH`): they come out in
/// capitals there, so that a variable set or dropped later by its name is this one, not a second
/// beside it.
pub fn child_env(vars: impl Iterator<Item = (String, String)>) -> Vec<(String, String)> {
    const NAMES: &[&str] = &[
        "PATH", "HOME", "USER", "LOGNAME", "SHELL", "LANG", "TERM", "TMPDIR",
    ];
    #[cfg(windows)]
    const WINDOWS_NAMES: &[&str] = &[
        "SYSTEMROOT",
        "WINDIR",
        "SYSTEMDRIVE",
        "COMSPEC",
        "PATHEXT",
        "USERPROFILE",
        "HOMEDRIVE",
        "HOMEPATH",
        "APPDATA",
        "LOCALAPPDATA",
        "PROGRAMDATA",
        "ALLUSERSPROFILE",
        "PUBLIC",
        "PROGRAMFILES",
        "PROGRAMFILES(X86)",
        "PROGRAMW6432",
        "COMMONPROGRAMFILES",
        "COMMONPROGRAMFILES(X86)",
        "COMMONPROGRAMW6432",
        "TEMP",
        "TMP",
        "USERNAME",
        "USERDOMAIN",
        "COMPUTERNAME",
        "OS",
        "PROCESSOR_ARCHITECTURE",
        "NUMBER_OF_PROCESSORS",
    ];
    const PREFIXES: &[&str] = &["LC_", "CLAUDE_", "ANTHROPIC_"];
    let kept = |k: &str| {
        #[cfg(windows)]
        if WINDOWS_NAMES.contains(&k) {
            return true;
        }
        !k.starts_with("HQC_") && (NAMES.contains(&k) || PREFIXES.iter().any(|p| k.starts_with(p)))
    };
    #[cfg(windows)]
    let vars = vars.map(|(k, v)| (k.to_ascii_uppercase(), v));
    let mut env: Vec<(String, String)> = vars.filter(|(k, _)| kept(k)).collect();
    env.sort();
    env
}

/// Puts `dir` first in the `PATH` of `env`, which is `dir` alone when it has none, so that the
/// worker's own commands (`hqc-card`, `hqc-mcp`) are found before same-named ones elsewhere in
/// `PATH`.
pub fn prepend_path(env: &mut Vec<(String, String)>, dir: &Path) -> anyhow::Result<()> {
    let path = match env
        .iter()
        .position(|(k, _)| crate::sys::same_var(k, "PATH"))
    {
        Some(i) => env.remove(i).1,
        None => String::new(),
    };
    let rest = (!path.is_empty()).then(|| std::env::split_paths(&path));
    let dirs = std::iter::once(dir.to_path_buf()).chain(rest.into_iter().flatten());
    let joined = std::env::join_paths(dirs).context("PATH")?;
    env.push(("PATH".into(), joined.to_string_lossy().into_owned()));
    Ok(())
}

/// What a session keeps of Claude Code's own cross-session messaging (SPEC §8.1): one value,
/// so `--disallowedTools` and `crossSessionInbound` cannot disagree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NativeMessaging {
    /// The default: [`NATIVE_MESSAGING_TOOLS`] disallowed.
    Off,
    /// `allow_subagent_messages`: only `ListAgents` disallowed, so an agent continues its own
    /// subagents with `SendMessage`, and
    /// `"crossSessionInbound": "refuse"` in `--settings`.
    Subagents,
    /// `allow_native_messaging`: nothing disallowed, no `crossSessionInbound`.
    On,
}

impl NativeMessaging {
    pub fn from_config(cfg: &Config) -> Self {
        if cfg.allow_native_messaging {
            Self::On
        } else if cfg.allow_subagent_messages {
            Self::Subagents
        } else {
            Self::Off
        }
    }

    /// What goes into `--disallowedTools` after the session's own rules.
    fn disallowed(self) -> &'static [&'static str] {
        match self {
            Self::Subagents => &["ListAgents"],
            Self::Off => NATIVE_MESSAGING_TOOLS,
            Self::On => &[],
        }
    }
}

#[derive(Debug, Clone)]
pub struct ClaudeOptions {
    /// `claude_bin` from the worker config; `claude` from `PATH` if unset.
    pub claude_bin: Option<PathBuf>,
    /// Claude Code's config dir (`$CLAUDE_CONFIG_DIR` or `~/.claude`), for transcripts.
    pub config_dir: Option<PathBuf>,
    /// The hqc MCP server the CLI starts for each session (SPEC §7.2); `None`: no
    /// `--mcp-config`, the agent has no hqc tools (tests).
    pub mcp: Option<McpLaunch>,
    /// `CLAUDE_CODE_ENTRYPOINT` for the child: `claude-vscode` makes the transcript show up in
    /// the VS Code extension's history; `None` leaves the CLI's own `sdk-cli`.
    pub entrypoint: Option<String>,
    /// Appended to the command line (tests: `--max-turns`).
    pub extra_args: Vec<String>,
    /// The CLI's "ask" mode, `default` or `manual` by version
    /// ([`crate::capabilities::claude_permission_mode`]). `--permission-mode` is always
    /// passed, so that a `defaultMode` from settings (`bypassPermissions`, `acceptEdits`)
    /// does not apply: this, `auto` for a session in auto or `bypassPermissions` for one in
    /// allow_all (T38).
    pub ask_mode: String,
    /// Claude Code's task list tools for every agent (`task_tools` in the worker config): the
    /// child gets `CLAUDE_CODE_ENABLE_TODO_TOOLS=1`; the owner's setting does the same for the
    /// agents of the sessions it starts for ([`StartSpec::task_tools`]).
    pub task_tools: bool,
    /// How often the agent is told that a background command or subagent of its own still runs
    /// (`long_run_note` in the worker config, SPEC §8.1); `None`: never.
    pub long_run_note: Option<Duration>,
    /// Scripts the agent starts may call the hub's MCP servers (`script_mcp` in the worker
    /// config, SPEC 0.321): the hqc MCP server's instructions say so, and the worker's `bin`
    /// folder with `hqc-mcp` is first in the agent's `PATH`.
    pub script_mcp: bool,
    /// Claude Code's own cross-session messaging, on top of `session.start.disallowed_tools`
    /// (`allow_native_messaging` and `allow_subagent_messages` in the worker config).
    pub native_messaging: NativeMessaging,
    /// Interrupt → SIGINT fallback delay, and SIGINT → SIGTERM.
    pub stop_grace: Duration,
    /// How long a CLI has to answer `interrupt` (the Claude app waits 1.5 s), while no
    /// `mcp_reconnect` keeps it busy; one that does not, while the turn runs, is ended.
    pub interrupt_answer: Duration,
    /// How long an unanswered `mcp_reconnect` may keep the CLI from reading
    /// ([`engine::MCP_RECONNECT_LIMIT`]).
    pub mcp_reconnect_limit: Duration,
    /// How long a CLI has to exit after its stdin is closed ([`Adapter::close`]).
    pub exit_grace: Duration,
    /// A process that dies this soon after spawning fails `start` instead of being
    /// reported as `Exited` (bad flags, unknown `--resume` id, not logged in).
    pub early_exit: Duration,
    /// Shared with the mirror: which transcripts a process of this worker writes now and
    /// which records it wrote (SPEC §9.3).
    pub own_records: Arc<OwnRecords>,
    /// The key store and the agents' sockets, for a session whose environment has
    /// `ssh_keys` (T44).
    pub ssh: crate::ssh::Store,
}

impl Default for ClaudeOptions {
    fn default() -> Self {
        Self {
            entrypoint: None,
            claude_bin: None,
            config_dir: paths::default_config_dir(),
            mcp: None,
            extra_args: vec![],
            ask_mode: "default".into(),
            task_tools: false,
            long_run_note: Some(DEFAULT_LONG_RUN_NOTE),
            script_mcp: false,
            native_messaging: NativeMessaging::Off,
            stop_grace: Duration::from_secs(10),
            interrupt_answer: Duration::from_secs(2),
            mcp_reconnect_limit: engine::MCP_RECONNECT_LIMIT,
            exit_grace: Duration::from_secs(5),
            early_exit: Duration::from_millis(500),
            own_records: Arc::default(),
            ssh: crate::ssh::Store::in_home(
                &crate::config::hqc_home().unwrap_or_else(|_| std::env::temp_dir().join("hqc")),
            ),
        }
    }
}

/// How the CLI starts the hqc MCP server (SPEC §7.2): `<program> mcp --socket <socket>`.
#[derive(Debug, Clone, PartialEq)]
pub struct McpLaunch {
    /// The worker's own binary.
    pub program: PathBuf,
    /// The daemon's socket ([`crate::mcp::socket_path`]).
    pub socket: PathBuf,
    /// The worker's `bin` folder, `<home>/bin`, where the links `hqc-card` and `hqc-mcp` are:
    /// the cards' scripts and (with `script_mcp`) the agent's `PATH` start with it, and the worker
    /// makes the links there. One value, so that the three cannot differ.
    pub bin_dir: PathBuf,
}

impl McpLaunch {
    /// The `--mcp-config` JSON: the server `hqc` with the session token in its own `env`.
    /// The token is thereby on the CLI's command line, which on macOS other users cannot
    /// read (T30, SPEC §7), and not in the CLI's environment, which the agent's Bash tool
    /// inherits. `offer`: what the server offers beyond the common tools, in the same `env`.
    /// `timeout`: the CLI's limit of a call to this server alone, [`HQC_CALL_TIMEOUT_MS`].
    ///
    /// `upstreams` (SPEC 0.235): the hub's remote MCP servers, each under its own name as a relay
    /// `<program> mcp --socket <socket> --upstream <name>` with the same token: the CLI names
    /// their tools `mcp__<name>__<tool>`, as with a direct connection, and the address and the
    /// server's token stay on the hub.
    ///
    /// `local` (iteration 9): the machine's MCP servers of the session's environment, each as
    /// the launcher `<program> mcp --socket <socket> --local <name>`, which gets the server's
    /// command, environment and headers from the daemon: none of their values is on the CLI's
    /// command line. A hub server of the same name is not in `upstreams` (the machine wins).
    pub fn config(
        &self,
        token: &crate::token::Secret,
        offer: Offer,
        upstreams: &[String],
        local: &[String],
    ) -> String {
        let mut env = serde_json::json!({ (crate::mcp::TOKEN_ENV): token.expose() });
        for name in offer.vars() {
            env[name] = "1".into();
        }
        let mut servers = serde_json::json!({
            "hqc": {
                "type": "stdio",
                "command": self.program,
                "args": ["mcp", "--socket", self.socket],
                "env": env,
                "timeout": HQC_CALL_TIMEOUT_MS,
            }
        });
        for name in upstreams {
            servers[name] = serde_json::json!({
                "type": "stdio",
                "command": self.program,
                "args": ["mcp", "--socket", self.socket, "--upstream", name],
                "env": { (crate::mcp::TOKEN_ENV): token.expose() },
            });
        }
        for name in local {
            servers[name] = serde_json::json!({
                "type": "stdio",
                "command": self.program,
                "args": ["mcp", "--socket", self.socket, "--local", name],
                "env": { (crate::mcp::TOKEN_ENV): token.expose() },
            });
        }
        serde_json::json!({ "mcpServers": servers }).to_string()
    }
}

/// How long the runtime waits for a call of hqc's own MCP server, in ms (SPEC §7.1): the longest
/// Claude Code takes, almost 25 days, so that a call that waits for the owner waits until they
/// answer, as a permission request does. The hub ends an `hqc_ask` itself at its `timeout_s`.
pub const HQC_CALL_TIMEOUT_MS: u64 = i32::MAX as u64;

/// `MCP_TOOL_TIMEOUT` for a session (SPEC §7.1), the limit of a call to its other MCP servers: a
/// minute more than `ask_timeout_s`, in ms.
fn mcp_tool_timeout_ms(ask_timeout_s: u32) -> u64 {
    (u64::from(ask_timeout_s) + 60) * 1000
}

/// Factory for [`ClaudeCodeAdapter`]s.
#[derive(Clone)]
pub struct ClaudeCodeAdapters {
    opts: Arc<ClaudeOptions>,
    spawner: Arc<dyn Spawner>,
}

impl ClaudeCodeAdapters {
    pub fn new(opts: ClaudeOptions, spawner: Arc<dyn Spawner>) -> Self {
        Self {
            opts: Arc::new(opts),
            spawner,
        }
    }

    /// Give every session the hqc MCP server (SPEC §7.2).
    pub fn with_mcp(mut self, mcp: McpLaunch) -> Self {
        Arc::make_mut(&mut self.opts).mcp = Some(mcp);
        self
    }

    /// The program of `--mcp-config` (iteration 9: the launchers of the local servers too).
    pub fn mcp_program(&self) -> Option<PathBuf> {
        self.opts.mcp.as_ref().map(|m| m.program.clone())
    }

    /// The worker's `bin` folder ([`McpLaunch::bin_dir`]).
    pub fn mcp_bin_dir(&self) -> Option<PathBuf> {
        self.opts.mcp.as_ref().map(|m| m.bin_dir.clone())
    }

    /// The registry of own transcript records, for the mirror.
    pub fn own_records(&self) -> Arc<OwnRecords> {
        self.opts.own_records.clone()
    }

    /// `ask_mode`: the CLI's "ask" mode ([`ClaudeOptions::ask_mode`]).
    pub fn from_config(cfg: &Config, ask_mode: String) -> Self {
        Self::new(
            ClaudeOptions {
                claude_bin: cfg.claude_bin.clone(),
                entrypoint: cfg.show_in_vscode.then(|| "claude-vscode".to_string()),
                ask_mode,
                ssh: cfg.ssh.clone(),
                task_tools: cfg.task_tools,
                long_run_note: cfg.long_run_note,
                script_mcp: cfg.script_mcp,
                native_messaging: NativeMessaging::from_config(cfg),
                ..ClaudeOptions::default()
            },
            Arc::new(OsSpawner),
        )
    }
}

impl AdapterFactory for ClaudeCodeAdapters {
    fn supports(&self, runtime: Runtime) -> bool {
        runtime == Runtime::ClaudeCode
    }

    fn create(&self, spec: &StartSpec, events: EventSink) -> Box<dyn Adapter> {
        Box::new(ClaudeCodeAdapter {
            session_id: spec.session_id,
            opts: self.opts.clone(),
            spawner: self.spawner.clone(),
            events,
            proc: None,
        })
    }
}

pub struct ClaudeCodeAdapter {
    session_id: Uuid,
    opts: Arc<ClaudeOptions>,
    spawner: Arc<dyn Spawner>,
    events: EventSink,
    proc: Option<Proc>,
}

/// One running CLI process.
struct Proc {
    core: Arc<Mutex<Core>>,
    io: Arc<Io>,
    killing: Arc<AtomicBool>,
    exited: watch::Receiver<Option<ExitInfo>>,
    /// Set once `start` has decided; until then the monitor does not report an exit.
    started: watch::Sender<bool>,
    monitor: JoinHandle<()>,
    /// The CLI's process (SPEC §7.2: the hqc MCP server must descend from it).
    pid: Option<u32>,
    /// Its secrets folder and ssh-agent (SPEC 0.147), held by the monitor until it exits.
    secrets: Option<std::sync::Weak<crate::secrets::ProcessSecrets>>,
}

struct Io {
    session_id: Uuid,
    /// `None` once closed ([`Io::close_stdin`]).
    stdin: tokio::sync::Mutex<Option<Pin<Box<dyn AsyncWrite + Send>>>>,
    events: EventSink,
    signal: SignalFn,
    /// The session's transcript, where the CLI writes `ai-title` (SPEC §8.1); another one
    /// after `/clear` ([`Io::moved_to`]).
    transcript: Mutex<Option<PathBuf>>,
    /// The last title reported by this process.
    title: Mutex<Option<String>>,
    /// The transcript's uuid and the registry its records go to (SPEC §9.3).
    runtime: Mutex<Uuid>,
    own: Arc<OwnRecords>,
    /// What has been read of the transcript for its goal records (SPEC 0.218).
    goals: tokio::sync::Mutex<rate::GoalTail>,
}

impl Io {
    async fn run(&self, actions: Vec<Action>) -> anyhow::Result<()> {
        for a in actions {
            match a {
                Action::Emit(ev @ AdapterEvent::TurnEnded { .. }) => {
                    if let Some(text) = self.read_transcript(None).await {
                        self.title_from(&text).await;
                        // Where the process works now (SPEC 0.267): a `cd` or `EnterWorktree`
                        // of the turn moved it.
                        if let Some(cwd) = hqc_claude_jsonl::last_cwd(&text) {
                            let _ = self.events.send(AdapterEvent::Cwd(cwd)).await;
                        }
                    }
                    let _ = self.events.send(ev).await;
                }
                // A person's title (`/rename`): the transcript gives the same one later.
                Action::Emit(AdapterEvent::Title(t)) => self.title_changed(t).await,
                Action::Emit(ev) => {
                    // The session task is gone only when the session is being torn down.
                    let _ = self.events.send(ev).await;
                }
                Action::Write(v) => {
                    let mut line = serde_json::to_vec(&v)?;
                    line.push(b'\n');
                    let mut guard = self.stdin.lock().await;
                    let w = guard.as_mut().context("claude stdin is closed")?;
                    w.write_all(&line)
                        .await
                        .context("writing to claude stdin")?;
                    w.flush().await.context("writing to claude stdin")?;
                }
            }
        }
        Ok(())
    }

    /// After a turn, and during the first turn of a new conversation until the process has a
    /// title ([`rate::meter`]): the transcript's title (its last `custom-title`, else its last
    /// `ai-title`), if there is one and it is new. The CLI writes `ai-title` after the first
    /// prompt; a missing file or title is not an error. `max`: a transcript larger than this
    /// many bytes is not read.
    async fn report_title(&self, max: Option<u64>) {
        if let Some(text) = self.read_transcript(max).await {
            self.title_from(&text).await;
        }
    }

    /// The transcript's text, unless it is missing or larger than `max` bytes.
    async fn read_transcript(&self, max: Option<u64>) -> Option<String> {
        let path = self.transcript()?;
        if let Some(max) = max {
            if tokio::fs::metadata(&path)
                .await
                .is_ok_and(|m| m.len() > max)
            {
                return None;
            }
        }
        match tokio::fs::read_to_string(&path).await {
            Ok(t) => Some(t),
            Err(e) => {
                tracing::debug!(session_id = %self.session_id, "no transcript for ai-title: {e}");
                None
            }
        }
    }

    /// [`Io::report_title`] of a transcript already read.
    async fn title_from(&self, text: &str) {
        let Some(title) = hqc_claude_jsonl::last_title(text) else {
            return;
        };
        self.title_changed(hqc_proto::replace_nul(&title).into_owned())
            .await;
    }

    /// [`AdapterEvent::Title`] unless `title` is the one last reported.
    async fn title_changed(&self, title: String) {
        {
            let mut last = lock(&self.title);
            if last.as_deref() == Some(title.as_str()) {
                return;
            }
            *last = Some(title.clone());
        }
        let _ = self.events.send(AdapterEvent::Title(title)).await;
    }

    fn transcript(&self) -> Option<PathBuf> {
        lock(&self.transcript).clone()
    }

    fn runtime(&self) -> Uuid {
        *lock(&self.runtime)
    }

    /// After `/clear` the CLI writes transcript `new` in the same folder (SPEC §8.1). The title
    /// sent before is forgotten here, not at `conversation_reset`: a tick between the two reads
    /// the old transcript and would store its title again.
    fn moved_to(&self, new: Uuid) {
        *lock(&self.title) = None;
        *lock(&self.runtime) = new;
        if let Some(p) = lock(&self.transcript).as_mut() {
            p.set_file_name(format!("{new}.jsonl"));
        }
    }

    fn signal(&self, s: Sig) {
        if let Err(e) = (self.signal)(s) {
            tracing::warn!(session_id = %self.session_id, ?s, "signalling claude failed: {e}");
        }
    }

    /// Closes the process's stdin: a CLI with nothing to do exits on its end.
    async fn close_stdin(&self) {
        *self.stdin.lock().await = None;
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// How the CLI is launched for a transcript (SPEC §8.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Launch {
    /// `--session-id`: a new conversation.
    New,
    /// `--resume`: the transcript exists.
    Resume,
    /// `--resume <fork_copy_path(uuid)> --fork-session --session-id <uuid> --resume-session-at
    /// <at>`: a new transcript with the source's records up to `at`.
    Fork { at: Uuid },
}

impl Launch {
    /// A new session's conversation, the one the CLI writes its `ai-title` for in the first
    /// turn: a fork's CLI takes the source's conversation as titled, and the hub keeps a fork's
    /// own title.
    pub fn new_conversation(&self) -> bool {
        matches!(self, Launch::New)
    }
}

/// The ids of the subagents a transcript names in the `toolUseResult.agentId` of its `user` and
/// `assistant` records, but not in the summary a compaction writes (`isCompactSummary`,
/// `isVisibleInTranscriptOnly`). An id that is not made of letters, digits, `_` and `-` is
/// left out: it becomes part of a file name.
fn referenced_agent_ids(transcript: &str) -> BTreeSet<String> {
    let mut ids = BTreeSet::new();
    for line in transcript.lines().filter(|l| l.contains("\"agentId\"")) {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        if !matches!(v["type"].as_str(), Some("user" | "assistant"))
            || v["isCompactSummary"] == true
            || v["isVisibleInTranscriptOnly"] == true
        {
            continue;
        }
        if let Some(id) = v["toolUseResult"]["agentId"].as_str().filter(|id| {
            !id.is_empty()
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        }) {
            ids.insert(id.to_owned());
        }
    }
    ids
}

/// Copies the transcript of each subagent in `ids` and its `.meta.json` from `from` to `to`
/// (0600, as the transcripts are); the `.jsonl` up to its last line break, since the CLI may be
/// writing a line of it. A file the source lacks is skipped, any other failure is logged: the
/// fork does not depend on it.
fn copy_subagent_transcripts(from: &Path, to: &Path, ids: &BTreeSet<String>) {
    if ids.is_empty() {
        return;
    }
    // 0700, as the CLI makes its own folders.
    let mut d = std::fs::DirBuilder::new();
    d.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut d, 0o700);
    if let Err(e) = d.create(to) {
        tracing::warn!("subagents folder {}: {e}", to.display());
        return;
    }
    for id in ids {
        for name in [format!("agent-{id}.jsonl"), format!("agent-{id}.meta.json")] {
            let mut bytes = match std::fs::read(from.join(&name)) {
                Ok(b) => b,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => {
                    tracing::warn!("subagent transcript {name}: {e}");
                    continue;
                }
            };
            if name.ends_with(".jsonl") {
                bytes.truncate(bytes.iter().rposition(|&b| b == b'\n').map_or(0, |n| n + 1));
            }
            let mut o = std::fs::OpenOptions::new();
            o.write(true).create(true).truncate(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
            if let Err(e) = o
                .open(to.join(&name))
                .and_then(|mut f| std::io::Write::write_all(&mut f, &bytes))
            {
                tracing::warn!("subagent transcript {name} copy: {e}");
            }
        }
    }
}

/// The copy of a fork's source transcript, cut right after the record the fork starts at
/// (SPEC §8.1). On `--resume` the CLI reads a transcript from its newest record back to the
/// last compaction, so a record before a later compaction of the source is not found (`No
/// message found with message.uuid`); in the copy that record is the newest. The name ends in
/// `.jsonl`, which makes `--resume` read it as a file; it is outside the Claude Code config
/// folder, so the mirror does not take it for a session.
fn fork_copy_path(uuid: &Uuid) -> PathBuf {
    std::env::temp_dir().join(format!("hqc-fork-{uuid}.jsonl"))
}

/// The end, past its newline, of the line of record `uuid` in transcript `text`.
fn line_end(text: &str, uuid: &Uuid) -> Option<usize> {
    let id = uuid.to_string();
    let mut end = 0;
    for line in text.split_inclusive('\n') {
        end += line.len();
        if line.contains(&id)
            && serde_json::from_str::<serde_json::Value>(line)
                .ok()
                .is_some_and(|r| r["uuid"] == id.as_str())
        {
            return Some(end);
        }
    }
    None
}

/// A file removed when this is dropped: the fork copy, which lives as long as the process that
/// read it.
struct RemoveOnDrop(PathBuf);

impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// The task list of resuming transcript `text`. A copy made by a fork has the source's records up
/// to the cut, keeping their uuids, and the CLI's list of the copy only the tasks made after the
/// fork: with `fork` set, only the records after the cut are replayed (the whole transcript when
/// the cut is not in it). `task_files`: the CLI has task files of the session
/// ([`paths::has_task_files`]), which the `TaskCreate` replay stands in for.
fn resumed_tasks(text: &str, fork: Option<&ForkFrom>, task_files: bool) -> Vec<engine::TaskEntry> {
    let after_cut = fork
        .and_then(|f| fork_point(text, &f.at_event_ids))
        .and_then(|(at, _)| line_end(text, &at));
    resurrected_tasks(&text[after_cut.unwrap_or(0)..], task_files)
}

/// Where a fork cuts transcript `text`: the record of the first of `at` (event ids, SPEC §3)
/// whose content block it holds, and the main-chain user/assistant records up to it, which the
/// fork copies; `None` when no event is in it.
pub fn fork_point(text: &str, at: &[Uuid]) -> Option<(Uuid, Vec<Uuid>)> {
    let (records, _) = hqc_claude_jsonl::parse_str(text);
    let mut main = Vec::new();
    let mut found = std::collections::HashMap::new();
    for r in &records {
        let (hqc_claude_jsonl::Record::User(m) | hqc_claude_jsonl::Record::Assistant(m)) = r else {
            continue;
        };
        if !m.is_main() {
            continue;
        }
        for i in 0..m.blocks().len().max(1) {
            found
                .entry(engine::record_event_id(&m.uuid, i))
                .or_insert(main.len());
        }
        main.push(m.uuid);
    }
    let i = at.iter().find_map(|e| found.get(e).copied())?;
    Some((main[i], main[..=i].to_vec()))
}

/// SPEC 0.336: `enabledPlugins` for a decider's `--settings`: every plugin a settings file the
/// CLI may load turns on (the user's in `config_dir`, a folder's `.claude/settings.json` and
/// `.claude/settings.local.json` in `folders`), turned off. An empty object would turn nothing
/// off: the CLI merges the sources key by key, and `--settings` wins only for the keys it names
/// (checked on 2.1.336). A file that cannot be read names none.
fn plugins_off(
    config_dir: Option<&std::path::Path>,
    folders: &[&std::path::Path],
) -> serde_json::Map<String, serde_json::Value> {
    let mut files: Vec<PathBuf> = config_dir
        .map(|d| d.join("settings.json"))
        .into_iter()
        .collect();
    for f in folders {
        for name in ["settings.json", "settings.local.json"] {
            files.push(f.join(".claude").join(name));
        }
    }
    let mut off = serde_json::Map::new();
    for f in files {
        let Ok(text) = std::fs::read_to_string(&f) else {
            continue;
        };
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else {
            continue;
        };
        if let Some(on) = v["enabledPlugins"].as_object() {
            for k in on.keys() {
                off.insert(k.clone(), false.into());
            }
        }
    }
    off
}

impl ClaudeCodeAdapter {
    /// The claude session uuid: `runtime_session_id` from the hub, or the hqc session id
    /// when the hub sent none.
    fn runtime_uuid(&self, spec: &StartSpec) -> anyhow::Result<(Uuid, bool)> {
        match &spec.runtime_session_id {
            Some(s) => Ok((
                s.parse()
                    .with_context(|| format!("runtime_session_id {s:?} is not a uuid"))?,
                false,
            )),
            None => Ok((spec.session_id, true)),
        }
    }

    /// The CLI command line (SPEC §8.1). Besides the protocol flags:
    /// - `--thinking-display summarized`, as the VS Code extension passes it: without it the
    ///   thinking blocks of newer models (opus 5.5 on 2.1.312) come with empty text;
    /// - `--setting-sources user,local` and `--permission-mode` (the ask mode, `auto` or
    ///   `bypassPermissions`, T38; with `[permissions] allow_all` also `--allow-dangerously-skip-permissions`, so that a switch to `allow_all` takes): a
    ///   repository's own `.claude/settings.json` (hooks, `defaultMode`) is not applied;
    ///   `local` stays for the rules `always` writes; `--setting-sources user,project,local`
    ///   when the environment has `project_settings` (the owner trusts every repository in
    ///   its folders, SPEC §14);
    /// - the allow/deny rules of the session's environment (`[permissions]` merged with the
    ///   environment's, T43) → `--settings`;
    /// - [`NATIVE_MESSAGING_TOOLS`] → `--disallowedTools`, by [`NativeMessaging`]: none with
    ///   `allow_native_messaging`; with `allow_subagent_messages` only `ListAgents` and
    ///   `"crossSessionInbound": "refuse"` in `--settings`;
    /// - `--strict-mcp-config` unless the environment has `allow_local_mcp` (the hqc server
    ///   is in `--mcp-config` either way); [`crate::config::Environment::process_env`];
    ///   `SSH_AUTH_SOCK` only as `ssh_agent`, the socket of the process's own ssh-agent (T44);
    ///   `HQC_SECRETS` only as `secrets`, the folder of the process's secrets (SPEC 0.147);
    ///   `CLAUDE_CODE_ENABLE_TODO_TOOLS=1` only with `task_tools` ([`ClaudeOptions::task_tools`],
    ///   SPEC 0.223) or the start's ([`StartSpec::task_tools`], SPEC 0.329);
    ///   `CLAUDE_CODE_DISABLE_ARTIFACT=1` always, over any value of the environment's own
    ///   ([`ARTIFACT_OFF_ENV`], SPEC 0.268), and so is `DISABLE_TELEMETRY=1`
    ///   ([`TELEMETRY_OFF_ENV`], SPEC 0.398);
    ///   `CLAUDE_CODE_ENABLE_FINE_GRAINED_TOOL_STREAMING=1` unless the worker's environment or
    ///   the session's sets it, never with a provider ([`INPUT_STREAMING_ENV`], SPEC 0.400);
    ///   `CLAUDE_CODE_RETRY_WATCHDOG=1` unless either sets it; for a `decider` `0` in the `env`
    ///   of `--settings` ([`RETRY_WATCHDOG_ENV`], SPEC 0.418);
    /// - the hub's skills and agents ([`StartSpec::skill_dir`], SPEC 0.245, 0.315) →
    ///   `--plugin-dir`, and `skillOverrides` off for the skills' names in `--settings`;
    /// - `disallowed_tools` → `--disallowedTools`, `system_prompt` →
    ///   `--append-system-prompt`. Nothing of `session.start` is silently dropped;
    /// - `decider` (an approver, SPEC 0.336): the decider's tools alone, whatever the mode:
    ///   `--tools ""` (none of the built-in set: no Read, Bash, Edit, Write, Agent,
    ///   ScheduleWakeup, CronCreate or any other; checked on 2.1.336), the hqc server alone
    ///   (`--strict-mcp-config` always, none of the hub's or the machine's servers) with every
    ///   hqc tool but [`hqc_proto::mcp::DECIDER_TOOLS`] in `--disallowedTools`, no Chrome, no
    ///   hub skills or agents, `--disable-slash-commands` and every plugin of the settings
    ///   files off ([`plugins_off`]); the engine reports the tools of `system init`
    ///   ([`AdapterEvent::Tools`]), which the supervisor checks.
    pub fn command(
        &self,
        spec: &StartSpec,
        uuid: &Uuid,
        launch: Launch,
        ssh_agent: Option<&std::path::Path>,
        secrets: Option<&std::path::Path>,
    ) -> CommandSpec {
        let mut args: Vec<String> = [
            "-p",
            "--output-format",
            "stream-json",
            "--input-format",
            "stream-json",
            "--include-partial-messages",
            "--replay-user-messages",
            "--permission-prompts",
            "host",
            "--permission-prompt-tool",
            "stdio",
            "--thinking-display",
            "summarized",
        ]
        .map(String::from)
        .into();
        let decider = spec.decider;
        if decider || !spec.environment.allow_local_mcp {
            args.push("--strict-mcp-config".into());
        }
        if let Some(m) = &self.opts.mcp {
            let config = if decider {
                m.config(&spec.session_token, Offer::default(), &[], &[])
            } else {
                m.config(
                    &spec.session_token,
                    Offer {
                        secret_tools: secrets.is_some(),
                        agent_api: spec.agent_api,
                        trigger: spec.trigger,
                        script_mcp: self.opts.script_mcp,
                    },
                    &spec.mcp_servers,
                    &spec
                        .local_mcp
                        .as_ref()
                        .map(|l| l.names())
                        .unwrap_or_default(),
                )
            };
            args.extend(["--mcp-config".into(), config]);
        }
        // SPEC 0.333: hqc's tools one by one, all but those the CLI's own check is to see
        // (`hqc_card`, `hqc_api`, `hqc_spawn`, `hqc_room`): in `auto` its classifier judges them as it does
        // Bash; in the ask mode the engine answers its prompt for them, since the hub asks.
        // An approver's are the decider's alone, and it has none of the built-in tools: a
        // request's text may ask it to read the owner's files into its answer to the asker.
        let allowed: Vec<String> = if decider {
            hqc_proto::mcp::DECIDER_TOOLS
                .iter()
                .map(|t| format!("mcp__hqc__{t}"))
                .collect()
        } else {
            hqc_proto::mcp::pre_allowed()
                .map(|t| format!("mcp__hqc__{t}"))
                .collect()
        };
        args.extend(["--allowedTools".into(), allowed.join(",")]);
        if decider {
            args.extend([
                "--tools".into(),
                String::new(),
                "--disable-slash-commands".into(),
            ]);
        }
        // SPEC 0.148: Chrome only for a session its owner gave it; never by the CLI's own
        // default (`/chrome`'s "enabled by default").
        args.push(
            if spec.browser && !decider {
                "--chrome"
            } else {
                "--no-chrome"
            }
            .into(),
        );
        let mut disallowed: Vec<String> = spec.disallowed_tools.clone();
        if decider {
            disallowed.extend(
                hqc_proto::mcp::TOOLS
                    .iter()
                    .map(|t| t.name)
                    .filter(|t| !hqc_proto::mcp::DECIDER_TOOLS.contains(t))
                    .map(|t| format!("mcp__hqc__{t}")),
            );
        }
        if spec.browser && !decider {
            for t in BROWSER_DISALLOWED {
                if !disallowed.iter().any(|d| d == t) {
                    disallowed.push(t.to_string());
                }
            }
        }
        for t in self.opts.native_messaging.disallowed() {
            if !disallowed.iter().any(|d| d == t) {
                disallowed.push(t.to_string());
            }
        }
        if !disallowed.is_empty() {
            // Variadic: the entries run up to the next flag.
            args.push("--disallowedTools".into());
            args.extend(disallowed);
        }
        let mut settings = spec.environment.permissions.settings();
        if decider {
            settings["enabledPlugins"] = plugins_off(
                self.opts.config_dir.as_deref(),
                &[&spec.workspace, &spec.workdir],
            )
            .into();
            // Its request goes to the owner after 5 minutes: a turn that waited for hours would
            // only hold the requests after it. Here it holds over the `env` of the settings files,
            // which the CLI puts over its environment.
            settings["env"] = serde_json::json!({ RETRY_WATCHDOG_ENV: "0" });
        }
        if self.opts.native_messaging == NativeMessaging::Subagents {
            settings["crossSessionInbound"] = "refuse".into();
        }
        // SPEC 0.245: the hub's skills as the plugin `hqc` (`hqc:<name>`); a same-named skill
        // of the machine or the repository is hidden, so `/<name>` finds the hub's copy. Its
        // agents (SPEC 0.315) are in the same plugin and need no override: the CLI has none for
        // agents, and an agent of the machine or the repository of the same name wins for the
        // bare name, while `hqc:<name>` is always the hub's.
        if let Some(dir) = spec.skill_dir.as_ref().filter(|_| !decider) {
            if !spec.skills.is_empty() {
                settings["skillOverrides"] = spec
                    .skills
                    .iter()
                    .map(|k| (k.name.clone(), serde_json::Value::from("off")))
                    .collect::<serde_json::Map<_, _>>()
                    .into();
            }
            if !spec.skills.is_empty() || !spec.agents.is_empty() {
                args.extend(["--plugin-dir".into(), dir.display().to_string()]);
            }
        }
        args.extend(["--settings".into(), settings.to_string()]);
        let sources = if spec.environment.project_settings {
            PROJECT_SETTING_SOURCES
        } else {
            SETTING_SOURCES
        };
        args.extend(["--setting-sources".into(), sources.into()]);
        args.extend([
            "--permission-mode".into(),
            match spec.permission_mode {
                PermissionMode::Ask => self.opts.ask_mode.clone(),
                PermissionMode::Auto => "auto".into(),
                PermissionMode::AllowAll => "bypassPermissions".into(),
            },
        ]);
        // Lets a running process be switched to `bypassPermissions` (the CLI refuses the switch
        // otherwise), only where the worker owner allowed `allow_all`.
        if spec.environment.permissions.allow_all {
            args.push("--allow-dangerously-skip-permissions".into());
        }
        if let Some(p) = spec.system_prompt.as_deref().filter(|p| !p.is_empty()) {
            args.extend(["--append-system-prompt".into(), p.to_string()]);
        }
        match launch {
            Launch::New => args.extend(["--session-id".into(), uuid.to_string()]),
            Launch::Resume => args.extend(["--resume".into(), uuid.to_string()]),
            // A new transcript `uuid` with the source's records up to `at` (SPEC §8.1).
            Launch::Fork { at } => args.extend([
                "--resume".into(),
                fork_copy_path(uuid).display().to_string(),
                "--fork-session".into(),
                "--session-id".into(),
                uuid.to_string(),
                "--resume-session-at".into(),
                at.to_string(),
            ]),
        }
        args.push("--verbose".into());
        // A provider has one model, and every model name goes to it (SPEC §8.1).
        let model = match &spec.provider {
            Some(p) => Some(&p.model),
            None => spec.model.as_ref(),
        };
        if let Some(m) = model {
            args.extend(["--model".into(), m.clone()]);
        }
        args.extend(self.opts.extra_args.iter().cloned());
        CommandSpec {
            program: self
                .opts
                .claude_bin
                .clone()
                .unwrap_or_else(|| PathBuf::from("claude")),
            args,
            cwd: spec.workdir.clone(),
            env: {
                let mut env = spec.environment.process_env();
                if let Some(p) = &spec.provider {
                    // The worker's own Anthropic credentials never reach another endpoint.
                    drop_provider_credentials(&mut env);
                    for (k, v) in provider_env(p) {
                        env.retain(|(x, _)| !crate::sys::same_var(x, &k));
                        env.push((k, v));
                    }
                } else if !env
                    .iter()
                    .any(|(k, _)| crate::sys::same_var(k, INPUT_STREAMING_ENV))
                {
                    env.push((INPUT_STREAMING_ENV.into(), "1".into()));
                }
                if !decider
                    && !env
                        .iter()
                        .any(|(k, _)| crate::sys::same_var(k, RETRY_WATCHDOG_ENV))
                {
                    env.push((RETRY_WATCHDOG_ENV.into(), "1".into()));
                }
                // The worker's own come last.
                env.retain(|(k, _)| {
                    k != "CLAUDE_CODE_ENTRYPOINT"
                        && k != "MCP_TOOL_TIMEOUT"
                        && k != TASK_TOOLS_ENV
                        && k != ARTIFACT_OFF_ENV
                        && !crate::sys::same_var(k, TELEMETRY_OFF_ENV)
                });
                if let Some(sock) = ssh_agent {
                    env.push((crate::ssh::SSH_AUTH_SOCK.into(), sock.display().to_string()));
                }
                if let Some(dir) = secrets {
                    env.push((
                        crate::secrets::SECRETS_ENV.into(),
                        dir.display().to_string(),
                    ));
                }
                if let Some(e) = &self.opts.entrypoint {
                    env.push(("CLAUDE_CODE_ENTRYPOINT".into(), e.clone()));
                }
                if self.opts.task_tools || spec.task_tools {
                    env.push((TASK_TOOLS_ENV.into(), "1".into()));
                }
                env.push((ARTIFACT_OFF_ENV.into(), "1".into()));
                env.push((TELEMETRY_OFF_ENV.into(), "1".into()));
                if let Some(bin) = self.opts.mcp.as_ref().filter(|_| self.opts.script_mcp) {
                    if let Err(e) = prepend_path(&mut env, &bin.bin_dir) {
                        tracing::warn!(session_id = %self.session_id, "hqc-mcp not put on the agent's PATH: {e:#}");
                    }
                }
                env.push((
                    "MCP_TOOL_TIMEOUT".into(),
                    mcp_tool_timeout_ms(spec.ask_timeout_s).to_string(),
                ));
                env.sort();
                env
            },
        }
    }

    /// The fork of `f` for transcript `uuid` (SPEC §8.1): the source transcript in the
    /// session's own folder, cut at the record of the first of `f.at_event_ids` in it, and
    /// written up to that record to [`fork_copy_path`], which the CLI resumes. The records the fork
    /// copies are registered as the adapter's, so the mirror does not take them for another
    /// writer's. The transcripts of the subagents the copied part names ([`referenced_agent_ids`])
    /// are copied into the new session's folder, where the CLI looks for them and does not bring
    /// them on `--fork-session`. It returns the cron jobs the CLI resurrects in the copy
    /// ([`resurrected_cron_jobs`] of the copied part); its task list it does not (SPEC §8.1).
    fn fork(
        &self,
        spec: &StartSpec,
        f: &ForkFrom,
        uuid: Uuid,
    ) -> anyhow::Result<(Launch, RemoveOnDrop, Vec<CronJob>)> {
        let from: Uuid = f
            .runtime_session_id
            .parse()
            .with_context(|| format!("fork source {:?} is not a uuid", f.runtime_session_id))?;
        let dir = self
            .opts
            .config_dir
            .as_deref()
            .context("no Claude Code config folder to fork a transcript in")?;
        let path = paths::transcript_path(dir, &spec.workdir, &from);
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("fork source {}", path.display()))?;
        let (at, copied) = fork_point(&text, &f.at_event_ids)
            .with_context(|| format!("the message to fork at is not in {}", path.display()))?;
        let end = line_end(&text, &at)
            .with_context(|| format!("the record {at} is not a line of {}", path.display()))?;
        let copy = RemoveOnDrop(fork_copy_path(&uuid));
        // The conversation in a shared temporary folder: 0600, as the transcript itself; a
        // copy left by a worker that died is replaced.
        let _ = std::fs::remove_file(&copy.0);
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
        o.open(&copy.0)
            .and_then(|mut f| std::io::Write::write_all(&mut f, &text.as_bytes()[..end]))
            .with_context(|| format!("fork copy {}", copy.0.display()))?;
        for u in copied {
            self.opts.own_records.add(uuid, u);
        }
        copy_subagent_transcripts(
            &paths::subagents_dir(dir, &spec.workdir, &from),
            &paths::subagents_dir(dir, &spec.workdir, &uuid),
            &referenced_agent_ids(&text[..end]),
        );
        // The CLI resurrects the cron jobs of the copy's conversation as it does on a resume. Not
        // its task list: the CLI keeps that per session id (`~/.claude/tasks/<id>`), so a fork
        // starts with none (SPEC §8.1).
        let cron = resurrected_cron_jobs(&text[..end], chrono::Utc::now().timestamp_millis());
        Ok((Launch::Fork { at }, copy, cron))
    }

    /// Ends the process and waits for the monitor, which reads what the CLI still writes.
    /// `soft`: its stdin is closed first, and it gets [`ClaudeOptions::exit_grace`] to exit by
    /// itself (a CLI that does reports what it could not write, SPEC §8.1); otherwise, or if
    /// it does not, SIGTERM to the group, SIGKILL after [`KILL_GRACE`].
    async fn end(&mut self, soft: bool) -> anyhow::Result<()> {
        let Some(mut p) = self.proc.take() else {
            return Ok(());
        };
        p.killing.store(true, Ordering::SeqCst);
        let mut alive = p.exited.borrow().is_none();
        let mut by_itself = !alive;
        if alive && soft {
            p.io.close_stdin().await;
            alive = !wait_exit(&mut p.exited, self.opts.exit_grace).await;
            by_itself = !alive;
            if alive {
                tracing::warn!(session_id = %self.session_id, "claude did not exit after its stdin was closed; sending SIGTERM");
            }
        }
        if alive {
            p.io.signal(Sig::Terminate);
            if !wait_exit(&mut p.exited, KILL_GRACE).await {
                tracing::warn!(session_id = %self.session_id, "claude ignored SIGTERM; sending SIGKILL");
                p.io.signal(Sig::Kill);
                wait_exit(&mut p.exited, KILL_GRACE).await;
            }
        }
        if tokio::time::timeout(KILL_GRACE, &mut p.monitor)
            .await
            .is_err()
        {
            p.monitor.abort();
        }
        tracing::info!(session_id = %self.session_id, soft, by_itself, "claude ended");
        Ok(())
    }

    async fn spawn(&mut self, spec: &StartSpec, why: &str) -> anyhow::Result<()> {
        if self.proc.is_some() {
            self.kill().await?;
        }
        spec.recheck_workdir()?;
        let (uuid, generated) = self.runtime_uuid(spec)?;
        let transcript = self
            .opts
            .config_dir
            .as_deref()
            .map(|d| paths::transcript_path(d, &spec.workdir, &uuid));
        let resume = transcript.as_ref().is_some_and(|p| p.exists());
        // A fork is made once, by the first start: after it the session has its transcript.
        // The fork copy goes with the process, like its ssh-agent below.
        let (launch, fork_copy, mut cron_jobs) = match (&spec.fork, resume) {
            (_, true) => (Launch::Resume, None, Vec::new()),
            (Some(f), false) => {
                let (launch, copy, cron) = self.fork(spec, f, uuid)?;
                (launch, Some(copy), cron)
            }
            (None, false) => (Launch::New, None, Vec::new()),
        };
        // The task list of a resumed session; a new one and a fork start with none.
        let mut tasks = Vec::new();
        // T44: an ssh-agent of this process's own; it stops when the process has exited
        // (the monitor drops it), or right here if the spawn fails.
        // SPEC 0.147: a session that may have secrets always gets one, with the keys kept for
        // its workspace too, and a folder for its secrets that goes with the process.
        let mut key_files = self.opts.ssh.files(&spec.environment.ssh_keys);
        if let Some(w) = spec.secrets.as_ref().and_then(|s| s.workspace.as_ref()) {
            key_files.extend(
                w.files()
                    .context("the ssh keys kept for the workspace")?
                    .into_iter()
                    .map(|(_, p)| p),
            );
        }
        let ssh_agent = if key_files.is_empty() && spec.secrets.is_none() {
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
        let secrets = match (&spec.secrets, &ssh_agent) {
            (Some(s), Some(a)) => Some(Arc::new(
                s.stores
                    .process(a.socket().to_path_buf())
                    .context("the folder of the session's secrets")?,
            )),
            _ => None,
        };
        let cmd = self.command(
            spec,
            &uuid,
            launch,
            ssh_agent.as_ref().map(|a| a.socket()),
            secrets.as_ref().map(|s| s.dir()),
        );
        let spawned = self
            .spawner
            .spawn(&cmd)
            .with_context(|| format!("spawning {}", cmd.program.display()))?;
        // The process is the worker's own from its spawn on (SPEC §9.3), before anything the
        // start awaits after it: the CLI writes its entry in the sessions registry as it starts
        // (`claude-vscode` under `show_in_vscode`, as the VS Code extension's), and an entry
        // the mirror does not know as own is VS Code holding the session. Reading a long
        // transcript below takes seconds.
        let pid = spawned.pid;
        let live = Live::new(self.opts.own_records.clone(), uuid, pid);
        tracing::info!(
            session_id = %self.session_id,
            runtime_session_id = %uuid,
            mode = match launch {
                Launch::New => "new",
                Launch::Resume => "resume",
                Launch::Fork { .. } => "fork",
            },
            why,
            cwd = %spec.workdir.display(),
            environment = %spec.environment.name,
            ssh_keys = ?spec.environment.ssh_keys,
            browser = spec.browser,
            "claude started"
        );
        // The browser the hub asked for that this worker does not give: the agent runs without
        // it, and the feed says why (SPEC 0.148).
        if let Some(why) = &spec.browser_refused {
            tracing::warn!(session_id = %self.session_id, reason = %why, "browser refused; the agent starts without it");
            let ev = crate::adapter::new_event(
                self.session_id,
                Author::System,
                EventKind::System {
                    level: None,
                    text: format!("{why}: the agent runs without the browser"),
                    code: BROWSER_REFUSED.into(),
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
            let _ = self.events.send(AdapterEvent::Event(ev)).await;
        }
        // A provider whose description this worker cannot run: the agent runs on the runtime's
        // own endpoint, and the feed says why (SPEC §8.1).
        if let Some(why) = &spec.provider_refused {
            tracing::warn!(session_id = %self.session_id, reason = %why, "provider refused; the agent starts without it");
            let ev = crate::adapter::new_event(
                self.session_id,
                Author::System,
                EventKind::System {
                    level: None,
                    text: format!("{why}: the agent runs on Claude Code's own endpoint"),
                    code: PROVIDER_REFUSED.into(),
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
            let _ = self.events.send(AdapterEvent::Event(ev)).await;
        }
        // The session talked before, but its transcript is gone (Claude Code deletes those
        // older than its `cleanupPeriodDays`, 30 days by default): the agent starts without the
        // conversation, and the feed says so (SPEC §8.1).
        if matches!(launch, Launch::New) && spec.has_history {
            tracing::warn!(session_id = %self.session_id, runtime_session_id = %uuid, transcript = ?transcript, "the session's transcript is gone; the agent starts without its conversation");
            let ev = crate::adapter::new_event(
                self.session_id,
                Author::System,
                EventKind::System {
                    level: None,
                    text: TRANSCRIPT_MISSING_TEXT.into(),
                    code: TRANSCRIPT_MISSING.into(),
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
            let _ = self.events.send(AdapterEvent::Event(ev)).await;
        }

        // The CLI carries the session's cost and `modelUsage` over `--resume` from the
        // transcript's last `cost-state`; per-turn costs are counted from there (T27). It
        // resurrects the session's cron jobs from it too (SPEC §8.1), and its last goal record
        // is told, whatever the state: a goal set or ended while hqc did not run the session
        // shows right, and the hub drops it when it has the record (SPEC 0.218). Its task list
        // lives in its own files, which a resume keeps, so the replay of the transcript stands
        // in for them (SPEC §8.1); a transcript moved here from another machine has none of
        // those files. The transcript is dropped after this.
        let mut goal = None;
        let cost_baseline = match transcript.as_ref().filter(|_| resume) {
            Some(p) => match tokio::fs::read_to_string(p).await {
                Ok(t) => {
                    cron_jobs = resurrected_cron_jobs(&t, chrono::Utc::now().timestamp_millis());
                    goal = hqc_claude_jsonl::last_goal_status(&t);
                    let task_files = self
                        .opts
                        .config_dir
                        .as_deref()
                        .is_some_and(|d| paths::has_task_files(d, &uuid));
                    tasks = resumed_tasks(&t, spec.fork.as_ref(), task_files);
                    hqc_claude_jsonl::last_cost_state(&t)
                }
                Err(_) => None,
            },
            None => None,
        };
        let mut core = Core::new(self.session_id)
            .with_mcp_reconnect_limit(self.opts.mcp_reconnect_limit)
            .with_policy(Arc::new(Policy::new(&spec.environment.permissions)))
            .with_cost_baseline(cost_baseline)
            .with_new_conversation(launch.new_conversation())
            .with_resumed_cron(cron_jobs)
            .with_resumed_tasks(tasks)
            .with_long_run_note(self.opts.long_run_note);
        if let Some(rules) = &spec.folder_rules {
            core = core.with_folder(rules.clone(), spec.workspace.clone());
        }
        let initialize = core.initialize();
        let resumed_live = core.resumed_live();
        let core = Arc::new(Mutex::new(core));
        let goals = tokio::sync::Mutex::new(rate::GoalTail::start(transcript.clone()).await);
        let io = Arc::new(Io {
            session_id: self.session_id,
            stdin: tokio::sync::Mutex::new(Some(spawned.stdin)),
            events: self.events.clone(),
            signal: spawned.signal,
            transcript: Mutex::new(transcript),
            title: Mutex::new(None),
            runtime: Mutex::new(uuid),
            own: self.opts.own_records.clone(),
            goals,
        });
        // The first list of the process: the cron jobs it resurrected.
        let _ = io.run(resumed_live).await;
        if let Some(g) = goal {
            let ev = engine::goal_event(self.session_id, &g);
            let _ = self.events.send(AdapterEvent::Event(ev)).await;
        }
        let killing = Arc::new(AtomicBool::new(false));
        let (exit_tx, exited) = watch::channel(None);
        let stderr_tail = Arc::new(Mutex::new(String::new()));
        let stderr_task = spawned
            .stderr
            .map(|err| tokio::spawn(drain_stderr(err, stderr_tail.clone(), self.session_id)));
        let exit = spawned.exit;
        tokio::spawn(async move {
            let info = match exit.await {
                Ok(i) => i,
                Err(e) => {
                    tracing::warn!("waiting for claude failed: {e}");
                    ExitInfo {
                        code: None,
                        signal: None,
                    }
                }
            };
            let _ = exit_tx.send(Some(info));
        });
        let (started, gate) = watch::channel(false);
        let monitor = tokio::spawn(monitor(
            spawned.stdout,
            core.clone(),
            io.clone(),
            killing.clone(),
            exited.clone(),
            gate,
            stderr_tail.clone(),
            live,
            ssh_agent,
            secrets.clone(),
            fork_copy,
        ));
        tokio::spawn(rate::meter(core.clone(), io.clone(), exited.clone()));
        let mut proc = Proc {
            core,
            io,
            killing,
            exited,
            started,
            monitor,
            pid,
            secrets: secrets.as_ref().map(Arc::downgrade),
        };
        drop(secrets);

        // Bad flags, an unknown `--resume` id or a logged-out CLI end the process at once.
        let early =
            tokio::time::timeout(self.opts.early_exit, proc.exited.wait_for(Option::is_some))
                .await
                .ok()
                .and_then(|r| r.ok().and_then(|i| *i));
        if let Some(info) = early {
            proc.killing.store(true, Ordering::SeqCst);
            let _ = proc.started.send(true);
            let _ = proc.monitor.await;
            if let Some(t) = stderr_task {
                let _ = tokio::time::timeout(Duration::from_secs(1), t).await;
            }
            let tail = stderr_tail
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            anyhow::bail!("claude exited right after start ({info}): {}", tail.trim());
        }
        let _ = proc.started.send(true);
        // The first line of its stdin, before any input can come (SPEC §8.1): the CLI takes
        // `initialize` only before the first user message.
        let init = proc.io.run(vec![initialize]).await;
        self.proc = Some(proc);
        init?;
        if generated {
            let _ = self
                .events
                .send(AdapterEvent::RuntimeSessionId(uuid.to_string()))
                .await;
        }
        Ok(())
    }

    fn running(&self) -> anyhow::Result<&Proc> {
        match &self.proc {
            Some(p) if p.exited.borrow().is_none() => Ok(p),
            _ => anyhow::bail!("claude is not running"),
        }
    }
}

/// Image types the Messages API takes as an image block, and the largest image sent inline;
/// bigger ones reach the agent by path only.
const IMAGE_TYPES: &[&str] = &["image/png", "image/jpeg", "image/gif", "image/webp"];
pub const MAX_INLINE_IMAGE: u64 = 5 * 1024 * 1024;

/// Content blocks `{type: image, source: {type: base64, media_type, data}}` for the image
/// attachments of an input (SPEC §8.1). A file that cannot be read is skipped: its path is
/// in the text anyway.
pub async fn image_blocks(files: &[InboxFile]) -> Vec<serde_json::Value> {
    use base64::Engine;
    let mut out = Vec::new();
    for f in files {
        if f.kind != hqc_proto::event::ArtifactKind::Image
            || !IMAGE_TYPES.contains(&f.mime.as_str())
            || f.size > MAX_INLINE_IMAGE
        {
            continue;
        }
        match tokio::fs::read(&f.path).await {
            Ok(b) => out.push(serde_json::json!({
                "type": "image",
                "source": {
                    "type": "base64",
                    "media_type": f.mime,
                    "data": base64::engine::general_purpose::STANDARD.encode(b),
                },
            })),
            Err(e) => {
                tracing::warn!(path = %f.path.display(), "image attachment not readable: {e}")
            }
        }
    }
    out
}

impl ClaudeCodeAdapter {
    /// The plain interrupt of the running turn; with `cancel_unstarted` the lines hqc wrote and
    /// the CLI has not taken are cancelled first (SPEC 0.231, the owner's Stop). The CLI's own
    /// queue is left alone.
    async fn interrupt_turn(&mut self, cancel_unstarted: bool) -> anyhow::Result<()> {
        let Ok(p) = self.running() else {
            return Ok(());
        };
        let (mut actions, interrupt) = {
            let mut core = lock(&p.core);
            (
                if cancel_unstarted {
                    core.cancel_unstarted()
                } else {
                    vec![]
                },
                core.interrupt(),
            )
        };
        let Some((req, turn, request_id)) = interrupt else {
            return Ok(());
        };
        tracing::info!(session_id = %self.session_id, cancelled = actions.len(), "interrupting the turn");
        actions.push(req);
        p.io.run(actions).await?;
        let (core, io, grace) = (p.core.clone(), p.io.clone(), self.opts.stop_grace);
        let answer_within = self.opts.interrupt_answer;
        let mut exited = p.exited.clone();
        tokio::spawn(async move {
            // The CLI answers `interrupt` at once, before the turn's `result`; one that does
            // not is hung, and no signal but a fatal one reaches its event loop. One that
            // connects an MCP server reads nothing, the interrupt included: its time to answer
            // starts once it is done.
            let mut answer_deadline = tokio::time::Instant::now() + answer_within;
            while !lock(&core).interrupt_answered(&request_id) {
                if !lock(&core).turn_running(turn) {
                    return;
                }
                if lock(&core).reconnecting() {
                    answer_deadline = tokio::time::Instant::now() + answer_within;
                }
                if tokio::time::Instant::now() >= answer_deadline {
                    tracing::warn!(session_id = %io.session_id, "no answer to the interrupt; ending the process");
                    io.signal(Sig::Terminate);
                    tokio::select! {
                        _ = tokio::time::sleep(KILL_GRACE) => io.signal(Sig::Kill),
                        _ = exited.wait_for(Option::is_some) => {}
                    }
                    return;
                }
                tokio::select! {
                    _ = tokio::time::sleep(INTERRUPT_POLL) => {}
                    _ = exited.wait_for(Option::is_some) => return,
                }
            }
            tokio::select! {
                _ = tokio::time::sleep(grace) => {}
                _ = exited.wait_for(Option::is_some) => return,
            }
            if !lock(&core).turn_running(turn) {
                return;
            }
            tracing::warn!(session_id = %io.session_id, "no result after interrupt; sending SIGINT");
            io.signal(Sig::Interrupt);
            // A process that runs the turn on, stuck in a tool call that SIGINT does not reach,
            // goes with the commands it started: the group, as `kill` does.
            for (wait, sig) in [(grace, Sig::Terminate), (KILL_GRACE, Sig::Kill)] {
                tokio::select! {
                    _ = tokio::time::sleep(wait) => {}
                    _ = exited.wait_for(Option::is_some) => return,
                }
                if !lock(&core).turn_running(turn) {
                    return;
                }
                tracing::warn!(session_id = %io.session_id, signal = ?sig, "the turn runs on after SIGINT; signalling the process group");
                io.signal(sig);
            }
        });
        Ok(())
    }
}

#[async_trait]
impl Adapter for ClaudeCodeAdapter {
    async fn start(&mut self, spec: &StartSpec) -> anyhow::Result<()> {
        self.spawn(spec, "start").await
    }

    async fn resume(&mut self, spec: &StartSpec) -> anyhow::Result<()> {
        self.spawn(spec, "resume").await
    }

    async fn input(&mut self, input: &SessionInput) -> anyhow::Result<()> {
        self.input_with(input, &[]).await
    }

    async fn input_with(
        &mut self,
        input: &SessionInput,
        files: &[InboxFile],
    ) -> anyhow::Result<()> {
        let images = image_blocks(files).await;
        let p = self.running()?;
        let actions = lock(&p.core).input_with_images(input, images);
        // Before the write: the mirror may read the prompt's record before its echo.
        p.io.own.sent(p.io.runtime(), &input.text);
        tracing::info!(session_id = %self.session_id, event_id = %input.event_id, "input sent to claude");
        p.io.run(actions).await
    }

    async fn input_quiet_with(
        &mut self,
        input: &SessionInput,
        files: &[InboxFile],
    ) -> anyhow::Result<()> {
        let images = image_blocks(files).await;
        let p = self.running()?;
        let action = lock(&p.core).input_quiet_with_images(input, images);
        // As for any input: the mirror may read the prompt's record before its echo.
        p.io.own.sent(p.io.runtime(), &input.text);
        tracing::info!(session_id = %self.session_id, event_id = %input.event_id, "input sent to claude without a turn");
        p.io.run(vec![action]).await
    }

    fn can_inject(&self) -> bool {
        self.running().is_ok_and(|p| lock(&p.core).can_inject())
    }

    fn can_inject_now(&self) -> bool {
        self.running().is_ok_and(|p| lock(&p.core).can_inject_now())
    }

    fn runs_own_turn(&self) -> bool {
        self.running().is_ok_and(|p| lock(&p.core).runs_own_turn())
    }

    async fn inject_with(
        &mut self,
        input: &SessionInput,
        files: &[InboxFile],
    ) -> anyhow::Result<bool> {
        let images = image_blocks(files).await;
        let p = self.running()?;
        let Some(actions) = lock(&p.core).inject_with_images(input, images) else {
            return Ok(false);
        };
        p.io.own.sent(p.io.runtime(), &input.text);
        tracing::info!(session_id = %self.session_id, event_id = %input.event_id, "input sent to claude during the turn");
        p.io.run(actions).await?;
        Ok(true)
    }

    async fn inject_now_with(
        &mut self,
        input: &SessionInput,
        files: &[InboxFile],
    ) -> anyhow::Result<bool> {
        let images = image_blocks(files).await;
        let p = self.running()?;
        let Some(actions) = lock(&p.core).inject_now_with_images(input, images) else {
            return Ok(false);
        };
        p.io.own.sent(p.io.runtime(), &input.text);
        tracing::info!(session_id = %self.session_id, event_id = %input.event_id, "input sent to claude during the turn, priority now");
        p.io.run(actions).await?;
        Ok(true)
    }

    async fn withdraw_input(&mut self, event_id: Uuid) -> anyhow::Result<bool> {
        let Ok(p) = self.running() else {
            return Ok(false);
        };
        let Some((actions, request_id)) = lock(&p.core).withdraw(event_id) else {
            return Ok(false);
        };
        if actions.is_empty() {
            tracing::info!(session_id = %self.session_id, %event_id, "withdrawn: the CLI cancelled it already");
        } else {
            tracing::info!(session_id = %self.session_id, %event_id, "asking claude to drop a message it has not taken");
        }
        p.io.run(actions).await?;
        // The CLI answers at once; one that does not is hung (as for `interrupt`).
        let deadline = tokio::time::Instant::now() + self.opts.interrupt_answer;
        let mut exited = p.exited.clone();
        loop {
            if let Some(cancelled) = lock(&p.core).withdraw_answer(&request_id) {
                return Ok(cancelled);
            }
            if tokio::time::Instant::now() >= deadline {
                lock(&p.core).withdraw_unanswered(&request_id);
                anyhow::bail!("claude did not answer cancel_async_message");
            }
            tokio::select! {
                _ = tokio::time::sleep(INTERRUPT_POLL) => {}
                _ = exited.wait_for(Option::is_some) => anyhow::bail!("claude exited"),
            }
        }
    }

    async fn stop(&mut self) -> anyhow::Result<()> {
        self.interrupt_turn(false).await
    }

    async fn stop_quiet(&mut self) -> anyhow::Result<()> {
        self.interrupt_turn(true).await
    }

    fn pid(&self) -> Option<u32> {
        self.proc.as_ref().and_then(|p| p.pid)
    }

    fn secrets(&self) -> Option<Arc<crate::secrets::ProcessSecrets>> {
        let p = self.running().ok()?;
        p.secrets.as_ref()?.upgrade()
    }

    /// As the token rate reads it: `<CLI session id>/subagents` beside the session's
    /// transcript, the id from the latest `system/init`.
    fn subagent_transcript(&self, task_id: &str) -> Option<PathBuf> {
        let p = self.proc.as_ref()?;
        let session = lock(&p.core).cli_session()?.to_owned();
        let transcript = p.io.transcript()?;
        let dir = transcript.parent()?;
        Some(
            dir.join(session)
                .join("subagents")
                .join(format!("agent-{task_id}.jsonl")),
        )
    }

    async fn kill(&mut self) -> anyhow::Result<()> {
        self.end(false).await
    }

    async fn close(&mut self) -> anyhow::Result<()> {
        // Work, the CLI's own turn too, is not left to finish: it ends as with `kill`.
        let working = self.proc.as_ref().is_some_and(|p| lock(&p.core).busy());
        self.end(!working).await
    }

    async fn set_permission_mode(&mut self, mode: PermissionMode) -> anyhow::Result<()> {
        let Ok(p) = self.running() else {
            return Ok(());
        };
        tracing::info!(session_id = %self.session_id, mode = mode.as_str(), "switching the permission mode");
        let action = lock(&p.core).set_permission_mode(mode);
        p.io.run(vec![action]).await
    }

    async fn set_model(&mut self, model: &str) -> anyhow::Result<()> {
        let Ok(p) = self.running() else {
            return Ok(());
        };
        tracing::info!(session_id = %self.session_id, model, "switching the model");
        let action = lock(&p.core).set_model(model);
        // The CLI writes the switch into the transcript as a typed `/model <name>`; it is ours,
        // not a prompt of someone else for the mirror to import.
        p.io.own.sent(p.io.runtime(), &format!("/model {model}"));
        p.io.run(vec![action]).await
    }

    async fn background(&mut self, call_id: &str) -> anyhow::Result<()> {
        let Ok(p) = self.running() else {
            return Ok(());
        };
        tracing::info!(session_id = %self.session_id, ?call_id, "moving a call to the background");
        let action = lock(&p.core).background(call_id);
        p.io.run(vec![action]).await
    }

    async fn side_question(
        &mut self,
        event_id: Uuid,
        question: &str,
        history: &[hqc_proto::frame::SideExchange],
    ) -> anyhow::Result<()> {
        let p = self.running()?;
        tracing::info!(session_id = %self.session_id, %event_id, "asking a side question");
        let action = lock(&p.core).side_question(event_id, question, history);
        p.io.run(vec![action]).await
    }

    async fn mcp_reconnect(&mut self, request_id: &str, server: &str) -> anyhow::Result<()> {
        let p = self.running()?;
        tracing::info!(session_id = %self.session_id, ?server, "reconnecting an MCP server");
        let actions = lock(&p.core).mcp_reconnect(request_id, server);
        p.io.run(actions).await
    }

    async fn stop_task(&mut self, task_id: &str) -> anyhow::Result<()> {
        let Ok(p) = self.running() else {
            return Ok(());
        };
        tracing::info!(session_id = %self.session_id, ?task_id, "stopping a task");
        let action = lock(&p.core).stop_task(task_id);
        p.io.run(vec![action]).await
    }

    async fn long_run_notes(&mut self, task_id: &str, on: bool) -> anyhow::Result<()> {
        let Ok(p) = self.running() else {
            return Ok(());
        };
        tracing::info!(session_id = %self.session_id, ?task_id, on, "long-run notes of a task");
        let actions = lock(&p.core).set_long_run_notes(task_id, on);
        p.io.run(actions).await
    }

    fn allowed_for_session(&self, tool: &str, input: &serde_json::Value) -> bool {
        self.running()
            .is_ok_and(|p| lock(&p.core).allowed_for_session(tool, input))
    }

    async fn answer_approval(
        &mut self,
        request_id: &str,
        option_id: &str,
        message: Option<&str>,
    ) -> anyhow::Result<()> {
        let p = self.running()?;
        let actions = lock(&p.core).answer_approval(request_id, option_id, message)?;
        p.io.run(actions).await
    }

    async fn answer_clarify(
        &mut self,
        request_id: &str,
        answers: &BTreeMap<String, ClarifyAnswer>,
        action: Option<ClarifyAction>,
    ) -> anyhow::Result<()> {
        let p = self.running()?;
        let actions = lock(&p.core).answer_clarify(request_id, answers, action)?;
        p.io.run(actions).await
    }
}

async fn wait_exit(rx: &mut watch::Receiver<Option<ExitInfo>>, d: Duration) -> bool {
    tokio::time::timeout(d, rx.wait_for(Option::is_some))
        .await
        .is_ok_and(|r| r.is_ok())
}

/// A stream-json `result` line. Its `type` is not its first key (2.1.312), so a line is parsed,
/// and only one holding a `"result"` string: a quote inside a text is escaped.
fn is_result(line: &str) -> bool {
    line.contains(r#""result""#)
        && serde_json::from_str::<serde_json::Value>(line).is_ok_and(|v| v["type"] == "result")
}

/// Reads stdout until EOF (or shortly after the process exited), then reports the exit.
#[allow(clippy::too_many_arguments)]
async fn monitor(
    stdout: Pin<Box<dyn AsyncRead + Send>>,
    core: Arc<Mutex<Core>>,
    io: Arc<Io>,
    killing: Arc<AtomicBool>,
    mut exited: watch::Receiver<Option<ExitInfo>>,
    mut gate: watch::Receiver<bool>,
    stderr_tail: Arc<Mutex<String>>,
    mut live: Live,
    ssh_agent: Option<crate::ssh::SshAgent>,
    secrets: Option<Arc<crate::secrets::ProcessSecrets>>,
    fork_copy: Option<RemoveOnDrop>,
) {
    let mut rd = BufReader::new(stdout);
    let mut buf = Vec::new();
    let mut clearing: Option<Clearing> = None;
    let mut earlier: Vec<Earlier> = Vec::new();
    let mut drain = exited.clone();
    let after_exit = async move {
        let _ = drain.wait_for(Option::is_some).await;
        tokio::time::sleep(EXIT_DRAIN).await;
    };
    tokio::pin!(after_exit);
    loop {
        tokio::select! {
            r = rd.read_until(b'\n', &mut buf) => match r {
                Ok(0) => break,
                Ok(_) => {
                    let line = String::from_utf8_lossy(&buf).into_owned();
                    buf.clear();
                    // The goal records first: the check of the turn's last text is written
                    // before the `result`, and goes behind that text (SPEC 0.218).
                    if is_result(&line) {
                        let goals = rate::read_goals(&core, &io).await;
                        if let Err(e) = io.run(goals).await {
                            tracing::warn!(session_id = %io.session_id, "{e:#}");
                        }
                    }
                    let (actions, seen, cleared) = {
                        let mut c = lock(&core);
                        let a = c.on_line(&line);
                        (a, c.take_seen(), c.clearing())
                    };
                    // `/clear`: the CLI begins the new transcript before the `init` that names
                    // it (~70 ms, `w1-clear`); the mirror is not to take it for someone else's.
                    if cleared && clearing.is_none() {
                        clearing = io
                            .transcript()
                            .as_deref()
                            .and_then(Path::parent)
                            .map(|d| Clearing::new(io.own.clone(), d.to_path_buf()));
                    }
                    // After `/clear` the process writes the new transcript: its records from
                    // this line on are that one's, and the old one is no longer written; what
                    // it wrote there stays its own (SPEC §9.2).
                    for a in &actions {
                        if let Action::Emit(AdapterEvent::RuntimeSessionId(r)) = a {
                            if let Ok(new) = r.parse::<Uuid>() {
                                let until = match io.transcript() {
                                    Some(p) => tokio::fs::metadata(p).await.map_or(0, |m| m.len()),
                                    None => 0,
                                };
                                io.moved_to(new);
                                earlier.push(Earlier::new(io.own.clone(), live.1, until));
                                live = Live::new(io.own.clone(), new, live.2);
                            }
                        }
                    }
                    // Unmarked once the new transcript is live, or the turn of `/clear` ended.
                    if !cleared {
                        clearing = None;
                    }
                    for u in seen {
                        io.own.add(io.runtime(), u);
                    }
                    if let Err(e) = io.run(actions).await {
                        tracing::warn!(session_id = %io.session_id, "{e:#}");
                    }
                }
                Err(e) => {
                    tracing::warn!(session_id = %io.session_id, "reading claude stdout: {e}");
                    break;
                }
            },
            _ = &mut after_exit => break,
        }
    }
    let info = exited.wait_for(Option::is_some).await.ok().and_then(|i| *i);
    // The process wrote its last record: the mirror may treat what follows as another
    // writer's.
    if let Some(p) = io.transcript() {
        let until = tokio::fs::metadata(p).await.map_or(0, |m| m.len());
        io.own.ended(live.1, until);
    }
    drop(live);
    drop(earlier);
    drop(clearing);
    // Its ssh-agent goes with it (T44), its secrets (SPEC 0.147) and the fork copy it resumed
    // (SPEC §8.1).
    drop(secrets);
    drop(ssh_agent);
    drop(fork_copy);
    let actions = lock(&core).on_exit();
    let _ = io.run(actions).await;
    let _ = gate.wait_for(|started| *started).await;
    if killing.load(Ordering::SeqCst) {
        return;
    }
    let error = match info {
        Some(i) if i.success() => None,
        Some(i) => {
            let tail = stderr_tail
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            let last = tail.trim().lines().last().unwrap_or("").to_owned();
            Some(if last.is_empty() {
                i.to_string()
            } else {
                format!("{i}: {last}")
            })
        }
        None => Some("exit status unknown".into()),
    };
    tracing::info!(session_id = %io.session_id, ?info, "claude exited");
    let _ = io.events.send(AdapterEvent::Exited { error }).await;
}

/// Keeps the last [`STDERR_TAIL`] bytes for error reports; lines are logged at debug.
async fn drain_stderr(
    err: Pin<Box<dyn AsyncRead + Send>>,
    tail: Arc<Mutex<String>>,
    session_id: Uuid,
) {
    let mut lines = BufReader::new(err).lines();
    while let Ok(Some(l)) = lines.next_line().await {
        tracing::debug!(%session_id, "claude stderr: {l}");
        let mut t = tail.lock().unwrap_or_else(|e| e.into_inner());
        t.push_str(&l);
        t.push('\n');
        if t.len() > STDERR_TAIL {
            let mut cut = t.len() - STDERR_TAIL;
            while !t.is_char_boundary(cut) {
                cut += 1;
            }
            t.drain(..cut);
        }
    }
}

// Unix only: the fake `claude` is a shell script.
#[cfg(all(test, unix))]
mod tests;
