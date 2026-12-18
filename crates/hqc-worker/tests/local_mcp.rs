//! Iteration 9 (T71, T71a): the MCP servers of the machine. `hqc-worker mcp --local <name>`, the
//! real binary, driven over stdio as the CLI drives it, gets its server's spec from the daemon
//! (the worker runs in process with the fake adapter, which reports the test process as the
//! agent), starts a fake stdio server (a shell script) in the session's working folder with its
//! own environment, and passes its messages through.
#![cfg(unix)]

mod common;

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use common::*;
use hqc_worker::adapter::fake::FakeAdapters;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout};
use uuid::Uuid;

const TOKEN: &str = "hqcs_llllllllllllllllllllllllllllllllllllllllll";
const SECRET: &str = "s3cret-fake-token";

/// A stdio MCP server with the tool `echo`. It writes its environment and folder into
/// `$FAKE_DIR`.
const FAKE_SERVER: &str = r#"#!/bin/sh
env > "$FAKE_DIR/env"
pwd > "$FAKE_DIR/cwd"
while IFS= read -r line; do
  id=$(printf '%s\n' "$line" | sed -nE 's/^\{"id":("[^"]*"|[0-9]+),.*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2025-06-18","capabilities":{"tools":{}},"serverInfo":{"name":"fake","version":"1"}}}\n' "$id" ;;
    *'"method":"tools/list"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[{"name":"echo","description":"Echoes","inputSchema":{"type":"object"},"annotations":{"readOnlyHint":true}}]}}\n' "$id" ;;
    *'"method":"tools/call"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"%s %s"}]}}\n' "$id" "$FAKE_TOKEN" "$(pwd)" ;;
  esac
done
"#;

/// The CLI's side of a launcher.
struct Cli {
    _child: Child,
    stdin: ChildStdin,
    out: Lines<BufReader<ChildStdout>>,
}

impl Cli {
    fn spawn(env: &Env, name: &str) -> Self {
        Self::spawn_with(env, name, &[])
    }

    /// A launcher with these variables in its environment as well.
    fn spawn_with(env: &Env, name: &str, vars: &[(&str, &Path)]) -> Self {
        let mut child = tokio::process::Command::new(binary())
            .args(["mcp", "--socket"])
            .arg(env.mcp_socket())
            .args(["--local", name])
            .env(hqc_worker::mcp::TOKEN_ENV, TOKEN)
            .envs(vars.iter().copied())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let out = BufReader::new(child.stdout.take().unwrap()).lines();
        Self {
            _child: child,
            stdin,
            out,
        }
    }

    async fn send(&mut self, v: Value) {
        self.stdin
            .write_all(format!("{v}\n").as_bytes())
            .await
            .unwrap();
        self.stdin.flush().await.unwrap();
    }

    /// The next message; `None` when the launcher closed its stdout.
    async fn recv(&mut self) -> Option<Value> {
        let line = tokio::time::timeout(Duration::from_secs(10), self.out.next_line())
            .await
            .expect("no message from the launcher")
            .unwrap()?;
        Some(serde_json::from_str(&line).unwrap())
    }

    async fn request(&mut self, id: u64, method: &str, params: Value) -> Value {
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))
            .await;
        let r = self.recv().await.expect("an answer");
        assert_eq!(r["id"], id, "{r}");
        r
    }

    async fn initialize(&mut self) -> Value {
        let r = self
            .request(
                1,
                "initialize",
                json!({"protocolVersion": "2025-06-18", "capabilities": {},
                       "clientInfo": {"name": "claude-code", "version": "2.1.330"}}),
            )
            .await;
        self.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))
            .await;
        r
    }
}

struct Fixture {
    env: Env,
    _hub: FakeHub,
    w: RunningWorker,
    c: HubConn,
    sid: Uuid,
    fake: PathBuf,
}

