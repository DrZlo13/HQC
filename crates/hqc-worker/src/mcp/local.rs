//! The MCP servers of the machine (iteration 9, T71, T71a): `hqc-worker mcp --local <name>`.
//!
//! ```text
//! CLI --stdio--> `hqc-worker mcp --local figma` --stdio--> the program (or --HTTP--> url)
//!                       |
//!                       +--unix socket--> daemon: the resolved spec, failures for the chat
//! ```
//!
//! An environment's `[environments.<env>.mcp_servers.<name>]` goes into the CLI's
//! `--mcp-config` as this launcher, never as the program itself: the values of its `env` and
//! `headers`, a Vaultwarden one read with `rbw` at every start, would otherwise be on the
//! CLI's command line. The launcher authenticates on the daemon's socket as the hqc server
//! does (the session token, a process inside the session's agent) and asks for the spec of
//! one server of its session ([`super::ToDaemon::Local`]); the daemon also checks that the
//! peer runs the worker's own binary, a guard against accidents: an agent of the same OS user
//! can still read what a server was given (its process environment, `rbw` itself).
//! The daemon resolves it ([`resolve`]): the program as an absolute path (from the daemon's
//! `PATH`), its environment (the child allowlist without `CLAUDE_*`/`ANTHROPIC_*`, then the
//! server's `env`, then `HQC_SESSION_ID`), its working folder (the session's, unless `cwd`), or
//! the URL and headers. The spec is never logged or printed.
//!
//! The launcher then passes the messages between the CLI and the server as they are. A server
//! that cannot start (a missing program, a value Vaultwarden did not give) says so in a
//! `system` line `mcp_server_failed`.
//!
//! `http` is Streamable HTTP: every message is a `POST` with the headers, `Mcp-Session-Id` and
//! `MCP-Protocol-Version` once the server named them; an answer is JSON or an event stream,
//! whose messages all go to the CLI. Requests of the server outside an answer (the optional
//! `GET` stream) are not listened to. Redirects are not followed, so the headers go nowhere
//! else.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Context;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;
use uuid::Uuid;

use super::{FromDaemon, ToDaemon, MAX_LINE};
use crate::config::{LocalMcp, LocalMcpTransport, McpValue};

/// `system.code`: a local MCP server could not start (iteration 9).
pub const MCP_SERVER_FAILED: &str = "mcp_server_failed";

/// Longest message between the launcher and the server or the CLI.
const MAX_MESSAGE: usize = 16 * 1024 * 1024;
/// How long a program that lost its stdin has to exit before it is killed.
const EXIT_GRACE: Duration = Duration::from_secs(2);

/// What the daemon gives the launcher. Holds secrets: no `Debug`, never logged or printed.
#[derive(Clone, Serialize, Deserialize)]
pub struct LocalSpec {
    pub name: String,
    pub transport: Resolved,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Resolved {
    Stdio {
        /// Absolute.
        command: PathBuf,
        args: Vec<String>,
        /// The whole environment of the program.
        env: Vec<(String, String)>,
        cwd: PathBuf,
    },
    Http {
        url: String,
        headers: Vec<(String, String)>,
    },
}

/// The environment a local server's program starts with before its own `env`: the child
/// allowlist of §8.1 without the variables of Claude Code and the Anthropic API, which are
/// no business of another program.
pub fn base_env() -> Vec<(String, String)> {
    crate::adapter::claude_code::child_env(std::env::vars())
        .into_iter()
        .filter(|(k, _)| !k.starts_with("CLAUDE_") && !k.starts_with("ANTHROPIC_"))
        .collect()
}

/// `command` as an absolute path: as written when it is one, else the first executable file
/// of that name in `path` (a `PATH` value).
#[cfg(unix)]
pub fn find_program(command: &str, path: Option<&str>) -> Result<PathBuf, String> {
    use std::os::unix::fs::PermissionsExt;
    let runnable = |p: &Path| {
        std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    };
    if command.contains('/') {
        let p = PathBuf::from(command);
        return if runnable(&p) {
            Ok(p)
        } else {
            Err(format!(
                "the program {command} is missing or not executable"
            ))
        };
    }
    std::env::split_paths(path.unwrap_or(""))
        .filter(|d| d.is_absolute())
        .map(|d| d.join(command))
        .find(|p| runnable(p))
        .ok_or_else(|| format!("the program {command} is not found in PATH"))
}

/// `command` as an absolute path: as written when it is one, else the first file of that name
/// in `path` (a `PATH` value), with each extension of `PATHEXT` (`.COM;.EXE;.BAT;.CMD` when
/// unset) when the name has none of them, as `cmd` looks a program up.
#[cfg(windows)]
pub fn find_program(command: &str, path: Option<&str>) -> Result<PathBuf, String> {
    let exts: Vec<String> = std::env::var("PATHEXT")
        .unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into())
        .split(';')
        .filter(|e| !e.is_empty())
        .map(|e| e.to_ascii_lowercase())
        .collect();
    let has_ext = |p: &Path| {
        p.extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| exts.contains(&format!(".{}", e.to_ascii_lowercase())))
    };
    let candidates = |p: PathBuf| -> Vec<PathBuf> {
        if has_ext(&p) {
            vec![p]
        } else {
            exts.iter()
                .map(|e| {
                    let mut s = p.clone().into_os_string();
                    s.push(e);
                    PathBuf::from(s)
                })
                .collect()
        }
    };
    let runnable = |p: &Path| std::fs::metadata(p).is_ok_and(|m| m.is_file());
    if command.contains(['/', '\\']) {
        return candidates(PathBuf::from(command))
            .into_iter()
            .find(|p| runnable(p))
            .ok_or_else(|| format!("the program {command} is missing or not executable"));
    }
    std::env::split_paths(path.unwrap_or(""))
        .filter(|d| d.is_absolute())
        .flat_map(|d| candidates(d.join(command)))
        .find(|p| runnable(p))
        .ok_or_else(|| format!("the program {command} is not found in PATH"))
}

