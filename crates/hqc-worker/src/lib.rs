//! hqc worker core (docs/ITERATION-1.md, T3): local config, enrollment, the hub
//! connection with an on-disk outbox, and the session supervisor over runtime adapters.
//!
//! [`Worker::run`] is the daemon; `main.rs` wires it to the real config, token store and
//! signals, tests wire it to a fake hub and [`adapter::fake::FakeAdapters`].

pub mod adapter;
pub mod capabilities;
pub mod card_cmd;
pub mod cards;
pub mod claude_auth;
pub mod cleanup;
pub mod config;
pub mod connection;
pub mod enroll;
pub mod env_cmd;
pub mod fs;
pub mod hub_skills;
pub mod inbox;
#[cfg(windows)]
pub mod job;
pub mod known_paths;
pub mod limits;
pub mod link;
pub mod machine;
pub mod mcp;
pub mod mirror;
pub mod outbox;
pub mod peer;
pub mod permissions;
pub mod provider_probe;
pub mod secrets;
pub mod ssh;
pub mod supervisor;
pub mod sys;
pub mod title;
pub mod token;
pub mod transfer;
pub mod vault;
pub mod worker_log;
pub mod workspaces;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use hqc_proto::frame::Hello;
use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::adapter::AdapterFactory;
use crate::config::Config;
use crate::connection::{ConnOptions, Connection, Status};
use crate::known_paths::KnownPaths;
use crate::link::HubLink;
use crate::outbox::Outbox;
use crate::supervisor::Supervisor;
use crate::token::Secret;

pub struct Worker {
    pub config: Config,
    pub token: Secret,
    /// A fresh uuid per process, sent in every `hello` (SPEC §5.4): the hub treats a new
    /// value as a worker restart and the same value as a reconnect (SPEC §17.3).
    pub boot_id: Uuid,
    pub adapters: Arc<dyn AdapterFactory>,
    /// `hello.capabilities`, see [`capabilities::detect`].
    pub capabilities: serde_json::Value,
    /// Directory of the outbox database (`$HQC_HOME/outbox`).
    pub outbox_dir: PathBuf,
    /// Folders the worker runs sessions in without asking (`$HQC_HOME/known_workspaces.json`,
    /// SPEC §10.2); the folders it created for workspaces are listed next to it
    /// ([`workspaces::CREATED_FILE`], T45).
    pub known_paths_file: PathBuf,
    /// Warn/error lines of the worker's own log, for its service session (SPEC §10.2);
    /// `None`: not forwarded.
    pub logs: Option<worker_log::LogReceiver>,
    pub conn: ConnOptions,
    /// How long shutdown waits for agents to be killed.
    pub shutdown_timeout: Duration,
    /// The mirror of Claude Code sessions (SPEC §9); `None` leaves it off (`mirror.set` and
    /// `workspace.list_candidates` are refused).
    pub mirror: Option<MirrorOptions>,
    /// The machine fingerprint for `hello` ([`machine::fingerprint`], T21).
    pub machine_id: Option<String>,
    /// The socket of the hqc MCP servers (`$HQC_HOME/mcp.sock`, SPEC §7.2); `None`: not
    /// served.
    pub mcp_socket: Option<PathBuf>,
    /// `SIGUSR1`: stop once no agent works (#220, [`Supervisor::with_drain`]).
    pub drain: Option<supervisor::Drain>,
}

pub struct MirrorOptions {
    /// `<claude config>/projects`.
    pub projects_dir: PathBuf,
    /// `<claude config>/sessions`, Claude Code's registry of live sessions (SPEC §9.3);
    /// `None`: holders are not looked at.
    pub sessions_dir: Option<PathBuf>,
    /// Where the mirror keeps offsets and the "file → cwd" cache (`$HQC_HOME/mirror`).
    pub state_dir: PathBuf,
    /// Shared with the Claude Code adapter ([`adapter::BuiltinAdapters::own_records`]).
    pub own_records: Arc<mirror::OwnRecords>,
    pub poll: Duration,
    pub grace: Duration,
    /// A transcript the hub refused with `mirror_quota` is read again after this
    /// ([`mirror::QUOTA_RETRY`]).
    pub quota_retry: Duration,
}