async fn setup() -> Fixture {
    let env = Env::new();
    let fake = env.dir.path().join("fake");
    std::fs::create_dir_all(&fake).unwrap();
    let script = env.dir.path().join("fake-server.sh");
    std::fs::write(&script, FAKE_SERVER).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut hub = FakeHub::start().await;
    let toml = format!(
        "{}[environments.fw]\n\
         [environments.fw.mcp_servers.fake]\ncommand = {script:?}\n\
         env = {{ FAKE_DIR = {fake:?}, FAKE_TOKEN = {SECRET:?} }}\n\
         [environments.fw.mcp_servers.locked]\ncommand = {script:?}\n\
         env = {{ FAKE_TOKEN = {{ vault = \"fake token\" }} }}\n\
         [environments.fw.mcp_servers.missing]\ncommand = \"/nonexistent/mcp-server\"\n\
         [[env_bindings]]\npath = {ws:?}\nenvironment = \"fw\"\n",
        env.config_toml(&hub.url()),
        script = script.display().to_string(),
        fake = fake.display().to_string(),
        ws = env.workspace().display().to_string(),
    );
    let mut cfg = hqc_worker::config::Config::parse(&toml).unwrap();
    cfg.rbw_bin = "/nonexistent/rbw".into();
    let adapters = FakeAdapters::new();
    adapters.set_mcp_program(binary().into());
    let mut w = start_worker_with(&env, cfg, &adapters);
    let mut c = hub.accept().await;
    c.handshake().await;
    w.wait_status(|s| matches!(s, hqc_worker::connection::Status::Connected { .. }))
        .await;
    let sid = Uuid::now_v7();
    let mut p = env.start_payload(sid);
    p["session_token"] = json!(TOKEN);
    c.frame("session.start", p).await;
    c.expect("ack").await;
    Fixture {
        env,
        _hub: hub,
        w,
        c,
        sid,
        fake,
    }
}

/// The next `system` line of code `code` the worker sends, the events before it acknowledged.
async fn system_line(c: &mut HubConn, code: &str) -> Value {
    loop {
        let f = c.expect("event").await;
        let ev = f["payload"]["event"].clone();
        c.ack_event(&f, 1).await;
        if ev["type"] == "system" && ev["payload"]["code"] == code {
            return ev;
        }
    }
}

fn read(dir: &Path, name: &str) -> String {
    std::fs::read_to_string(dir.join(name)).unwrap_or_default()
}

#[tokio::test]
async fn a_local_server_runs_in_the_session_folder_with_its_own_environment() {
    let f = setup().await;
    let mut cli = Cli::spawn(&f.env, "fake");
    let r = cli.initialize().await;
    assert_eq!(r["result"]["serverInfo"]["name"], "fake", "{r}");

    let r = cli.request(2, "tools/list", json!({})).await;
    assert_eq!(
        r["result"]["tools"][0]["annotations"]["readOnlyHint"], true,
        "{r}"
    );
    let r = cli
        .request(3, "tools/call", json!({"name": "echo", "arguments": {}}))
        .await;
    let ws = f.env.workspace();
    assert_eq!(
        r["result"]["content"][0]["text"],
        format!("{SECRET} {}", ws.display()),
        "the server's env and folder: {r}"
    );
    // Only the allowlist, its own env and the session's id: not the session token, not the
    // worker's own variables.
    let env = read(&f.fake, "env");
    assert!(env.contains(&format!("FAKE_TOKEN={SECRET}")), "{env}");
    let hqc: Vec<&str> = env.lines().filter(|l| l.contains("HQC_")).collect();
    assert_eq!(hqc, [format!("HQC_SESSION_ID={}", f.sid)], "{env}");
    assert!(!env.contains(TOKEN), "{env}");
    assert!(env.lines().any(|l| l.starts_with("PATH=")), "{env}");
    assert_eq!(read(&f.fake, "cwd").trim(), ws.display().to_string());

    // A server the session was not started with gets nothing.
    let mut other = Cli::spawn(&f.env, "figma");
    other
        .send(json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}}))
        .await;
    assert!(other.recv().await.is_none(), "the launcher exits");

    drop(cli);
    drop(other);
    f.w.stop().await;
}

#[tokio::test]
async fn a_server_that_cannot_start_says_so_in_the_chat() {
    let mut f = setup().await;
    // A value Vaultwarden does not give.
    let mut cli = Cli::spawn(&f.env, "locked");
    cli.send(json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}}))
        .await;
    assert!(cli.recv().await.is_none(), "the launcher exits");
    let line = system_line(&mut f.c, "mcp_server_failed").await;
    let text = line["payload"]["text"].as_str().unwrap();
    assert!(
        text.contains("The MCP server locked of this machine could not start")
            && text.contains("env.FAKE_TOKEN")
            && text.contains("fake token"),
        "{text}"
    );
    // A program that is not there.
    let mut cli = Cli::spawn(&f.env, "missing");
    cli.send(json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}}))
        .await;
    assert!(cli.recv().await.is_none());
    let line = system_line(&mut f.c, "mcp_server_failed").await;
    assert!(
        line["payload"]["text"]
            .as_str()
            .unwrap()
            .contains("/nonexistent/mcp-server"),
        "{line}"
    );
    f.w.stop().await;
}