/// `program` as it is to be started with the environment `env`. On Windows a bare name is looked
/// up in the `PATH` of `env` ([`find_program`]): the system adds only `.exe` to it, and npm's
/// `claude` is a `claude.cmd`. That one gives way to the `claude.exe` it runs: a batch file takes
/// no argument with a line break, as an agent's system prompt may have, and no command line over
/// 8191 characters. A name that is not found stays, and the start reports it.
pub fn startable(program: &Path, env: &[(String, String)]) -> PathBuf {
    if !cfg!(windows) {
        return program.to_path_buf();
    }
    let path = env.iter().find(|(k, _)| crate::sys::same_var(k, "PATH"));
    let found = program
        .to_str()
        .and_then(|p| find_program(p, path.map(|(_, v)| v.as_str())).ok())
        .unwrap_or_else(|| program.to_path_buf());
    let is_npm = found
        .file_name()
        .is_some_and(|n| n.eq_ignore_ascii_case("claude.cmd"));
    let exe = found.with_file_name(r"node_modules\@anthropic-ai\claude-code\bin\claude.exe");
    if is_npm && exe.is_file() {
        exe
    } else {
        found
    }
}

async fn value(v: &McpValue, rbw: &Path, what: &str) -> Result<String, String> {
    match v {
        McpValue::Plain(s) => Ok(s.expose().to_string()),
        McpValue::Vault(r) => crate::vault::read_for(rbw, &r.entry, r.field.as_deref(), false)
            .await
            .map_err(|e| {
                format!(
                    "{what} could not be read from Vaultwarden entry {}: {e:#}",
                    r.entry
                )
            }),
    }
}

/// The variable that names the session a stdio server runs for (its id). A server's `env` cannot
/// set it: `HQC_*` names are refused there (`config::check_var_name`).
pub const SESSION_ID_ENV: &str = "HQC_SESSION_ID";

/// The daemon's half: the spec of server `name` of `local` for session `session_id` working in
/// `workdir`, its Vaultwarden values read now. `Err` says why, without a value.
pub async fn resolve(
    local: &LocalMcp,
    name: &str,
    workdir: &Path,
    session_id: Uuid,
) -> Result<LocalSpec, String> {
    let Some(server) = local.servers.iter().find(|s| s.name == name) else {
        return Err(format!(
            "{name} is not an MCP server of the environment {}",
            local.environment
        ));
    };
    let transport = match &server.transport {
        LocalMcpTransport::Stdio {
            command,
            args,
            env,
            cwd,
        } => {
            let mut all = base_env();
            let path = all
                .iter()
                .find(|(k, _)| crate::sys::same_var(k, "PATH"))
                .map(|(_, v)| v.clone());
            let command = find_program(command, path.as_deref())?;
            for (k, v) in env {
                let v = value(v, &local.rbw, &format!("env.{k}")).await?;
                all.retain(|(x, _)| !crate::sys::same_var(x, k));
                all.push((k.clone(), v));
            }
            all.push((SESSION_ID_ENV.to_string(), session_id.to_string()));
            let cwd = cwd.clone().unwrap_or_else(|| workdir.to_path_buf());
            if !cwd.is_dir() {
                return Err(format!("the folder {} is missing", cwd.display()));
            }
            Resolved::Stdio {
                command,
                args: args.clone(),
                env: all,
                cwd,
            }
        }
        LocalMcpTransport::Http { url, headers } => {
            let mut all = Vec::new();
            for (k, v) in headers {
                let v = value(v, &local.rbw, &format!("headers.{k}")).await?;
                if v.contains(['\r', '\n']) {
                    return Err(format!("the value of headers.{k} has a line break"));
                }
                all.push((k.clone(), v));
            }
            Resolved::Http {
                url: url.clone(),
                headers: all,
            }
        }
    };
    Ok(LocalSpec {
        name: name.to_string(),
        transport,
    })
}