impl Worker {
    pub fn hello(&self) -> Hello {
        // `vault` reaches the hub only with `session_secrets` too: the hub offers the vault to
        // a card where this is set.
        let mut capabilities = self.capabilities.clone();
        if self.config.session_secrets && self.config.vault {
            if let Some(o) = capabilities.as_object_mut() {
                o.insert("vault".into(), true.into());
                // A worker that reads fields of an entry says so; an older one would ignore
                // `vault_field` and give the password.
                o.insert("vault_fields".into(), true.into());
                // A worker that lists the entries of the vault for the owner to pick one.
                o.insert("vault_list".into(), true.into());
            }
        }
        // A new worktree's branch starts from `base` (SPEC 0.265); an older worker would ignore
        // it and start from the origin's `HEAD`.
        if let Some(o) = capabilities.as_object_mut() {
            o.insert("worktree_base".into(), true.into());
            // The worker keeps a session's approver flag and writes `approver_mode` on its
            // requests (SPEC 0.300); without it the hub hands no request of the session to an
            // approver.
            o.insert("approver".into(), true.into());
            // An approver's agent runs with the decider's tools alone (SPEC 0.336); the hub
            // gives an older worker's sessions no requests to decide.
            o.insert("decider".into(), true.into());
            // A worktree's folder runs in its origin's environment, and `worktrees` lists the
            // ones on record (SPEC 0.323); the hub shows an older worker's by their paths.
            o.insert("worktree_origins".into(), true.into());
            // The worker has `hqc_trigger_memory` and the `trigger_id` of an input (SPEC 0.354);
            // the hub arms no session of an older one.
            o.insert("triggers".into(), true.into());
            // The worker holds an input with `after_turn` until the running turn ends; the hub
            // refuses such a message for an older one, which would write it into the turn.
            o.insert("after_turn".into(), true.into());
        }
        // Workspaces are hub objects (SPEC §3); only `allowed_roots` bounds them here.
        Hello {
            protocol_version: hqc_proto::PROTOCOL_VERSION,
            boot_id: self.boot_id,
            capabilities,
            // Names, bindings and rules; never the values of `env` (SPEC §14).
            environments: self.config.environments.iter().map(|e| e.info()).collect(),
            env_bindings: self.config.env_bindings.clone(),
            allowed_roots: Config::path_strings(&self.config.allowed_roots),
            local_models: vec![],
            session_secrets: self.config.session_secrets,
            browser: self.config.browser,
            machine_id: self.machine_id.clone(),
            worktrees: self.config.worktrees.list(),
            // The start of a trigger's URL (SPEC 0.354): the hub as this worker reaches it.
            hub_url: Some(self.config.hub_url.clone()),
        }
    }

