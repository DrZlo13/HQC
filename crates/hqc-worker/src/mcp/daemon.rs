//! The daemon's end of the MCP socket (SPEC §7.2): `$HQC_HOME/mcp.sock`, mode 0600, one
//! per daemon.
//!
//! - A peer of another OS user is refused before reading a byte (the mode already keeps
//!   them out; this also covers the moment between `bind` and `chmod`).
//! - The first line is [`ToDaemon::Hello`]: a token that is not the process token of a
//!   session whose agent runs here gets [`FromDaemon::Refused`] and the connection closes.
//! - So does a peer that does not descend from that session's agent process
//!   ([`super::procs::descends_from`]): the token is on the agent's command line, which every
//!   process of the OS user can read, the agents of the worker's other sessions included
//!   (SPEC §2.1). The peer's pid is the kernel's (`LOCAL_PEEREPID` / `SO_PEERCRED`), taken
//!   when the connection is accepted.
//! - A token of no running session is taken for the session whose agent is the peer's nearest
//!   ancestor when that session's agent may start its servers with a stale env (an ACP agent,
//!   [`super::Ancestry`], SPEC §7.2): the connection then goes on with the token that agent
//!   was started with. The peer gains nothing it does not have: it runs inside that agent,
//!   which holds the current token.
//! - Every [`ToDaemon::Call`] is checked again (the agent may have been replaced since) and
//!   goes to the hub as `mcp.call` ([`HubLink::mcp_call`]); its `mcp.result` comes back as
//!   [`FromDaemon::Result`].
//! - `hqc_attach` first reads and uploads the file ([`Attacher::prepare`]); only then does
//!   the `mcp.call` go, with the artifact id instead of the path. A cancel or EOF during the
//!   upload stops it, and no `mcp.call` is sent. The `files` of `hqc_send` and `hqc_ask` go
//!   the same way ([`Attacher::prepare_files`], T41), and the files of an `hqc_ask` reply
//!   are downloaded into the session's inbox before the result goes back
//!   ([`Attacher::reply_files`]). `hqc_publish` packs and uploads its folder or file the same
//!   way first ([`Attacher::prepare_publish`]).
//! - [`ToDaemon::Cancel`] and EOF with calls open send `mcp.cancel` for each of them.
//! - A script (SPEC 0.321) connects with [`ToDaemon::ScriptHello`] and no token, and only when
//!   the worker has `script_mcp`: the session is the one whose running Claude Code agent, or
//!   whose live card's script shell, is the peer or one of the peer's ancestors
//!   ([`super::procs::ancestors`]), the nearest first. Such a connection is served the relay of
//!   the hub's MCP servers of that session and nothing else: no hqc tool, no local server's
//!   spec, no reactions. A `tools/call` is first put to the session's task, which decides it
//!   ([`super::ScriptAsk`]). The ancestry is checked again on every request, not only at the
//!   hello: a request of a process that is no longer part of the same agent or card's script
//!   (its pid mapped to another session or to none) is refused and the connection closes.
//! - The token is never logged.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Context;
use hqc_proto::frame::McpError;
use hqc_proto::mcp::{cancel_reason, error_code, MAX_ARGS};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::attach::Attacher;
use super::{FromDaemon, ToDaemon, MAX_LINE};
use crate::link::HubLink;

/// A connection that sends no hello within this is closed.
const HELLO_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);
/// How long a hello waits for the agent's pid: the CLI may start its MCP servers before the
/// worker has finished starting it.
const PID_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// A live daemon answers on `path`: another worker runs with this `HQC_HOME`.
pub fn served(path: &Path) -> bool {
    std::os::unix::net::UnixStream::connect(path).is_ok()
}

/// The bound socket; the file is removed when this is dropped.
pub struct McpSocket {
    listener: UnixListener,
    path: PathBuf,
    /// The worker's binary, which alone asks for a local MCP server's spec (iteration 9): a
    /// guard against accidents, not a boundary against an agent of the same OS user;
    /// `None`: no local server is given out.
    launcher: Option<PathBuf>,
    /// The worker's `script_mcp`: scripts may connect without a token (SPEC 0.321).
    script_mcp: bool,
}