/// The launcher's connection to the daemon.
pub struct Daemon {
    rd: BufReader<tokio::io::ReadHalf<super::ipc::Stream>>,
    wr: tokio::io::WriteHalf<super::ipc::Stream>,
    server: String,
}

impl Daemon {
    async fn connect(socket: &Path, token: Option<String>, server: &str) -> anyhow::Result<Self> {
        let token = token.with_context(|| format!("{} is not set", super::TOKEN_ENV))?;
        let stream = super::ipc::connect(socket)
            .await
            .context("the hqc worker daemon is not reachable")?;
        let (rd, wr) = tokio::io::split(stream);
        let mut d = Self {
            rd: BufReader::new(rd),
            wr,
            server: server.to_string(),
        };
        d.send(&ToDaemon::Hello {
            token,
            protocol_version: None,
            client: Some(json!({"name": "hqc-worker mcp --local", "server": server})),
        })
        .await?;
        match d.read().await? {
            FromDaemon::Ready => Ok(d),
            FromDaemon::Refused { error } => {
                anyhow::bail!("the daemon refused: {}: {}", error.code, error.message)
            }
            _ => anyhow::bail!("the daemon did not answer"),
        }
    }

    async fn send(&mut self, m: &ToDaemon) -> anyhow::Result<()> {
        let mut line = serde_json::to_vec(m)?;
        line.push(b'\n');
        self.wr.write_all(&line).await?;
        Ok(())
    }

    async fn read(&mut self) -> anyhow::Result<FromDaemon> {
        let mut buf = Vec::new();
        let n = (&mut self.rd)
            .take(MAX_LINE as u64 * 16)
            .read_until(b'\n', &mut buf)
            .await?;
        anyhow::ensure!(n > 0, "the daemon closed the connection");
        Ok(serde_json::from_slice(&buf)?)
    }

    async fn spec(&mut self) -> anyhow::Result<LocalSpec> {
        self.send(&ToDaemon::Local {
            id: 1,
            server: self.server.clone(),
        })
        .await?;
        match self.read().await? {
            FromDaemon::Result {
                result: Some(r),
                error: None,
                ..
            } => serde_json::from_value(r).context("the daemon's spec"),
            FromDaemon::Result { error: Some(e), .. } => {
                anyhow::bail!("{}: {}", e.code, e.message)
            }
            _ => anyhow::bail!("the daemon did not give the server's spec"),
        }
    }

    /// The chat hears of it (a `system` line) through the daemon.
    async fn failed(&mut self, code: &str, detail: &str) {
        let _ = self
            .send(&ToDaemon::LocalFailed {
                server: self.server.clone(),
                code: code.into(),
                detail: detail.into(),
            })
            .await;
        let _ = self.wr.flush().await;
    }
}

/// `hqc-worker mcp --local <name>`: serves the CLI on `input`/`output` until either side ends.
pub async fn run<R, W>(
    socket: &Path,
    token: Option<String>,
    name: &str,
    input: R,
    output: W,
) -> anyhow::Result<()>
where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let mut daemon = Daemon::connect(socket, token, name).await?;
    // The daemon puts the reason into the chat itself.
    let spec = daemon.spec().await?;
    let server = match start(&spec.transport) {
        Ok(s) => s,
        Err(e) => {
            daemon.failed(MCP_SERVER_FAILED, &format!("{e:#}")).await;
            return Err(e);
        }
    };
    serve(input, output, server).await
}