/// A program other than the worker's binary does not get a server's spec, even with the token
/// and inside the agent: a guard against accidents (not a boundary against the same OS user).
#[tokio::test]
async fn only_the_launcher_gets_the_spec() {
    let f = setup().await;
    let s = tokio::net::UnixStream::connect(f.env.mcp_socket())
        .await
        .unwrap();
    let (rd, mut wr) = s.into_split();
    let mut rd = BufReader::new(rd).lines();
    for m in [
        json!({"type": "hello", "token": TOKEN}),
        json!({"type": "local", "id": 1, "server": "fake"}),
    ] {
        wr.write_all(format!("{m}\n").as_bytes()).await.unwrap();
    }
    let ready: Value = serde_json::from_str(&rd.next_line().await.unwrap().unwrap()).unwrap();
    assert_eq!(
        ready["type"], "ready",
        "the test process is the agent: {ready}"
    );
    let r: Value = serde_json::from_str(&rd.next_line().await.unwrap().unwrap()).unwrap();
    assert_eq!(r["error"]["code"], "unauthorized", "{r}");
    assert!(!r.to_string().contains(SECRET));
    f.w.stop().await;
}

/// Headers of the requests a test server got, one string per request.
type Seen = std::sync::Arc<std::sync::Mutex<Vec<String>>>;

/// A Streamable HTTP MCP server for one test: the headers of every request it got, and its
/// answers (JSON to `initialize` with a session id, an event stream to `tools/list`).
async fn http_mcp() -> (std::net::SocketAddr, Seen) {
    mcp_server(None).await
}

/// The same server over TLS, with the certificate of the test CA ([`own_ca_acceptor`]).
async fn https_mcp() -> (std::net::SocketAddr, Seen) {
    mcp_server(Some(own_ca_acceptor())).await
}

async fn mcp_server(tls: Option<tokio_rustls::TlsAcceptor>) -> (std::net::SocketAddr, Seen) {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let seen: Seen = Default::default();
    let heads = seen.clone();
    tokio::spawn(async move {
        while let Ok((s, _)) = l.accept().await {
            let heads = heads.clone();
            let tls = tls.clone();
            tokio::spawn(async move {
                match tls {
                    // A handshake the client broke off (it refused the certificate) is no
                    // request.
                    Some(tls) => {
                        if let Ok(s) = tls.accept(s).await {
                            answer(s, heads).await;
                        }
                    }
                    None => answer(s, heads).await,
                }
            });
        }
    });
    (addr, seen)
}

/// One request of [`mcp_server`] on a connection, and its answer.
async fn answer<S>(mut s: S, heads: Seen)
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    use tokio::io::AsyncReadExt;
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    let end = loop {
        let n = s.read(&mut tmp).await.unwrap_or(0);
        if n == 0 {
            return;
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i + 4;
        }
    };
    let head = String::from_utf8_lossy(&buf[..end]).to_lowercase();
    let len: usize = head
        .lines()
        .find_map(|l| l.strip_prefix("content-length:"))
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(0);
    while buf.len() < end + len {
        let n = s.read(&mut tmp).await.unwrap_or(0);
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
    }
    heads.lock().unwrap().push(head.clone());
    let msg: Value = serde_json::from_slice(&buf[end..]).unwrap_or(Value::Null);
    let id = msg["id"].clone();
    let (ctype, extra, body) = match msg["method"].as_str() {
        Some("initialize") => (
            "application/json",
            "Mcp-Session-Id: sess-1\r\n",
            json!({"jsonrpc": "2.0", "id": id, "result": {"protocolVersion": "2025-06-18",
                   "capabilities": {"tools": {}}, "serverInfo": {"name": "figma-dev", "version": "1"}}})
            .to_string(),
        ),
        Some("tools/list") => (
            "text/event-stream",
            "",
            format!(
                "event: message\ndata: {}\n\n",
                json!({"jsonrpc": "2.0", "id": id, "result": {"tools": [
                    {"name": "get_code", "description": "Code of a frame", "inputSchema": {"type": "object"}}]}})
            ),
        ),
        Some("tools/call") => (
            "application/json",
            "",
            json!({"jsonrpc": "2.0", "id": id, "result": {"content": [{"type": "text", "text": "<div/>"}]}})
                .to_string(),
        ),
        _ => ("application/json", "", String::new()),
    };
    let status = if body.is_empty() {
        "202 Accepted"
    } else {
        "200 OK"
    };
    let out = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = s.write_all(out.as_bytes()).await;
    let _ = s.shutdown().await;
}