impl McpSocket {
    /// Binds `path` with mode 0600. A socket file left by a daemon that is gone is replaced;
    /// one a live daemon answers on is not.
    pub fn bind(path: &Path) -> anyhow::Result<Self> {
        if path.exists() {
            if served(path) {
                anyhow::bail!(
                    "another worker daemon serves {}; one daemon per HQC_HOME",
                    path.display()
                );
            }
            std::fs::remove_file(path)
                .with_context(|| format!("removing the stale {}", path.display()))?;
        }
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        }
        let listener =
            UnixListener::bind(path).with_context(|| format!("binding {}", path.display()))?;
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
            .with_context(|| format!("chmod {}", path.display()))?;
        Ok(Self {
            listener,
            path: path.to_path_buf(),
            launcher: None,
            script_mcp: false,
        })
    }

    /// The program the CLI starts as `hqc-worker mcp --local <name>`: only a peer running it
    /// gets a local server's spec, whose values are secrets (iteration 9).
    pub fn with_launcher(mut self, program: PathBuf) -> Self {
        self.launcher = Some(program);
        self
    }

    /// Lets scripts of the sessions call the hub's MCP servers (`script_mcp` of worker.toml,
    /// SPEC 0.321).
    pub fn with_script_mcp(mut self, on: bool) -> Self {
        self.script_mcp = on;
        self
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Serves connections until `stop`.
    pub async fn run(self, link: HubLink, attacher: Attacher, stop: CancellationToken) {
        let uid = unsafe { libc::geteuid() };
        loop {
            let stream = tokio::select! {
                _ = stop.cancelled() => break,
                r = self.listener.accept() => match r {
                    Ok((s, _)) => s,
                    Err(e) => {
                        tracing::warn!("mcp socket accept: {e}");
                        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                        continue;
                    }
                },
            };
            let peer = match stream.peer_cred() {
                // With its start stamp, read now: its number alone may be another process's
                // by the time the daemon trusts it.
                Ok(c) if c.uid() == uid => c
                    .pid()
                    .and_then(|p| u32::try_from(p).ok())
                    .and_then(super::procs::Proc::of),
                Ok(c) => {
                    tracing::warn!(
                        peer_uid = c.uid(),
                        "mcp socket: a peer of another user refused"
                    );
                    continue;
                }
                Err(e) => {
                    tracing::warn!("mcp socket: peer credentials: {e}");
                    continue;
                }
            };
            tokio::spawn(serve(
                stream,
                peer,
                link.clone(),
                attacher.clone(),
                self.launcher.clone(),
                self.script_mcp,
                stop.clone(),
            ));
        }
    }
}