/// The other side of the launcher: the program, or the HTTP relay.
pub struct Server {
    pub tx: mpsc::UnboundedSender<Value>,
    pub rx: mpsc::UnboundedReceiver<Value>,
    child: Option<tokio::process::Child>,
}

impl Server {
    /// A server made of channels (tests).
    pub fn channels(tx: mpsc::UnboundedSender<Value>, rx: mpsc::UnboundedReceiver<Value>) -> Self {
        Self {
            tx,
            rx,
            child: None,
        }
    }
}

fn start(t: &Resolved) -> anyhow::Result<Server> {
    match t {
        Resolved::Stdio {
            command,
            args,
            env,
            cwd,
        } => start_stdio(command, args, env, cwd),
        Resolved::Http { url, headers } => start_http(url.clone(), headers.clone()),
    }
}

fn start_stdio(
    command: &Path,
    args: &[String],
    env: &[(String, String)],
    cwd: &Path,
) -> anyhow::Result<Server> {
    let mut child = tokio::process::Command::new(command)
        .args(args)
        .env_clear()
        .envs(env.iter().map(|(k, v)| (k, v)))
        .current_dir(cwd)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::inherit())
        .kill_on_drop(true)
        .spawn()
        .with_context(|| format!("could not start {}", command.display()))?;
    let mut stdin = child.stdin.take().expect("piped");
    let stdout = child.stdout.take().expect("piped");
    let (tx, mut to_rx) = mpsc::unbounded_channel::<Value>();
    let (from_tx, rx) = mpsc::unbounded_channel::<Value>();
    tokio::spawn(async move {
        while let Some(m) = to_rx.recv().await {
            let mut line = serde_json::to_vec(&m).expect("JSON serializes");
            line.push(b'\n');
            if stdin.write_all(&line).await.is_err() || stdin.flush().await.is_err() {
                break;
            }
        }
        // Dropping stdin tells the program to exit.
    });
    tokio::spawn(read_lines(stdout, from_tx, "the server"));
    Ok(Server {
        tx,
        rx,
        child: Some(child),
    })
}

/// JSON-RPC messages, one per line, from `r` into `tx` until EOF; other lines are skipped
/// with a note on stderr (which the CLI keeps in its MCP log).
async fn read_lines<R: AsyncRead + Unpin>(r: R, tx: mpsc::UnboundedSender<Value>, who: &str) {
    let mut r = BufReader::new(r);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        match (&mut r)
            .take(MAX_MESSAGE as u64 + 1)
            .read_until(b'\n', &mut buf)
            .await
        {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        if buf.len() > MAX_MESSAGE {
            eprintln!(
                "hqc-worker mcp --local: a message of {who} over {MAX_MESSAGE} bytes was dropped"
            );
            while !buf.ends_with(b"\n") {
                buf.clear();
                if !matches!(r.read_until(b'\n', &mut buf).await, Ok(n) if n > 0) {
                    return;
                }
            }
            continue;
        }
        if buf.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        match serde_json::from_slice::<Value>(&buf) {
            Ok(v) => {
                if tx.send(v).is_err() {
                    break;
                }
            }
            Err(_) => eprintln!("hqc-worker mcp --local: a line of {who} that is not JSON skipped"),
        }
    }
}

/// The HTTP relay's state shared by its requests.
#[derive(Default)]
struct HttpSession {
    id: Option<String>,
    protocol: Option<String>,
}

fn start_http(url: String, headers: Vec<(String, String)>) -> anyhow::Result<Server> {
    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(10))
        .build()
        .context("an HTTP client")?;
    let (tx, mut to_rx) = mpsc::unbounded_channel::<Value>();
    let (from_tx, rx) = mpsc::unbounded_channel::<Value>();
    let session: Arc<Mutex<HttpSession>> = Arc::default();
    let headers = Arc::new(headers);
    let url = Arc::new(url);
    tokio::spawn(async move {
        while let Some(m) = to_rx.recv().await {
            let (http, url, headers, session, out) = (
                http.clone(),
                url.clone(),
                headers.clone(),
                session.clone(),
                from_tx.clone(),
            );
            // `initialize` goes first and alone: its answer names the session.
            let first = m.get("method").and_then(Value::as_str) == Some("initialize");
            let task = tokio::spawn(async move {
                let id = m.get("id").cloned().filter(|_| m.get("method").is_some());
                if let Err(e) = post(&http, &url, &headers, &session, &m, &out).await {
                    if let Some(id) = id {
                        let _ = out.send(json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "error": {"code": -32603, "message": format!("the server at {url}: {e}")},
                        }));
                    }
                }
            });
            if first {
                let _ = task.await;
            }
        }
        // The CLI is gone: end the MCP session, if the server keeps one.
        let id = session.lock().unwrap().id.clone();
        if let Some(id) = id {
            let mut req = http.delete(url.as_str()).header("mcp-session-id", id);
            for (k, v) in headers.iter() {
                req = req.header(k.as_str(), v.as_str());
            }
            let _ = tokio::time::timeout(Duration::from_secs(2), req.send()).await;
        }
    });
    Ok(Server {
        tx,
        rx,
        child: None,
    })
}