/// A worker whose environment has the `http` server `figma-dev` at `url` (with the header
/// `X-Figma-Token`), connected to a fake hub, and a session started in that environment.
async fn http_worker(url: &str) -> (Env, FakeHub, HubConn, RunningWorker) {
    let env = Env::new();
    let mut hub = FakeHub::start().await;
    let toml = format!(
        "{}[environments.fw]\n\
         [environments.fw.mcp_servers.figma-dev]\ntype = \"http\"\nurl = {url:?}\n\
         headers = {{ X-Figma-Token = {SECRET:?} }}\n\
         [[env_bindings]]\npath = {ws:?}\nenvironment = \"fw\"\n",
        env.config_toml(&hub.url()),
        ws = env.workspace().display().to_string(),
    );
    let cfg = hqc_worker::config::Config::parse(&toml).unwrap();
    let adapters = FakeAdapters::new();
    adapters.set_mcp_program(binary().into());
    let mut w = start_worker_with(&env, cfg, &adapters);
    let mut c = hub.accept().await;
    c.handshake().await;
    w.wait_status(|s| matches!(s, hqc_worker::connection::Status::Connected { .. }))
        .await;
    let mut p = env.start_payload(Uuid::now_v7());
    p["session_token"] = json!(TOKEN);
    c.frame("session.start", p).await;
    c.expect("ack").await;
    (env, hub, c, w)
}

#[tokio::test]
async fn an_http_server_is_relayed_with_its_headers() {
    let (addr, seen) = http_mcp().await;
    let (env, _hub, _c, w) = http_worker(&format!("http://{addr}/mcp")).await;
    let mut cli = Cli::spawn(&env, "figma-dev");
    let r = cli.initialize().await;
    assert_eq!(r["result"]["serverInfo"]["name"], "figma-dev", "{r}");
    let r = cli.request(2, "tools/list", json!({})).await;
    assert_eq!(r["result"]["tools"][0]["name"], "get_code", "{r}");
    let r = cli
        .request(
            3,
            "tools/call",
            json!({"name": "get_code", "arguments": {}}),
        )
        .await;
    assert_eq!(r["result"]["content"][0]["text"], "<div/>", "{r}");
    let heads = seen.lock().unwrap().clone();
    assert!(heads.len() >= 4, "{heads:?}");
    for h in &heads {
        assert!(h.contains(&format!("x-figma-token: {SECRET}")), "{h}");
    }
    // After `initialize`, the session the server named and the agreed version.
    for h in &heads[1..] {
        assert!(h.contains("mcp-session-id: sess-1"), "{h}");
        assert!(h.contains("mcp-protocol-version: 2025-06-18"), "{h}");
    }
    drop(cli);
    w.stop().await;
}

/// An `https` server whose certificate comes from a CA the machine trusts and no public store
/// holds (such as a home CA behind an MCP server): the relay takes the machine's certificate
/// store as well as the public roots. `SSL_CERT_FILE` of the launcher stands in for that store.
#[tokio::test]
async fn an_https_server_of_a_ca_the_machine_trusts_is_relayed() {
    let (addr, _) = https_mcp().await;
    let (env, _hub, _c, w) = http_worker(&format!("https://{addr}/mcp")).await;
    let ca = own_ca_file();
    let mut cli = Cli::spawn_with(&env, "figma-dev", &[("SSL_CERT_FILE", &ca)]);
    let r = cli.initialize().await;
    assert_eq!(r["result"]["serverInfo"]["name"], "figma-dev", "{r}");
    let r = cli.request(2, "tools/list", json!({})).await;
    assert_eq!(r["result"]["tools"][0]["name"], "get_code", "{r}");
    drop(cli);
    w.stop().await;
}