    /// Runs until `shutdown`: then kills every agent, flushes the outbox and returns.
    pub async fn run(
        mut self,
        shutdown: CancellationToken,
        status: watch::Sender<Status>,
    ) -> anyhow::Result<()> {
        let outbox = Arc::new(Outbox::open(&self.outbox_dir)?);
        let pending = outbox.len()?;
        if pending > 0 {
            tracing::info!(pending, "outbox has events from a previous run");
        }
        let known = Arc::new(KnownPaths::load(&self.known_paths_file)?);
        // Removes the folders of clones a previous run did not finish (T45).
        let created = workspaces::Created::load(
            &self
                .known_paths_file
                .with_file_name(workspaces::CREATED_FILE),
            &self.config,
        )?;
        // Working directories the worker wrote inboxes into (T21).
        let inboxes = Arc::new(KnownPaths::load(
            &self.known_paths_file.with_file_name("inbox_dirs.json"),
        )?);
        {
            let (cfg, ws, dirs) = (self.config.clone(), known.paths(), inboxes.paths());
            tokio::task::spawn_blocking(move || {
                let n = cleanup::sweep(
                    &cfg,
                    &ws,
                    &dirs,
                    cleanup::INBOX_MAX_AGE,
                    std::time::SystemTime::now(),
                );
                if n > 0 {
                    tracing::info!(removed = n, "old inbox folders removed");
                }
            });
        }
        let (link, direct) = HubLink::new(outbox);
        // The script of a live card calls `hqc-card` (SPEC 0.313): the worker's own binary.
        let program = match self.adapters.mcp_program() {
            Some(p) => p,
            None => std::env::current_exe()?,
        };
        let bin_dir = self
            .adapters
            .mcp_bin_dir()
            .unwrap_or_else(|| self.known_paths_file.with_file_name("bin"));
        link.cards().configure(
            cards::CardEnv {
                ssh: self.config.ssh.clone(),
                bin_dir: bin_dir.clone(),
                boot_id: self.boot_id,
            },
            &program,
        )?;
        // SPEC 0.321: `hqc-mcp`, the command a script reaches the hub's MCP servers with. The link
        // is there whether or not `script_mcp` is on: the daemon refuses with the reason.
        cards::link_into(&bin_dir, mcp::script::NAME, &program)?;
        let artifacts = inbox::ArtifactClient::new(&self.config.hub_url, self.token.clone())
            .with_inboxes(inboxes);
        // Bound before anything can start an agent whose MCP server would connect to it.
        let mcp_stop = CancellationToken::new();
        let mcp_task = match &self.mcp_socket {
            Some(path) => {
                let mut socket = mcp::daemon::McpSocket::bind(path)?;
                if let Some(program) = self.adapters.mcp_program() {
                    socket = socket.with_launcher(program);
                }
                socket = socket.with_script_mcp(self.config.script_mcp);
                tracing::info!(path = %socket.path().display(), "mcp socket ready");
                let attacher = mcp::attach::Attacher {
                    allowed_roots: self.config.allowed_roots.clone(),
                    client: artifacts.clone(),
                };
                Some(tokio::spawn(socket.run(
                    link.clone(),
                    attacher,
                    mcp_stop.clone(),
                )))
            }
            None => None,
        };
        let log_stop = CancellationToken::new();
        let log_task = self
            .logs
            .take()
            .map(|rx| tokio::spawn(worker_log::forward(rx, link.clone(), log_stop.clone())));
        let (inbound_tx, inbound_rx) = mpsc::channel(256);
        let inbound_tx_mirror = inbound_tx.clone();
        let mut conn = Connection::new(
            self.config.hub_url.clone(),
            self.token.clone(),
            self.hello(),
            link.clone(),
            direct,
            inbound_tx,
            status,
            self.conn.clone(),
        );
        conn.worktrees = Some(self.config.worktrees.clone());
        let conn_stop = CancellationToken::new();
        let conn_task = tokio::spawn(conn.run(conn_stop.clone()));

        // SPEC 0.245: the hub's skills no session has used for a week.
        hub_skills::sweep(&self.config.skills_root, hub_skills::UNUSED);
        let mut sup = Supervisor::new(
            Arc::new(self.config),
            self.adapters,
            link.clone(),
            artifacts,
            self.shutdown_timeout,
            known,
            created,
        );
        let mirror_stop = CancellationToken::new();
        let mut mirror_task = None;
        if let Some(m) = self.mirror {
            // What a transfer that was cut short left (a part of a conversation file).
            let removed = transfer::sweep_parts(&m.projects_dir);
            if removed > 0 {
                tracing::info!(removed, "part files of an unfinished transfer removed");
            }
            let store = Arc::new(mirror::store::Store::open(&m.state_dir)?);
            let (cmds, cmd_rx) = mpsc::unbounded_channel();
            let mut core =
                mirror::Mirror::new(m.projects_dir.clone(), store.clone(), m.own_records.clone());
            if let Some(d) = m.sessions_dir.clone() {
                core = core.with_registry(d, Box::new(mirror::holders::System));
            }
            core.grace = m.grace;
            core.quota_retry = m.quota_retry;
            sup = sup.with_mirror(mirror::MirrorHandle {
                cmds,
                store,
                projects: m.projects_dir,
                sessions: m.sessions_dir,
                own: m.own_records,
            });
            mirror_task = Some(tokio::spawn(mirror::run(
                core,
                cmd_rx,
                link,
                inbound_tx_mirror,
                m.poll,
                mirror_stop.clone(),
            )));
        }
        if let Some(d) = self.drain {
            sup = sup.with_drain(d);
        }
        sup.run(inbound_rx, shutdown).await;
        log_stop.cancel();
        if let Some(t) = log_task {
            let _ = t.await;
        }

        // Agents are down and their last events are in the outbox: flush and close.
        mcp_stop.cancel();
        if let Some(t) = mcp_task {
            let _ = t.await;
        }
        mirror_stop.cancel();
        if let Some(t) = mirror_task {
            let _ = t.await;
        }
        conn_stop.cancel();
        conn_task.await?;
        Ok(())
    }
}