/// One message to the HTTP server; whatever it answers goes to `out`.
async fn post(
    http: &reqwest::Client,
    url: &str,
    headers: &[(String, String)],
    session: &Mutex<HttpSession>,
    msg: &Value,
    out: &mpsc::UnboundedSender<Value>,
) -> anyhow::Result<()> {
    let mut req = http
        .post(url)
        .header("content-type", "application/json")
        .header("accept", "application/json, text/event-stream");
    for (k, v) in headers {
        req = req.header(k.as_str(), v.as_str());
    }
    {
        let s = session.lock().unwrap();
        if let Some(id) = &s.id {
            req = req.header("mcp-session-id", id.as_str());
        }
        if let Some(p) = &s.protocol {
            req = req.header("mcp-protocol-version", p.as_str());
        }
    }
    let mut resp = req
        .body(serde_json::to_vec(msg)?)
        .send()
        .await
        .map_err(|e| anyhow::anyhow!("{}", short(e)))?;
    let status = resp.status();
    if !status.is_success() {
        anyhow::bail!("HTTP {status}");
    }
    let initialize = msg.get("method").and_then(Value::as_str) == Some("initialize");
    if initialize {
        if let Some(id) = resp
            .headers()
            .get("mcp-session-id")
            .and_then(|v| v.to_str().ok())
        {
            session.lock().unwrap().id = Some(id.to_string());
        }
    }
    let sse = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|t| t.starts_with("text/event-stream"));
    let deliver = |v: Value| {
        let msgs = match v {
            Value::Array(a) => a,
            v => vec![v],
        };
        for m in msgs {
            if initialize && m.get("id") == msg.get("id") {
                if let Some(p) = m.pointer("/result/protocolVersion").and_then(Value::as_str) {
                    session.lock().unwrap().protocol = Some(p.to_string());
                }
            }
            let _ = out.send(m);
        }
    };
    let mut buf: Vec<u8> = Vec::new();
    let mut read = 0usize;
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| anyhow::anyhow!("{}", short(e)))?
    {
        read += chunk.len();
        anyhow::ensure!(read <= MAX_MESSAGE, "an answer over {MAX_MESSAGE} bytes");
        buf.extend_from_slice(&chunk);
        if sse {
            for v in sse_events(&mut buf) {
                deliver(v);
            }
        }
    }
    if sse {
        buf.extend_from_slice(b"\n\n");
        for v in sse_events(&mut buf) {
            deliver(v);
        }
    } else if !buf.iter().all(u8::is_ascii_whitespace) {
        deliver(serde_json::from_slice(&buf).context("the answer is not JSON")?);
    }
    Ok(())
}

/// The complete events of an event stream taken out of `buf`, as JSON.
fn sse_events(buf: &mut Vec<u8>) -> Vec<Value> {
    let mut out = vec![];
    loop {
        let Some((end, skip)) = (0..buf.len()).find_map(|i| {
            if buf[i..].starts_with(b"\r\n\r\n") {
                Some((i, 4))
            } else if buf[i..].starts_with(b"\n\n") {
                Some((i, 2))
            } else {
                None
            }
        }) else {
            return out;
        };
        let event: Vec<u8> = buf.drain(..end + skip).take(end).collect();
        let event = String::from_utf8_lossy(&event);
        let data: Vec<&str> = event
            .lines()
            .filter_map(|l| l.strip_prefix("data:"))
            .map(|l| l.strip_prefix(' ').unwrap_or(l))
            .collect();
        if let Ok(v) = serde_json::from_str::<Value>(&data.join("\n")) {
            out.push(v);
        }
    }
}

/// A transport error without the URL's query or anything of the request.
fn short(e: reqwest::Error) -> String {
    let e = e.without_url();
    let mut s = e.to_string();
    let mut src = std::error::Error::source(&e);
    while let Some(c) = src {
        s = format!("{s}: {c}");
        src = c.source();
    }
    s
}