impl Drop for McpSocket {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn refused(code: &str, message: impl Into<String>) -> FromDaemon {
    FromDaemon::Refused {
        error: McpError::new(code, message),
    }
}

/// The session's agent process, once the worker knows it; `None` if the agent stopped or
/// the pid did not come in time.
async fn agent_pid(link: &HubLink, sid: Uuid) -> Option<super::procs::Proc> {
    let deadline = tokio::time::Instant::now() + PID_TIMEOUT;
    loop {
        match link.mcp().pid(sid) {
            Some(super::AgentPid::Known(pid)) => return Some(pid),
            Some(super::AgentPid::Starting) if tokio::time::Instant::now() < deadline => {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
            _ => return None,
        }
    }
}

/// Whether `peer` (the connecting process) runs inside the agent of session `sid`.
async fn from_the_agent(link: &HubLink, sid: Uuid, peer: Option<super::procs::Proc>) -> bool {
    let Some(peer) = peer else {
        tracing::warn!(session_id = %sid, "mcp socket: the peer's pid is unknown");
        return false;
    };
    let Some(agent) = agent_pid(link, sid).await else {
        tracing::warn!(session_id = %sid, "mcp socket: the agent's process is not known");
        return false;
    };
    let ok = super::procs::descends_from(peer, agent);
    if !ok {
        tracing::warn!(session_id = %sid, peer = peer.pid, agent = agent.pid, "mcp socket: a peer outside the session's agent refused");
    }
    ok
}

/// For a hello whose token is no running session's: the session whose agent is the peer's
/// nearest ancestor, if it takes a stale token ([`super::Ancestry`]), and the token its agent was
/// started with. Waits, as [`agent_pid`] does, while such an agent is being started.
async fn by_ancestry(
    link: &HubLink,
    peer: Option<super::procs::Proc>,
) -> Option<(Uuid, crate::token::Secret)> {
    let peer = peer?;
    let deadline = tokio::time::Instant::now() + PID_TIMEOUT;
    loop {
        match link.mcp().by_ancestry(&super::procs::ancestors(peer)) {
            super::Ancestry::Found(sid, token) => return Some((sid, token)),
            super::Ancestry::Starting if tokio::time::Instant::now() < deadline => {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
            _ => return None,
        }
    }
}

/// One MCP process.
async fn serve(
    stream: UnixStream,
    peer: Option<super::procs::Proc>,
    link: HubLink,
    attacher: Attacher,
    launcher: Option<PathBuf>,
    script_mcp: bool,
    stop: CancellationToken,
) {
    let (rd, mut wr) = stream.into_split();
    let mut lines = BufReader::new(rd);
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<FromDaemon>();
    let writer = tokio::spawn(async move {
        while let Some(m) = out_rx.recv().await {
            let mut line = serde_json::to_vec(&m).expect("daemon messages serialize");
            line.push(b'\n');
            if wr.write_all(&line).await.is_err() {
                break;
            }
        }
    });

    let mut buf = Vec::new();
    let hello = tokio::time::timeout(HELLO_TIMEOUT, read_line(&mut lines, &mut buf))
        .await
        .unwrap_or(None);
    if let Some(Ok(ToDaemon::ScriptHello)) = hello {
        serve_script(
            lines, buf, out_tx, writer, peer, link, attacher, script_mcp, stop,
        )
        .await;
        return;
    }
    let token = match hello {
        Some(Ok(ToDaemon::Hello {
            token,
            protocol_version,
            client,
        })) => match link.mcp().session_for(&token) {
            Some(sid) if !from_the_agent(&link, sid, peer).await => {
                let _ = out_tx.send(refused(
                    error_code::UNAUTHORIZED,
                    "this process is not part of the session's agent",
                ));
                None
            }
            Some(sid) => {
                tracing::info!(session_id = %sid, ?protocol_version, client = %client.unwrap_or_default(), "mcp server connected");
                let _ = out_tx.send(FromDaemon::Ready);
                Some(token)
            }
            None => match by_ancestry(&link, peer).await {
                // An ACP agent started its server with the env of an earlier start (SPEC §8.2):
                // its token is stale, the agent it runs in is not.
                Some((sid, current)) => {
                    tracing::info!(session_id = %sid, ?protocol_version, client = %client.unwrap_or_default(), "mcp server connected with a stale token: the session is its agent's");
                    let _ = out_tx.send(FromDaemon::Ready);
                    Some(current.expose().to_string())
                }
                None => {
                    tracing::warn!("mcp socket: a token of no running session refused");
                    let _ = out_tx.send(refused(
                        error_code::UNAUTHORIZED,
                        "the session token is not one of a session this worker runs",
                    ));
                    None
                }
            },
        },
        Some(Ok(_)) => {
            let _ = out_tx.send(refused(error_code::INVALID_ARGS, "hello expected"));
            None
        }
        Some(Err(why)) => {
            let _ = out_tx.send(refused(error_code::INVALID_ARGS, why));
            None
        }
        None => None,
    };
    let Some(token) = token else {
        drop(out_tx);
        let _ = writer.await;
        return;
    };

    // SPEC 0.311: the MCP server lists `hqc_react` anew when the hub changes the reactions.
    let watch = link.mcp().session_for(&token).map(|sid| {
        let (_, mut rx) = link.mcp().reactions(sid);
        let out = out_tx.clone();
        tokio::spawn(async move {
            while rx.changed().await.is_ok() {
                if out.send(FromDaemon::ToolsChanged).is_err() {
                    break;
                }
            }
        })
    });
    // The connection's call ids -> `request_id`s of open calls.
    let open: Arc<std::sync::Mutex<HashMap<u64, Uuid>>> = Arc::default();
    // Calls still being prepared on the worker (an upload): no `mcp.call` yet.
    let preparing: Arc<std::sync::Mutex<HashMap<u64, tokio::task::AbortHandle>>> = Arc::default();
    loop {
        let msg = tokio::select! {
            _ = stop.cancelled() => break,
            m = read_line(&mut lines, &mut buf) => m,
        };
        match msg {
            None => break,
            Some(Err(why)) => {
                tracing::warn!("mcp socket: {why}");
                break;
            }
            Some(Ok(ToDaemon::Hello { .. } | ToDaemon::ScriptHello)) => {
                tracing::warn!("mcp socket: a second hello");
                break;
            }
            Some(Ok(ToDaemon::Cancel { id })) => {
                if let Some(h) = preparing.lock().unwrap().remove(&id) {
                    tracing::info!(
                        call = id,
                        "mcp call cancelled by the runtime before it was sent"
                    );
                    h.abort();
                }
                let rid = open.lock().unwrap().remove(&id);
                if let Some(rid) = rid {
                    tracing::info!(request_id = %rid, "mcp call cancelled by the runtime");
                    link.mcp_cancel(rid, cancel_reason::CANCELLED);
                }
            }
            Some(Ok(ToDaemon::Upstream {
                id,
                server,
                method,
                params,
            })) => {
                let fail = |e: McpError| {
                    let _ = out_tx.send(FromDaemon::Result {
                        id,
                        result: None,
                        error: Some(e),
                    });
                };
                let Some(sid) = link.mcp().session_for(&token) else {
                    fail(McpError::new(
                        error_code::UNAUTHORIZED,
                        "the session's agent no longer runs",
                    ));
                    continue;
                };
                if !link.mcp().has_upstream(sid, &server) {
                    fail(McpError::new(
                        error_code::NOT_FOUND,
                        format!("the session's agent was not started with the hub's MCP server {server}"),
                    ));
                    continue;
                }
                if !matches!(method.as_str(), "initialize" | "tools/list" | "tools/call") {
                    fail(McpError::new(
                        error_code::INVALID_ARGS,
                        format!("{method} is not relayed"),
                    ));
                    continue;
                }
                let size = serde_json::to_vec(&params).map(|v| v.len()).unwrap_or(0);
                if size > MAX_ARGS {
                    fail(McpError::new(
                        error_code::INVALID_ARGS,
                        format!("arguments are {size} bytes, more than {MAX_ARGS}"),
                    ));
                    continue;
                }
                let (rid, rx) = match link.mcp_upstream(sid, &server, &method, params, false, None)
                {
                    Ok(c) => c,
                    Err(e) => {
                        fail(e);
                        continue;
                    }
                };
                tracing::info!(session_id = %sid, request_id = %rid, %server, %method, "mcp upstream");
                open.lock().unwrap().insert(id, rid);
                tokio::spawn(answer_upstream(
                    attacher.clone(),
                    out_tx.clone(),
                    open.clone(),
                    id,
                    rx,
                ));
            }
            Some(Ok(ToDaemon::Local { id, server })) => {
                let out = out_tx.clone();
                let (link, launcher, token) = (link.clone(), launcher.clone(), token.clone());
                tokio::spawn(async move {
                    let (result, error) =
                        match local_spec(&link, &token, peer, launcher.as_deref(), &server).await {
                            Ok(r) => (Some(r), None),
                            Err(e) => (None, Some(e)),
                        };
                    let _ = out.send(FromDaemon::Result { id, result, error });
                });
            }
            Some(Ok(ToDaemon::Reactions { id })) => {
                let result = link
                    .mcp()
                    .session_for(&token)
                    .and_then(|sid| link.mcp().reactions(sid).0)
                    .map_or(serde_json::Value::Null, |r| {
                        serde_json::to_value(r).unwrap_or_default()
                    });
                let _ = out_tx.send(FromDaemon::Result {
                    id,
                    result: Some(result),
                    error: None,
                });
            }
            Some(Ok(ToDaemon::LocalFailed {
                server,
                code,
                detail,
            })) => {
                if let Some(sid) = link.mcp().session_for(&token) {
                    local_failed(&link, sid, &server, &code, &detail);
                }
            }
            Some(Ok(ToDaemon::Call { id, tool, args })) => {
                let fail = |code: &str, message: String| {
                    let _ = out_tx.send(FromDaemon::Result {
                        id,
                        result: None,
                        error: Some(McpError::new(code, message)),
                    });
                };
                let Some(sid) = link.mcp().session_for(&token) else {
                    fail(
                        error_code::UNAUTHORIZED,
                        "the session's agent no longer runs".into(),
                    );
                    continue;
                };
                let size = serde_json::to_vec(&args).map(|v| v.len()).unwrap_or(0);
                if size > MAX_ARGS {
                    fail(
                        error_code::INVALID_ARGS,
                        format!("arguments are {size} bytes, more than {MAX_ARGS}"),
                    );
                    continue;
                }
                // Files to upload first: `hqc_attach`'s, `files` of a message (T41), the archive
                // of `hqc_publish`.
                let files = (tool == hqc_proto::mcp::SEND || tool == hqc_proto::mcp::ASK)
                    && args.get("files").is_some();
                let publish = tool == hqc_proto::mcp::PUBLISH;
                let card = tool == hqc_proto::mcp::CARD;
                if tool == hqc_proto::mcp::ATTACH || files || publish || card {
                    let (Some(folders), Some(home)) =
                        (link.mcp().folders(sid), link.mcp().card_home(sid))
                    else {
                        fail(
                            error_code::UNAVAILABLE,
                            "the session's agent no longer runs".into(),
                        );
                        continue;
                    };
                    let (link, attacher, out) = (link.clone(), attacher.clone(), out_tx.clone());
                    let (open, prep) = (open.clone(), preparing.clone());
                    // Held until the task is registered, so that it cannot finish first.
                    let mut g = preparing.lock().unwrap();
                    let task = tokio::spawn(async move {
                        let args = if files {
                            attacher
                                .prepare_files(sid, &folders, args)
                                .await
                                .map(|a| (a, None))
                        } else if publish {
                            attacher
                                .prepare_publish(sid, &folders, args)
                                .await
                                .map(|a| (a, None))
                        } else if card {
                            attacher
                                .prepare_card(sid, &folders, &home, args)
                                .await
                                .map(|(a, run)| (a, Some(run)))
                        } else {
                            attacher
                                .prepare(sid, &folders, args)
                                .await
                                .map(|a| (a, None))
                        };
                        // Held until the call is in `open`: an EOF meanwhile then sees it.
                        let mut p = prep.lock().unwrap();
                        if p.remove(&id).is_none() {
                            return;
                        }
                        match args {
                            Ok((args, run)) => {
                                send_call(&link, &attacher, &out, &open, sid, id, &tool, args, run)
                            }
                            Err(e) => {
                                let _ = out.send(FromDaemon::Result {
                                    id,
                                    result: None,
                                    error: Some(e),
                                });
                            }
                        }
                    });
                    g.insert(id, task.abort_handle());
                    continue;
                }
                send_call(&link, &attacher, &out_tx, &open, sid, id, &tool, args, None);
            }
        }
    }
    for (_, h) in preparing.lock().unwrap().drain() {
        h.abort();
    }
    // It holds a sender of the connection: the writer ends only without it.
    if let Some(w) = watch {
        w.abort();
    }
    // EOF (the MCP process exited) or stop: the calls still open die with it.
    let left: Vec<Uuid> = open.lock().unwrap().drain().map(|(_, r)| r).collect();
    for rid in left {
        tracing::info!(request_id = %rid, "mcp server gone with the call open");
        link.mcp_cancel(rid, cancel_reason::EOF);
    }
    drop(out_tx);
    let _ = writer.await;
}

/// Waits for the hub's answer to the relayed request `id` and hands it back over the
/// connection, unless the runtime cancelled the request meanwhile (SPEC 0.235).
async fn answer_upstream(
    attacher: Attacher,
    out: mpsc::UnboundedSender<FromDaemon>,
    open: Arc<std::sync::Mutex<HashMap<u64, Uuid>>>,
    id: u64,
    rx: tokio::sync::oneshot::Receiver<super::Outcome>,
) {
    // A cancelled call's sender is dropped: no answer goes back (MCP).
    let Ok(outcome) = rx.await else { return };
    let outcome = match outcome {
        Ok(answer) => upstream_result(&attacher, answer).await,
        Err(e) => Err(e),
    };
    if open.lock().unwrap().remove(&id).is_none() {
        return;
    }
    let (result, error) = match outcome {
        Ok(r) => (Some(r), None),
        Err(e) => (None, Some(e)),
    };
    let _ = out.send(FromDaemon::Result { id, result, error });
}

/// The session a script connection belongs to and how (SPEC 0.321), or why it is refused: the
/// worker lets no scripts in, the peer is not known, it is no process of an agent or a card's
/// script, or its agent runs in a runtime scripts are not served in.
fn script_session(
    link: &HubLink,
    peer: Option<super::procs::Proc>,
    enabled: bool,
) -> Result<(Uuid, super::ScriptSource), McpError> {
    use super::ScriptSource;
    let refuse = |m: &str| McpError::new(error_code::UNAUTHORIZED, m);
    if !enabled {
        return Err(refuse(
            "scripts may not call MCP servers on this worker: `script_mcp` is not on in its \
             worker.toml",
        ));
    }
    let Some(peer) = peer else {
        return Err(refuse("the peer's pid is unknown"));
    };
    // The nearest ancestor that is a session's agent or a card's script decides.
    // A card's script shell is the worker's own child, its number kept until it is reaped.
    let found = super::procs::ancestors(peer).into_iter().find_map(|p| {
        link.mcp()
            .session_of_agent(p)
            .map(|sid| (sid, ScriptSource::Agent))
            .or_else(|| {
                link.cards()
                    .script_session(p.pid)
                    .map(|(sid, cap)| (sid, ScriptSource::Card { cap }))
            })
    });
    let Some((sid, source)) = found else {
        tracing::warn!(
            peer = peer.pid,
            "mcp socket: a script outside every session's agent and card refused"
        );
        return Err(refuse(
            "this process is not part of a session's agent or of a live card's script (a \
             process whose parent shell exited, as `cmd &` after the Bash call ended, `setsid -f` \
             or a double fork leave it, is not)",
        ));
    };
    let claude_code = link.mcp().hub_start_of(sid).is_some_and(|s| s.claude_code);
    if source == ScriptSource::Agent && !claude_code {
        return Err(refuse(
            "a script of the agent is served only in a Claude Code session: not supported for \
             this runtime",
        ));
    }
    Ok((sid, source))
}

/// A script connection (SPEC 0.321), after [`ToDaemon::ScriptHello`]: it gets the relay of the
/// hub's MCP servers of its session and nothing else.
#[allow(clippy::too_many_arguments)]
async fn serve_script(
    mut lines: BufReader<tokio::net::unix::OwnedReadHalf>,
    mut buf: Vec<u8>,
    out_tx: mpsc::UnboundedSender<FromDaemon>,
    writer: tokio::task::JoinHandle<()>,
    peer: Option<super::procs::Proc>,
    link: HubLink,
    attacher: Attacher,
    enabled: bool,
    stop: CancellationToken,
) {
    let (sid, source) = match script_session(&link, peer, enabled) {
        Ok(found) => found,
        Err(error) => {
            let _ = out_tx.send(FromDaemon::Refused { error });
            drop(out_tx);
            let _ = writer.await;
            return;
        }
    };
    tracing::info!(session_id = %sid, ?source, "mcp script connected");
    let _ = out_tx.send(FromDaemon::Ready);
    let open: Arc<std::sync::Mutex<HashMap<u64, Uuid>>> = Arc::default();
    // Dropped with the connection: a call still waiting to be decided ends with it.
    let mut requests = tokio::task::JoinSet::new();
    loop {
        let msg = tokio::select! {
            _ = stop.cancelled() => break,
            m = read_line(&mut lines, &mut buf) => m,
        };
        match msg {
            None => break,
            Some(Err(why)) => {
                tracing::warn!("mcp socket: {why}");
                break;
            }
            Some(Ok(ToDaemon::Upstream {
                id,
                server,
                method,
                params,
            })) => {
                // The proof is the process's place now: an agent or a card that is gone, or
                // replaced, no longer vouches for it.
                if script_session(&link, peer, enabled).ok() != Some((sid, source)) {
                    let _ = out_tx.send(FromDaemon::Result {
                        id,
                        result: None,
                        error: Some(McpError::new(
                            error_code::UNAUTHORIZED,
                            "this process is no longer part of the session's agent or of the \
                             live card's script it connected as",
                        )),
                    });
                    break;
                }
                requests.spawn(script_request(
                    link.clone(),
                    attacher.clone(),
                    out_tx.clone(),
                    open.clone(),
                    (sid, source),
                    (peer, enabled),
                    (id, server, method, params),
                ));
            }
            Some(Ok(_)) => {
                let _ = out_tx.send(refused(
                    error_code::INVALID_ARGS,
                    "a script connection takes MCP server requests only",
                ));
                break;
            }
        }
    }
    drop(requests);
    // The calls still open die with the connection.
    let left: Vec<Uuid> = open.lock().unwrap().drain().map(|(_, r)| r).collect();
    for rid in left {
        tracing::info!(request_id = %rid, "mcp script gone with the call open");
        link.mcp_cancel(rid, cancel_reason::EOF);
    }
    drop(out_tx);
    let _ = writer.await;
}

/// One request of a script: checked, for `tools/call` decided by the session's task, then
/// relayed to the hub (SPEC 0.321).
async fn script_request(
    link: HubLink,
    attacher: Attacher,
    out: mpsc::UnboundedSender<FromDaemon>,
    open: Arc<std::sync::Mutex<HashMap<u64, Uuid>>>,
    (sid, source): (Uuid, super::ScriptSource),
    (peer, enabled): (Option<super::procs::Proc>, bool),
    (id, server, method, params): (u64, String, String, serde_json::Value),
) {
    let fail = |e: McpError| {
        let _ = out.send(FromDaemon::Result {
            id,
            result: None,
            error: Some(e),
        });
    };
    let Some(start) = link.mcp().hub_start_of(sid) else {
        return fail(McpError::new(
            error_code::UNAUTHORIZED,
            "the session is not known to this worker",
        ));
    };
    if !start.upstreams.contains(&server) {
        let why = if server == "hqc" {
            "the hqc tools are not reachable from a script".to_string()
        } else if link
            .mcp()
            .local(sid)
            .is_some_and(|l| l.servers.iter().any(|s| s.name == server))
        {
            format!(
                "{server} is a server of this machine: a script reaches the hub's MCP servers only"
            )
        } else {
            format!("the session was not given the hub's MCP server {server}")
        };
        return fail(McpError::new(error_code::NOT_FOUND, why));
    }
    if !matches!(method.as_str(), "initialize" | "tools/list" | "tools/call") {
        return fail(McpError::new(
            error_code::INVALID_ARGS,
            format!("{method} is not relayed"),
        ));
    }
    let size = serde_json::to_vec(&params).map(|v| v.len()).unwrap_or(0);
    if size > MAX_ARGS {
        return fail(McpError::new(
            error_code::INVALID_ARGS,
            format!("arguments are {size} bytes, more than {MAX_ARGS}"),
        ));
    }
    // What a `tools/call` is written into the chat with, once the hub has answered it.
    let mut line = None;
    if method == "tools/call" {
        let Some(tool) = params.get("name").and_then(|n| n.as_str()) else {
            return fail(McpError::new(
                error_code::INVALID_ARGS,
                "tools/call takes a tool `name`",
            ));
        };
        let args = params
            .get("arguments")
            .cloned()
            .filter(|a| !a.is_null())
            .unwrap_or_else(|| serde_json::json!({}));
        let (reply, decided) = tokio::sync::oneshot::channel();
        let shown = (format!("mcp__{server}__{tool}"), args.clone());
        let ask = super::ScriptAsk {
            source,
            server: server.clone(),
            tool: tool.to_string(),
            args,
            reply,
        };
        let sent = link.mcp().script_asker(sid).map(|tx| tx.send(ask));
        if !matches!(sent, Some(Ok(()))) {
            return fail(McpError::new(
                error_code::UNAVAILABLE,
                "the session's task is gone",
            ));
        }
        match decided.await {
            Ok(Ok(why)) => line = Some((shown, why)),
            Ok(Err(e)) => return fail(e),
            Err(_) => {
                return fail(McpError::new(
                    error_code::UNAVAILABLE,
                    "the session ended before the call was decided",
                ))
            }
        }
    }
    // The call may have waited behind a card: the process that made it is still to be the
    // session's agent or the card's script when the owner answers.
    if script_session(&link, peer, enabled).ok() != Some((sid, source)) {
        return fail(McpError::new(
            error_code::UNAUTHORIZED,
            "this process is no longer part of the session's agent or of the live card's script \
             it connected as",
        ));
    }
    // The hub stores the line when it dispatches the call, after its own limits: a call it refuses
    // leaves none, one it sent to the server leaves one whatever becomes of the connection.
    let text = line.map(|((tool, args), why)| super::script_call_line(source, &tool, &args, &why));
    let (rid, rx) = match link.mcp_upstream(sid, &server, &method, params, true, text) {
        Ok(c) => c,
        Err(e) => return fail(e),
    };
    tracing::info!(session_id = %sid, request_id = %rid, %server, %method, "mcp upstream of a script");
    open.lock().unwrap().insert(id, rid);
    answer_upstream(attacher, out, open, id, rx).await;
}

/// The resolved spec of the session's local MCP server `server` for its launcher (iteration
/// 9), as JSON; its values are read from Vaultwarden now. A failure also goes into the chat.
async fn local_spec(
    link: &HubLink,
    token: &str,
    peer: Option<super::procs::Proc>,
    launcher: Option<&Path>,
    server: &str,
) -> Result<serde_json::Value, McpError> {
    let Some(sid) = link.mcp().session_for(token) else {
        return Err(McpError::new(
            error_code::UNAUTHORIZED,
            "the session's agent no longer runs",
        ));
    };
    let local = link.mcp().local(sid);
    let Some(local) = local.filter(|l| l.servers.iter().any(|s| s.name == server)) else {
        return Err(McpError::new(
            error_code::NOT_FOUND,
            format!("the session's agent was not started with the local MCP server {server}"),
        ));
    };
    // The values are secrets: they go to the worker's own launcher, not by accident to another
    // program of the agent that read the token off the CLI's command line. Not a boundary: an
    // agent of the same OS user can still read the running server's environment.
    let ours = match (peer, launcher) {
        (Some(p), Some(program)) => p.alive() && super::procs::runs(p.pid, program),
        _ => false,
    };
    if !ours {
        tracing::warn!(session_id = %sid, %server, ?peer, "mcp socket: a local server's spec asked for by a program that is not the worker's launcher; refused");
        return Err(McpError::new(
            error_code::UNAUTHORIZED,
            "a local MCP server's spec goes to the worker's launcher only",
        ));
    }
    let Some(folders) = link.mcp().folders(sid) else {
        return Err(McpError::new(
            error_code::UNAVAILABLE,
            "the session's agent no longer runs",
        ));
    };
    match super::local::resolve(&local, server, &folders.workdir, sid).await {
        Ok(spec) => {
            tracing::info!(session_id = %sid, %server, environment = %local.environment, "local mcp server started");
            serde_json::to_value(&spec)
                .map_err(|e| McpError::new(error_code::INTERNAL, e.to_string()))
        }
        Err(why) => {
            local_failed(link, sid, server, super::local::MCP_SERVER_FAILED, &why);
            Err(McpError::new(error_code::UNAVAILABLE, why))
        }
    }
}

/// A local MCP server of session `sid` failed: the worker's log and a `system` line in the
/// chat (iteration 9). The text is the daemon's; of the launcher's `detail` only one line of
/// printable characters is kept.
fn local_failed(link: &HubLink, sid: Uuid, server: &str, code: &str, detail: &str) {
    let Some(local) = link.mcp().local(sid) else {
        return;
    };
    if !local.servers.iter().any(|s| s.name == server) {
        return;
    }
    let detail: String = detail
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(1000)
        .collect();
    let text = match code {
        super::local::MCP_SERVER_FAILED => {
            format!("The MCP server {server} of this machine could not start: {detail}")
        }
        super::local::MCP_TOOLS_CHANGED => format!(
            "The MCP server {server} is off: its tools changed since they were approved \
             ({detail}). Check the change on the worker's machine and approve it there with \
             `hqc-worker mcp approve {}`",
            super::pins::key(&local.environment, server)
        ),
        _ => return,
    };
    tracing::warn!(session_id = %sid, %server, environment = %local.environment, %code, "local mcp server failed: {detail}");
    let ev = crate::adapter::new_event(
        sid,
        hqc_proto::event::Author::System,
        hqc_proto::event::EventKind::System {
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
        },
    );
    if let Err(e) = link.event(ev) {
        tracing::error!(session_id = %sid, "outbox write failed: {e:#}");
    }
}

/// Sends `mcp.call` for the connection's call `id` and hands its `mcp.result` back; the files
/// of an `hqc_ask` reply are downloaded first (T41). `card`: the script of an `hqc_card` call,
/// run once the hub's answer allows it.
#[allow(clippy::too_many_arguments)]
fn send_call(
    link: &HubLink,
    attacher: &Attacher,
    out_tx: &mpsc::UnboundedSender<FromDaemon>,
    open: &Arc<std::sync::Mutex<HashMap<u64, Uuid>>>,
    sid: Uuid,
    id: u64,
    tool: &str,
    args: serde_json::Value,
    card: Option<super::card::CardRun>,
) {
    let fail = |code: &str, message: &str| {
        let _ = out_tx.send(FromDaemon::Result {
            id,
            result: None,
            error: Some(McpError::new(code, message)),
        });
    };
    let (rid, rx) = match link.mcp_call(sid, tool, args) {
        Ok(Some(c)) => c,
        Ok(None) => {
            return fail(
                error_code::UNAVAILABLE,
                "the session's agent no longer runs",
            )
        }
        Err(e) => {
            tracing::error!(session_id = %sid, "mcp call not queued: {e:#}");
            return fail(error_code::INTERNAL, "the worker could not queue the call");
        }
    };
    tracing::info!(session_id = %sid, request_id = %rid, %tool, "mcp call");
    open.lock().unwrap().insert(id, rid);
    let (out, open) = (out_tx.clone(), open.clone());
    let (link, attacher, ask) = (link.clone(), attacher.clone(), tool == hqc_proto::mcp::ASK);
    tokio::spawn(async move {
        // A cancelled call's sender is dropped: no answer goes back (MCP).
        let Ok(mut outcome) = rx.await else { return };
        if let (true, Ok(r)) = (ask, &mut outcome) {
            if r.get("files").is_some() {
                match link.mcp().folders(sid) {
                    Some(f) => *r = attacher.reply_files(&f, rid, r.take()).await,
                    // The agent is gone, and its call with it.
                    None => return,
                }
            }
        }
        // The call is no longer open for a cancel: what it was answered with is carried out.
        if open.lock().unwrap().remove(&id).is_none() {
            return;
        }
        if let (Some(card), Ok(answer)) = (card, &mut outcome) {
            let answer = answer.take();
            outcome = super::card::run(&link, sid, rid, card, answer).await;
        }
        let (result, error) = match outcome {
            Ok(r) => (Some(r), None),
            Err(e) => (None, Some(e)),
        };
        let _ = out.send(FromDaemon::Result { id, result, error });
    });
}

/// The server's JSON-RPC result from the hub's answer to `mcp.upstream` (SPEC 0.235): carried
/// in the frame, or downloaded from the artifact the hub stored it as and checked against its
/// sha256.
async fn upstream_result(
    attacher: &Attacher,
    answer: serde_json::Value,
) -> Result<serde_json::Value, McpError> {
    use hqc_proto::frame::UpstreamAnswer;
    let bad = |m: String| McpError::new(error_code::MCP_UNAVAILABLE, m);
    match serde_json::from_value::<UpstreamAnswer>(answer)
        .map_err(|e| bad(format!("the hub's answer is not an upstream result: {e}")))?
    {
        UpstreamAnswer::Upstream(v) => Ok(v),
        UpstreamAnswer::UpstreamArtifact(a) => {
            let max = hqc_proto::mcp::UPSTREAM_MAX as u64;
            let bytes = attacher
                .client
                .fetch_bytes(a.id, max)
                .await
                .map_err(|e| bad(format!("the large result could not be fetched: {e}")))?;
            use sha2::Digest;
            let got: String = sha2::Sha256::digest(&bytes)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            if bytes.len() as u64 != a.size || got != a.sha256 {
                return Err(bad("the large result came damaged".into()));
            }
            serde_json::from_slice(&bytes)
                .map_err(|e| bad(format!("the large result is not JSON: {e}")))
        }
    }
}

/// The next message; `None` at EOF, `Err` for a line too long or not a message.
async fn read_line<R: tokio::io::AsyncBufRead + Unpin>(
    r: &mut R,
    buf: &mut Vec<u8>,
) -> Option<Result<ToDaemon, String>> {
    buf.clear();
    let mut limited = (&mut *r).take(MAX_LINE as u64 + 1);
    match limited.read_until(b'\n', buf).await {
        Ok(0) => None,
        Ok(_) if buf.len() > MAX_LINE => Some(Err(format!("a line over {MAX_LINE} bytes"))),
        Ok(_) => Some(serde_json::from_slice(buf).map_err(|e| format!("not a message: {e}"))),
        Err(e) => Some(Err(format!("read: {e}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn one_socket_per_daemon() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("home/mcp.sock");
        let s = McpSocket::bind(&path).unwrap();
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        let err = McpSocket::bind(&path).err().unwrap().to_string();
        assert!(err.contains("another worker daemon"), "{err}");
        drop(s);
        assert!(!path.exists(), "removed when the daemon stops");
        // A file left by a daemon that died is replaced.
        std::fs::write(&path, b"").unwrap();
        let _s = McpSocket::bind(&path).unwrap();
    }
}