/// Passes messages between the CLI (`input`/`output`) and `server` until either side ends.
pub async fn serve<R, W>(input: R, output: W, mut server: Server) -> anyhow::Result<()>
where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let (cli_tx, mut cli_out) = mpsc::unbounded_channel::<Value>();
    let writer = tokio::spawn(async move {
        let mut output = output;
        while let Some(v) = cli_out.recv().await {
            let mut line = serde_json::to_vec(&v).expect("JSON serializes");
            line.push(b'\n');
            if output.write_all(&line).await.is_err() || output.flush().await.is_err() {
                break;
            }
        }
    });
    let (in_tx, mut cli_in) = mpsc::unbounded_channel::<Value>();
    tokio::spawn(read_lines(input, in_tx, "the CLI"));
    loop {
        tokio::select! {
            m = cli_in.recv() => match m {
                Some(m) => {
                    let _ = server.tx.send(m);
                }
                None => break,
            },
            m = server.rx.recv() => match m {
                Some(m) => {
                    let _ = cli_tx.send(m);
                }
                None => break,
            },
        }
    }
    drop(cli_tx);
    drop(server.tx);
    if let Some(mut child) = server.child.take() {
        if tokio::time::timeout(EXIT_GRACE, child.wait())
            .await
            .is_err()
        {
            let _ = child.kill().await;
        }
    }
    let _ = writer.await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn programs_are_found_in_path() {
        let dir = tempfile::tempdir().unwrap();
        let prog = dir.path().join("figma-mcp");
        std::fs::write(&prog, "#!/bin/sh\n").unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&prog, std::fs::Permissions::from_mode(0o755)).unwrap();
        let path = format!("/nonexistent:relative:{}", dir.path().display());
        assert_eq!(find_program("figma-mcp", Some(&path)).unwrap(), prog);
        assert_eq!(find_program(prog.to_str().unwrap(), None).unwrap(), prog);
        assert!(find_program("figma-mcp", Some("/nonexistent"))
            .unwrap_err()
            .contains("not found in PATH"));
        // Not executable.
        std::fs::set_permissions(&prog, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(find_program("figma-mcp", Some(&path)).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn programs_are_found_in_path_with_pathext() {
        let dir = tempfile::tempdir().unwrap();
        let prog = dir.path().join("figma-mcp.cmd");
        std::fs::write(&prog, "@echo off\n").unwrap();
        let path = format!("relative;{}", dir.path().display());
        assert_eq!(find_program("figma-mcp", Some(&path)).unwrap(), prog);
        assert_eq!(find_program("figma-mcp.cmd", Some(&path)).unwrap(), prog);
        assert_eq!(find_program(prog.to_str().unwrap(), None).unwrap(), prog);
        assert!(find_program("figma-mcp", Some(r"C:\nonexistent"))
            .unwrap_err()
            .contains("not found in PATH"));
        let env = vec![("Path".to_string(), path)];
        assert_eq!(startable(Path::new("figma-mcp"), &env), prog);
        assert_eq!(startable(Path::new("no-such"), &env), Path::new("no-such"));

        let shim = dir.path().join("claude.cmd");
        std::fs::write(&shim, "@echo off\n").unwrap();
        assert_eq!(startable(Path::new("claude"), &env), shim);
        let bin = dir
            .path()
            .join(r"node_modules\@anthropic-ai\claude-code\bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.join("claude.exe"), b"").unwrap();
        assert_eq!(startable(Path::new("claude"), &env), bin.join("claude.exe"));
        assert_eq!(startable(&shim, &env), bin.join("claude.exe"));
    }

    #[test]
    fn the_base_env_has_no_claude_or_anthropic_variables() {
        for (k, _) in base_env() {
            assert!(
                !k.starts_with("CLAUDE_") && !k.starts_with("ANTHROPIC_") && !k.starts_with("HQC_"),
                "{k}"
            );
        }
    }

    #[test]
    fn event_streams_split_into_messages() {
        let mut buf = b"event: message\ndata: {\"id\":1}\n\ndata: {\"a\":\r\ndata: 2}\r\n\r\ndata: {\"partial\"".to_vec();
        let got = sse_events(&mut buf);
        assert_eq!(got, vec![json!({"id": 1}), json!({"a": 2})]);
        assert_eq!(buf, b"data: {\"partial\"");
    }
}
