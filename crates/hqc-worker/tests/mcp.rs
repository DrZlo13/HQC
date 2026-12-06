//! T30 (SPEC §5.2, §7.2): the hqc MCP server `hqc-worker mcp` driven over stdio by a scripted
//! runtime, the daemon's socket and its token check, `mcp.call` / `mcp.result` / `mcp.cancel`
//! with a fake hub. T31 (SPEC §7, §12): `hqc_attach` reads and uploads the file on the worker
//! before its `mcp.call`. T36 (SPEC §2.1, §7.1, §7.2): a token used from outside the agent's
//! process tree is refused; calls carry the input of their turn. The worker runs in process with
//! the fake adapter; the MCP server is the real binary (a child of the test process, which the
//! fake adapter reports as the agent).

mod common;

use std::process::Stdio;
use std::time::Duration;

use common::*;
use hqc_worker::adapter::fake::{FakeAdapters, FakeCall};
use hqc_worker::outbox::{Outbox, FRAME_MCP_CALL};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout};
use uuid::Uuid;

const TOKEN_A: &str = "hqcs_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const TOKEN_B: &str = "hqcs_bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

/// A runtime's side of the MCP stdio pipe.
struct Runtime {
    child: Child,
    stdin: Option<ChildStdin>,
    out: Lines<BufReader<ChildStdout>>,
}

impl Runtime {
    fn spawn(env: &Env, token: Option<&str>) -> Self {
        let mut cmd = tokio::process::Command::new(binary());
        cmd.arg("mcp")
            .arg("--socket")
            .arg(env.mcp_socket())
            .env_remove(hqc_worker::mcp::TOKEN_ENV)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        if let Some(t) = token {
            cmd.env(hqc_worker::mcp::TOKEN_ENV, t);
        }
        let mut child = cmd.spawn().expect("hqc-worker mcp starts");
        let stdin = child.stdin.take();
        let out = BufReader::new(child.stdout.take().unwrap()).lines();
        Self { child, stdin, out }
    }

    /// `hqc-worker mcp --upstream <name>`: the relay of the hub's MCP server (SPEC 0.235).
    fn spawn_upstream(env: &Env, token: &str, name: &str) -> Self {
        let mut cmd = tokio::process::Command::new(binary());
        cmd.arg("mcp")
            .arg("--socket")
            .arg(env.mcp_socket())
            .arg("--upstream")
            .arg(name)
            .env(hqc_worker::mcp::TOKEN_ENV, token)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        let mut child = cmd.spawn().expect("hqc-worker mcp --upstream starts");
        let stdin = child.stdin.take();
        let out = BufReader::new(child.stdout.take().unwrap()).lines();
        Self { child, stdin, out }
    }

    async fn send(&mut self, v: Value) {
        let w = self.stdin.as_mut().unwrap();
        w.write_all(format!("{v}\n").as_bytes()).await.unwrap();
        w.flush().await.unwrap();
    }

    async fn recv(&mut self) -> Value {
        let line = tokio::time::timeout(WAIT, self.out.next_line())
            .await
            .expect("no message from the MCP server")
            .unwrap()
            .expect("MCP server closed stdout");
        serde_json::from_str(&line).unwrap()
    }

    async fn request(&mut self, id: u64, method: &str, params: Value) -> Value {
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))
            .await;
        let r = self.recv().await;
        assert_eq!(r["id"], id, "{r}");
        r
    }

    async fn initialize(&mut self) {
        let r = self
            .request(
                1,
                "initialize",
                json!({"protocolVersion": "2025-06-18", "capabilities": {},
                       "clientInfo": {"name": "claude-code", "version": "2.1.310"}}),
            )
            .await;
        assert_eq!(r["result"]["protocolVersion"], "2025-06-18", "{r}");
        self.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))
            .await;
    }

    async fn call(&mut self, id: u64, args: Value) {
        self.call_tool(id, "hqc_list_sessions", args).await;
    }

    async fn call_tool(&mut self, id: u64, tool: &str, args: Value) {
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": "tools/call",
                         "params": {"name": tool, "arguments": args}}))
            .await;
    }
}

fn start(env: &Env, sid: Uuid, token: &str) -> Value {
    let mut p = env.start_payload(sid);
    p["session_token"] = json!(token);
    p
}

async fn start_session(c: &mut HubConn, env: &Env, sid: Uuid, token: &str) {
    let id = c.frame("session.start", start(env, sid, token)).await;
    let ack = c.expect("ack").await;
    assert_eq!(ack["id"], id.as_str(), "{ack}");
}

fn result_text(r: &Value) -> (bool, String) {
    (
        r["result"]["isError"].as_bool().unwrap(),
        r["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_string(),
    )
}

/// No file under `dir` contains `needle`.
fn not_on_disk(dir: &std::path::Path, needle: &str) {
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.is_file() {
            let b = std::fs::read(&p).unwrap();
            assert!(
                !b.windows(needle.len()).any(|w| w == needle.as_bytes()),
                "{} holds the token",
                p.display()
            );
        }
    }
}

async fn setup() -> (Env, FakeHub, RunningWorker, HubConn, Uuid) {
    let env = Env::new();
    let mut hub = FakeHub::start().await;
    let adapters = FakeAdapters::new();
    let mut w = start_worker(&env, &hub.url(), &adapters);
    let mut c = hub.accept().await;
    c.handshake().await;
    w.wait_status(|s| matches!(s, hqc_worker::connection::Status::Connected { .. }))
        .await;
    let sid = Uuid::now_v7();
    start_session(&mut c, &env, sid, TOKEN_A).await;
    (env, hub, w, c, sid)
}

#[tokio::test]
async fn a_call_goes_to_the_hub_and_back() {
    let (env, _hub, w, mut c, _sid) = setup().await;
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(env.mcp_socket())
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);

    let mut rt = Runtime::spawn(&env, Some(TOKEN_A));
    rt.initialize().await;
    let r = rt.request(2, "tools/list", json!({})).await;
    let names: Vec<&str> = r["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "hqc_list_sessions",
            "hqc_attach",
            "hqc_send",
            "hqc_ask",
            "hqc_search_history",
            "hqc_read",
            "hqc_spawn",
            "hqc_room",
            "hqc_schedule",
            "hqc_move",
            "hqc_publish",
            "hqc_card",
            "hqc_rename",
            "hqc_decide"
        ],
        "only tools that landed"
    );
    assert_eq!(
        r["result"]["tools"][0]["inputSchema"]["type"], "object",
        "{r}"
    );

    rt.call(3, json!({"project": "hqc"})).await;
    let f = c.expect("mcp.call").await;
    let p = &f["payload"];
    assert_eq!(p["session_token"], TOKEN_A, "{f}");
    assert_eq!(p["tool"], "hqc_list_sessions");
    assert_eq!(p["args"], json!({"project": "hqc"}));
    let rid = p["request_id"].as_str().unwrap().to_string();
    assert!(rid.parse::<Uuid>().is_ok());
    // The call sits in the outbox until answered, without its token.
    let ob = Outbox::open(&env.outbox()).unwrap();
    let e = ob.after(0, i64::MAX).unwrap();
    assert_eq!(e.len(), 1);
    assert_eq!(e[0].frame, FRAME_MCP_CALL);
    assert!(e[0].event.get("session_token").is_none());
    not_on_disk(&env.outbox(), TOKEN_A);

    let sessions = json!({"sessions": [{"address": "hqc/x", "title": "X", "status": "running", "current": true}],
                          "truncated": false});
    c.send(json!({"id": f["id"], "type": "mcp.result",
                  "payload": {"request_id": rid, "result": sessions}}))
        .await;
    let r = rt.recv().await;
    assert_eq!(r["id"], 3);
    let (is_err, text) = result_text(&r);
    assert!(!is_err, "{r}");
    assert_eq!(serde_json::from_str::<Value>(&text).unwrap(), sessions);
    let deadline = std::time::Instant::now() + WAIT;
    while !ob.is_empty().unwrap() {
        assert!(
            std::time::Instant::now() < deadline,
            "answered call left the outbox"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // An error comes back as a tool result with `isError`.
    rt.call(4, json!({"project": "nope"})).await;
    let f = c.expect("mcp.call").await;
    c.send(json!({"id": f["id"], "type": "mcp.result",
                  "payload": {"request_id": f["payload"]["request_id"],
                              "error": {"code": "not_found", "message": "no project nope"}}}))
        .await;
    let r = rt.recv().await;
    assert_eq!(result_text(&r), (true, "not_found: no project nope".into()));

    // A deferred result (its own frame) is acked; nobody waits for this one.
    let id = c
        .frame(
            "mcp.result",
            json!({"request_id": Uuid::now_v7(), "result": {}}),
        )
        .await;
    let ack = c.expect("ack").await;
    assert_eq!(ack["id"], id.as_str());

    // Protocol odds and ends.
    let r = rt.request(5, "resources/list", json!({})).await;
    assert_eq!(r["error"]["code"], -32601);
    rt.send(json!({"jsonrpc": "2.0", "id": 6, "method": "tools/call",
                   "params": {"name": "hqc_unknown", "arguments": {}}}))
        .await;
    let r = rt.recv().await;
    assert_eq!(r["error"]["code"], -32602, "an unlisted tool: {r}");
    let r = rt.request(7, "ping", json!({})).await;
    assert_eq!(r["result"], json!({}));
    drop(rt);
    w.stop().await;
}

#[tokio::test]
async fn a_wrong_or_missing_token_is_refused() {
    let (env, _hub, w, mut c, _sid) = setup().await;
    for (token, want) in [
        (
            Some(TOKEN_B),
            "unauthorized: the session token is not one of a session this worker runs",
        ),
        (None, "unauthorized: HQC_SESSION_TOKEN is not set"),
    ] {
        let mut rt = Runtime::spawn(&env, token);
        rt.initialize().await;
        rt.call(2, json!({})).await;
        let r = rt.recv().await;
        assert_eq!(result_text(&r), (true, want.into()));
    }
    assert!(c
        .maybe("mcp.call", Duration::from_millis(300))
        .await
        .is_none());
    w.stop().await;
}

#[tokio::test]
async fn cancelled_and_eof_calls_send_mcp_cancel() {
    let (env, _hub, w, mut c, _sid) = setup().await;
    let mut rt = Runtime::spawn(&env, Some(TOKEN_A));
    rt.initialize().await;

    rt.call(2, json!({})).await;
    let f = c.expect("mcp.call").await;
    let rid = f["payload"]["request_id"].clone();
    rt.send(
        json!({"jsonrpc": "2.0", "method": "notifications/cancelled",
                   "params": {"requestId": 2, "reason": "timeout"}}),
    )
    .await;
    let x = c.expect("mcp.cancel").await;
    assert_eq!(
        x["payload"],
        json!({"request_id": rid, "reason": "cancelled"})
    );
    // A late answer reaches nobody, and the cancelled call gets no response (MCP).
    c.send(json!({"id": f["id"], "type": "mcp.result",
                  "payload": {"request_id": rid, "result": {}}}))
        .await;
    let r = rt.request(3, "ping", json!({})).await;
    assert_eq!(r["result"], json!({}));

    rt.call(4, json!({})).await;
    let f = c.expect("mcp.call").await;
    let rid = f["payload"]["request_id"].clone();
    drop(rt.stdin.take());
    let status = tokio::time::timeout(WAIT, rt.child.wait())
        .await
        .unwrap()
        .unwrap();
    assert!(status.success(), "{status}");
    let x = c.expect("mcp.cancel").await;
    assert_eq!(x["payload"], json!({"request_id": rid, "reason": "eof"}));
    w.stop().await;
}

#[tokio::test]
async fn calls_carry_the_latest_token_until_the_agent_stops() {
    let (env, _hub, w, mut c, sid) = setup().await;
    let mut rt = Runtime::spawn(&env, Some(TOKEN_A));
    rt.initialize().await;

    // A reconnect's `session.start` for the running agent brings a new token: the MCP
    // process keeps authenticating with its own, the hub gets the new one.
    start_session(&mut c, &env, sid, TOKEN_B).await;
    rt.call(2, json!({})).await;
    let f = c.expect("mcp.call").await;
    assert_eq!(f["payload"]["session_token"], TOKEN_B);
    c.send(json!({"id": f["id"], "type": "mcp.result",
                  "payload": {"request_id": f["payload"]["request_id"], "result": {"ok": 1}}}))
        .await;
    assert!(!result_text(&rt.recv().await).0);
    let mut fresh = Runtime::spawn(&env, Some(TOKEN_B));
    fresh.initialize().await;
    fresh.call(2, json!({})).await;
    assert_eq!(
        result_text(&fresh.recv().await).1,
        "unauthorized: the session token is not one of a session this worker runs",
        "only the process token opens the socket"
    );

    // A call in flight when the agent stops fails; later ones are refused.
    rt.call(3, json!({})).await;
    c.expect("mcp.call").await;
    let id = c.frame("session.kill", json!({"session_id": sid})).await;
    let ack = c.expect("ack").await;
    assert_eq!(ack["id"], id.as_str());
    let (is_err, text) = result_text(&rt.recv().await);
    assert!(is_err && text.starts_with("unavailable:"), "{text}");
    rt.call(4, json!({})).await;
    assert_eq!(
        result_text(&rt.recv().await),
        (
            true,
            "unauthorized: the session's agent no longer runs".into()
        )
    );
    w.stop().await;
}

#[tokio::test]
async fn a_call_waits_in_the_outbox_across_a_reconnect() {
    let (env, mut hub, w, c, sid) = setup().await;
    let mut rt = Runtime::spawn(&env, Some(TOKEN_A));
    rt.initialize().await;
    c.close().await;
    rt.call(2, json!({})).await;

    let mut c = hub.accept().await;
    c.handshake().await;
    let f = c.expect("mcp.call").await;
    assert_eq!(f["payload"]["session_token"], TOKEN_A);
    c.send(json!({"id": f["id"], "type": "mcp.result",
                  "payload": {"request_id": f["payload"]["request_id"], "result": {"n": 2}}}))
        .await;
    let (is_err, text) = result_text(&rt.recv().await);
    assert!(!is_err);
    assert_eq!(
        serde_json::from_str::<Value>(&text).unwrap(),
        json!({"n": 2})
    );
    let _ = sid;
    w.stop().await;
}

/// T32: a deferred call (`hqc_ask`) is acked by the hub, leaves the outbox and waits; its
/// `mcp.result` comes later as a frame of its own, also on a new connection, and reaches the
/// runtime.
#[tokio::test]
async fn a_deferred_answer_comes_after_a_reconnect() {
    let (env, mut hub, w, mut c, _sid) = setup().await;
    let mut rt = Runtime::spawn(&env, Some(TOKEN_A));
    rt.initialize().await;
    rt.send(json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call",
                   "params": {"name": "hqc_ask",
                              "arguments": {"text": "green?", "session": "hqc/ci"}}}))
        .await;
    let f = c.expect("mcp.call").await;
    assert_eq!(f["payload"]["tool"], "hqc_ask");
    let rid = f["payload"]["request_id"].clone();
    c.send(json!({"id": f["id"], "type": "ack", "payload": {}}))
        .await;
    let ob = Outbox::open(&env.outbox()).unwrap();
    let deadline = std::time::Instant::now() + WAIT;
    while !ob.is_empty().unwrap() {
        assert!(
            std::time::Instant::now() < deadline,
            "acked call left the outbox"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    c.close().await;

    let mut c = hub.accept().await;
    c.handshake().await;
    assert!(
        c.maybe("mcp.call", Duration::from_millis(300))
            .await
            .is_none(),
        "not sent again"
    );
    let id = c
        .frame(
            "mcp.result",
            json!({"request_id": rid, "result": {"from": "hqc/ci", "reply": "yes"}}),
        )
        .await;
    let ack = c.expect("ack").await;
    assert_eq!(ack["id"], id.as_str());
    let r = rt.recv().await;
    assert_eq!(r["id"], 2);
    let (is_err, text) = result_text(&r);
    assert!(!is_err, "{r}");
    assert_eq!(
        serde_json::from_str::<Value>(&text).unwrap(),
        json!({"from": "hqc/ci", "reply": "yes"})
    );
    w.stop().await;
}

/// A call left in the outbox by a previous run of the worker has no caller any more: it is
/// dropped, not sent (the token is not on disk to send it with anyway).
#[tokio::test]
async fn a_call_of_a_previous_run_is_not_sent() {
    let env = Env::new();
    let stale = Uuid::now_v7();
    {
        let ob = Outbox::open(&env.outbox()).unwrap();
        ob.push_frame(
            &Uuid::nil().to_string(),
            stale,
            FRAME_MCP_CALL,
            &json!({"request_id": stale, "tool": "hqc_list_sessions", "args": {}}),
        )
        .unwrap();
    }
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &FakeAdapters::new());
    let mut c = hub.accept().await;
    c.handshake().await;
    assert!(c
        .maybe("mcp.call", Duration::from_millis(500))
        .await
        .is_none());
    assert!(Outbox::open(&env.outbox()).unwrap().is_empty().unwrap());
    w.stop().await;
}

#[tokio::test]
async fn attach_uploads_the_file_before_the_call() {
    let (env, hub, w, mut c, sid) = setup().await;
    let ws = env.workspace();
    std::fs::write(ws.join("sub/shot.png"), b"\x89PNG small").unwrap();
    let mut rt = Runtime::spawn(&env, Some(TOKEN_A));
    rt.initialize().await;

    // Relative to the working directory (here the workspace itself).
    rt.call_tool(
        2,
        "hqc_attach",
        json!({"path": "sub/shot.png", "caption": "The layout", "kind": "image"}),
    )
    .await;
    let f = c.expect("mcp.call").await;
    let ups = hub.artifacts.uploads();
    assert_eq!(ups.len(), 1, "uploaded before the call");
    let up = &ups[0];
    assert_eq!(up.body, b"\x89PNG small");
    assert_eq!(up.headers["authorization"], format!("Bearer {TOKEN}"));
    assert_eq!(up.headers["x-hqc-session-id"], sid.to_string());
    assert_eq!(up.headers["x-hqc-artifact-name"], "shot.png");
    assert_eq!(up.headers["x-hqc-artifact-kind"], "image");
    assert!(!up.headers.values().any(|v| v.contains(TOKEN_A)));
    let p = &f["payload"];
    assert_eq!(p["tool"], "hqc_attach");
    assert_eq!(
        p["args"],
        json!({"artifact_id": up.id, "caption": "The layout"}),
        "the hub gets the artifact, not the path"
    );
    let result = json!({"event_id": Uuid::now_v7(), "artifact_id": up.id, "name": "shot.png", "kind": "image"});
    c.send(json!({"id": f["id"], "type": "mcp.result",
                  "payload": {"request_id": p["request_id"], "result": result}}))
        .await;
    let r = rt.recv().await;
    let (is_err, text) = result_text(&r);
    assert!(!is_err, "{r}");
    assert_eq!(serde_json::from_str::<Value>(&text).unwrap(), result);

    // An absolute path and another name.
    let abs = ws.join("sub/shot.png").display().to_string();
    rt.call_tool(3, "hqc_attach", json!({"path": abs, "name": "layout.png"}))
        .await;
    let f = c.expect("mcp.call").await;
    let ups = hub.artifacts.uploads();
    assert_eq!(ups[1].headers["x-hqc-artifact-name"], "layout.png");
    assert!(!ups[1].headers.contains_key("x-hqc-artifact-kind"));
    assert_eq!(f["payload"]["args"], json!({"artifact_id": ups[1].id}));

    // Refused on the worker: nothing is uploaded and no call goes to the hub.
    let outside = env.dir.path().join("secret.txt");
    std::fs::write(&outside, b"secret").unwrap();
    std::os::unix::fs::symlink(&outside, ws.join("link.txt")).unwrap();
    std::fs::write(env.root().join("beside.txt"), b"x").unwrap();
    let cases = [
        (
            json!({"path": outside.display().to_string()}),
            "invalid_args: ",
        ),
        (json!({"path": "link.txt"}), "invalid_args: "),
        (json!({"path": "../beside.txt"}), "invalid_args: "),
        (json!({"path": "sub"}), "invalid_args: "),
        (json!({"path": "missing.txt"}), "not_found: "),
        (
            json!({"content": "hello", "name": "a.txt"}),
            "invalid_args: ",
        ),
        (
            json!({"path": "sub/shot.png", "kind": "audio"}),
            "invalid_args: ",
        ),
    ];
    for (n, (args, want)) in cases.into_iter().enumerate() {
        rt.call_tool(10 + n as u64, "hqc_attach", args.clone())
            .await;
        let r = rt.recv().await;
        let (is_err, text) = result_text(&r);
        assert!(is_err && text.starts_with(want), "{args}: {text}");
        assert!(!text.contains("secret\n"), "{text}");
    }
    assert_eq!(hub.artifacts.uploads().len(), 2);
    assert!(c
        .maybe("mcp.call", Duration::from_millis(300))
        .await
        .is_none());
    drop(rt);
    w.stop().await;
}

/// SPEC 0.209 (§7, §12): `hqc_publish` packs the folder into a zip on the worker and uploads it
/// as a `site` before the call, which carries the artifact and the canonical path packed; a
/// folder without `index.html` is refused before anything is uploaded, and `hqc_attach` does
/// not take the kind `site`.
#[tokio::test]
async fn publish_packs_and_uploads_before_the_call() {
    let (env, hub, w, mut c, _sid) = setup().await;
    let ws = env.workspace();
    std::fs::create_dir_all(ws.join("site/css")).unwrap();
    std::fs::write(ws.join("site/index.html"), b"<link href=css/a.css>").unwrap();
    std::fs::write(ws.join("site/css/a.css"), b"body{}").unwrap();
    std::fs::create_dir_all(ws.join("bare")).unwrap();
    std::fs::write(ws.join("bare/a.html"), b"a").unwrap();
    let mut rt = Runtime::spawn(&env, Some(TOKEN_A));
    rt.initialize().await;

    rt.call_tool(
        2,
        "hqc_publish",
        json!({"path": "site", "caption": "The report"}),
    )
    .await;
    let f = c.expect("mcp.call").await;
    let ups = hub.artifacts.uploads();
    assert_eq!(ups.len(), 1, "uploaded before the call");
    let up = &ups[0];
    assert_eq!(up.headers["x-hqc-artifact-name"], "site");
    assert_eq!(up.headers["x-hqc-artifact-kind"], "site");
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(up.body.clone())).unwrap();
    let names: Vec<String> = zip.file_names().map(|n| n.unwrap().into_owned()).collect();
    assert_eq!(names, ["css/a.css", "index.html"]);
    let mut page = String::new();
    std::io::Read::read_to_string(&mut zip.by_name("index.html").unwrap(), &mut page).unwrap();
    assert_eq!(page, "<link href=css/a.css>");
    let p = &f["payload"];
    assert_eq!(p["tool"], "hqc_publish");
    let real = ws
        .join("site")
        .canonicalize()
        .unwrap()
        .display()
        .to_string();
    assert_eq!(
        p["args"],
        json!({"artifact_id": up.id, "path": real, "caption": "The report"})
    );

    // Refused on the worker: nothing is uploaded and no call goes to the hub.
    for (n, (tool, args)) in [
        ("hqc_publish", json!({"path": "bare"})),
        ("hqc_publish", json!({"path": "../../outside"})),
        (
            "hqc_attach",
            json!({"path": "site/index.html", "kind": "site"}),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        rt.call_tool(10 + n as u64, tool, args.clone()).await;
        let r = rt.recv().await;
        let (is_err, text) = result_text(&r);
        assert!(
            is_err && text.starts_with("invalid_args: "),
            "{args}: {text}"
        );
    }
    assert_eq!(hub.artifacts.uploads().len(), 1);
    assert!(c
        .maybe("mcp.call", Duration::from_millis(300))
        .await
        .is_none());
    drop(rt);
    w.stop().await;
}

/// T41 (SPEC §7, §14): `files` of `hqc_send` / `hqc_ask` are read and uploaded on the worker by
/// the rules of `hqc_attach` before the call, which carries `artifact_ids` instead; an artifact
/// id passes as it is; a refused file stops the call before anything goes to the hub.
#[tokio::test]
async fn message_files_are_uploaded_before_the_call() {
    let (env, hub, w, mut c, sid) = setup().await;
    let ws = env.workspace();
    std::fs::write(ws.join("sub/plan.txt"), b"the plan").unwrap();
    let mut rt = Runtime::spawn(&env, Some(TOKEN_A));
    rt.initialize().await;

    let given = Uuid::now_v7();
    rt.call_tool(
        2,
        "hqc_send",
        json!({"text": "here", "session": "hqc/b",
               "files": ["sub/plan.txt", given.to_string(), "sub/plan.txt"]}),
    )
    .await;
    let f = c.expect("mcp.call").await;
    let ups = hub.artifacts.uploads();
    assert_eq!(ups.len(), 2, "each path read and uploaded");
    assert_eq!(ups[0].body, b"the plan");
    assert_eq!(ups[0].headers["x-hqc-session-id"], sid.to_string());
    assert_eq!(ups[0].headers["x-hqc-artifact-name"], "plan.txt");
    assert_eq!(f["payload"]["tool"], "hqc_send");
    // The fake hub gives every upload a new id; the real one dedups the same file.
    assert_eq!(
        f["payload"]["args"],
        json!({"text": "here", "session": "hqc/b",
               "artifact_ids": [ups[0].id, given, ups[1].id]}),
        "the hub gets artifacts, not paths"
    );
    c.send(json!({"id": f["id"], "type": "mcp.result",
                  "payload": {"request_id": f["payload"]["request_id"],
                              "result": {"to": "hqc/b", "delivery": "buffered"}}}))
        .await;
    let r = rt.recv().await;
    assert!(!result_text(&r).0, "{r}");

    // No `files`, or an empty list: the arguments go as they are.
    rt.call_tool(
        3,
        "hqc_ask",
        json!({"text": "q", "session": "hqc/b", "files": []}),
    )
    .await;
    let f = c.expect("mcp.call").await;
    assert_eq!(
        f["payload"]["args"],
        json!({"text": "q", "session": "hqc/b"})
    );
    c.send(json!({"id": f["id"], "type": "ack", "payload": {}}))
        .await;

    // Refused on the worker: nothing uploaded, no call.
    let outside = env.dir.path().join("secret.txt");
    std::fs::write(&outside, b"secret").unwrap();
    std::os::unix::fs::symlink(&outside, ws.join("link.txt")).unwrap();
    let many: Vec<String> = (0..33).map(|_| Uuid::now_v7().to_string()).collect();
    let cases = [
        (json!([outside.display().to_string()]), "invalid_args: "),
        (json!(["link.txt"]), "invalid_args: "),
        (json!(["sub"]), "invalid_args: "),
        (json!(["sub/plan.txt", "missing.txt"]), "not_found: "),
        (json!("sub/plan.txt"), "invalid_args: "),
        (json!([1]), "invalid_args: "),
        (json!(many), "invalid_args: "),
    ];
    let before = hub.artifacts.uploads().len();
    for (n, (files, want)) in cases.into_iter().enumerate() {
        rt.call_tool(
            10 + n as u64,
            "hqc_send",
            json!({"text": "x", "session": "hqc/b", "files": files}),
        )
        .await;
        let r = rt.recv().await;
        let (is_err, text) = result_text(&r);
        assert!(is_err && text.starts_with(want), "{files}: {text}");
        assert!(!text.contains("secret\n"), "{text}");
    }
    // Only the file before the missing one went up; no call followed.
    assert_eq!(hub.artifacts.uploads().len(), before + 1);
    assert!(c
        .maybe("mcp.call", Duration::from_millis(300))
        .await
        .is_none());
    drop(rt);
    w.stop().await;
}

/// T41 (SPEC §7.1, §12): the files of an `hqc_ask` reply are downloaded into the session's
/// inbox (`.hqc/inbox/<request_id>/`) before the result reaches the runtime, which gets local
/// paths; a file that could not be downloaded is reported with an error, the reply still comes.
#[tokio::test]
async fn the_files_of_a_reply_are_downloaded_before_the_result() {
    let (env, hub, w, mut c, _sid) = setup().await;
    let report = Uuid::now_v7();
    hub.artifacts.insert(
        report,
        FakeArtifact {
            name: "report.txt".into(),
            kind: "text".into(),
            mime: "text/plain".into(),
            bytes: b"all green".to_vec(),
        },
    );
    let gone = Uuid::now_v7();
    let mut rt = Runtime::spawn(&env, Some(TOKEN_A));
    rt.initialize().await;
    rt.call_tool(2, "hqc_ask", json!({"text": "green?", "session": "hqc/ci"}))
        .await;
    let f = c.expect("mcp.call").await;
    let rid = f["payload"]["request_id"].as_str().unwrap().to_string();
    c.send(json!({"id": f["id"], "type": "ack", "payload": {}}))
        .await;
    let id = c
        .frame(
            "mcp.result",
            json!({"request_id": rid, "result": {"from": "hqc/ci", "reply": "yes",
                   "files": [{"artifact_id": report, "name": "report.txt", "kind": "text"},
                             {"artifact_id": gone, "name": "gone.png", "kind": "image"}]}}),
        )
        .await;
    let ack = c.expect("ack").await;
    assert_eq!(ack["id"], id.as_str());
    let r = rt.recv().await;
    assert_eq!(r["id"], 2);
    let (is_err, text) = result_text(&r);
    assert!(!is_err, "{r}");
    let got: Value = serde_json::from_str(&text).unwrap();
    let path = env
        .workspace()
        .canonicalize()
        .unwrap()
        .join(format!(".hqc/inbox/{rid}/report.txt"));
    assert_eq!(got["from"], "hqc/ci");
    assert_eq!(got["reply"], "yes");
    assert_eq!(
        got["files"][0],
        json!({"artifact_id": report, "name": "report.txt", "kind": "text",
               "path": path.display().to_string(), "size": 9})
    );
    assert_eq!(std::fs::read(&path).unwrap(), b"all green");
    assert_eq!(got["files"][1]["name"], "gone.png");
    assert_eq!(got["files"][1]["artifact_id"], gone.to_string());
    assert!(got["files"][1].get("path").is_none(), "{got}");
    assert!(
        got["files"][1]["error"]
            .as_str()
            .unwrap()
            .contains("not downloaded"),
        "{got}"
    );
    // Downloaded with the worker token.
    let reqs = hub.artifacts.requests.lock().unwrap().clone();
    let bearer = format!("Bearer {TOKEN}");
    assert!(reqs.iter().all(|(_, a)| a.as_deref() == Some(&bearer[..])));
    drop(rt);
    w.stop().await;
}

#[tokio::test]
async fn a_call_cancelled_during_its_upload_is_not_sent() {
    let (env, hub, w, mut c, _sid) = setup().await;
    std::fs::write(env.workspace().join("a.txt"), b"a").unwrap();
    hub.artifacts
        .stall_uploads
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let mut rt = Runtime::spawn(&env, Some(TOKEN_A));
    rt.initialize().await;
    let uploaded = async |n: usize| {
        let deadline = std::time::Instant::now() + WAIT;
        while hub.artifacts.uploads().len() < n {
            assert!(std::time::Instant::now() < deadline, "no upload");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };

    // The runtime cancels while the file is on its way: no `mcp.call`, no answer (MCP).
    rt.call_tool(2, "hqc_attach", json!({"path": "a.txt"}))
        .await;
    uploaded(1).await;
    rt.send(
        json!({"jsonrpc": "2.0", "method": "notifications/cancelled",
                   "params": {"requestId": 2, "reason": "timeout"}}),
    )
    .await;
    let r = rt.request(3, "ping", json!({})).await;
    assert_eq!(r["result"], json!({}));

    // The MCP process exits during an upload: the same.
    rt.call_tool(4, "hqc_attach", json!({"path": "a.txt"}))
        .await;
    uploaded(2).await;
    drop(rt.stdin.take());
    tokio::time::timeout(WAIT, rt.child.wait())
        .await
        .unwrap()
        .unwrap();
    for ty in ["mcp.call", "mcp.cancel"] {
        assert!(
            c.maybe(ty, Duration::from_millis(800)).await.is_none(),
            "{ty}"
        );
    }
    w.stop().await;
}

/// T30 question 2 (SPEC §2.1, §7.2): another session's agent on the same worker can read a
/// session's token from its command line, but its MCP server does not descend from that
/// session's agent process, so the daemon refuses it before any call.
#[tokio::test]
async fn a_token_used_outside_the_agents_process_tree_is_refused() {
    let env = Env::new();
    let mut hub = FakeHub::start().await;
    let adapters = FakeAdapters::new();
    // The session's "agent" is a process the MCP server below is not a child of.
    let mut other = std::process::Command::new("sleep")
        .arg("30")
        .spawn()
        .unwrap();
    adapters.set_pid(Some(other.id()));
    let mut w = start_worker(&env, &hub.url(), &adapters);
    let mut c = hub.accept().await;
    c.handshake().await;
    w.wait_status(|s| matches!(s, hqc_worker::connection::Status::Connected { .. }))
        .await;
    start_session(&mut c, &env, Uuid::now_v7(), TOKEN_A).await;

    let mut rt = Runtime::spawn(&env, Some(TOKEN_A));
    rt.initialize().await;
    rt.call(2, json!({})).await;
    let r = rt.recv().await;
    assert_eq!(
        result_text(&r),
        (
            true,
            "unauthorized: this process is not part of the session's agent".into()
        )
    );
    assert!(c
        .maybe("mcp.call", Duration::from_millis(300))
        .await
        .is_none());

    // An agent with no known process gets no MCP server either.
    adapters.set_pid(None);
    start_session(&mut c, &env, Uuid::now_v7(), TOKEN_B).await;
    let mut rt = Runtime::spawn(&env, Some(TOKEN_B));
    rt.initialize().await;
    rt.call(2, json!({})).await;
    let (is_err, text) = result_text(&rt.recv().await);
    assert!(is_err && text.starts_with("unauthorized"), "{text}");
    other.kill().unwrap();
    other.wait().unwrap();
    w.stop().await;
}

/// T32's chain race (SPEC §7.1): a call names the input of the turn it belongs to, so the hub
/// need not guess the turn from the last input it saw acknowledged.
#[tokio::test]
async fn calls_carry_the_input_of_their_turn() {
    let env = Env::new();
    let mut hub = FakeHub::start().await;
    let adapters = FakeAdapters::new();
    let mut w = start_worker(&env, &hub.url(), &adapters);
    let mut c = hub.accept().await;
    c.handshake().await;
    w.wait_status(|s| matches!(s, hqc_worker::connection::Status::Connected { .. }))
        .await;
    let sid = Uuid::now_v7();
    start_session(&mut c, &env, sid, TOKEN_A).await;
    let mut rt = Runtime::spawn(&env, Some(TOKEN_A));
    rt.initialize().await;

    // Before any input: no turn to name.
    rt.call(2, json!({})).await;
    let f = c.expect("mcp.call").await;
    assert!(f["payload"].get("turn_input").is_none(), "{f}");

    let eid = Uuid::now_v7();
    c.frame(
        "session.input",
        json!({"session_id": sid, "event_id": eid, "text": "go", "artifact_ids": [], "peer_prefix": []}),
    )
    .await;
    adapters
        .wait_for("input", |c| {
            c.iter()
                .any(|x| matches!(x, FakeCall::Input { event_id, .. } if *event_id == eid))
        })
        .await;
    rt.call(3, json!({})).await;
    let f = c.expect("mcp.call").await;
    assert_eq!(f["payload"]["turn_input"], eid.to_string(), "{f}");
    w.stop().await;
}

/// SPEC 0.235 (T63): a relay of the hub's remote MCP server sends `mcp.upstream` directly with
/// the session token and hands the server's answers back as they are; only a server the agent
/// was started with, only where the environment has `hub_mcp`.
#[tokio::test]
async fn a_relay_of_the_hubs_server_goes_to_the_hub_and_back() {
    let env = Env::new();
    let mut hub = FakeHub::start().await;
    let adapters = FakeAdapters::new();
    let toml = format!(
        "{}[environments.mcp]\nhub_mcp = true\n[[env_bindings]]\npath = {:?}\nenvironment = \"mcp\"\n",
        env.config_toml(&hub.url()),
        env.workspace().display().to_string(),
    );
    let cfg = hqc_worker::config::Config::parse(&toml).unwrap();
    let mut w = start_worker_with(&env, cfg, &adapters);
    let mut c = hub.accept().await;
    c.handshake().await;
    w.wait_status(|s| matches!(s, hqc_worker::connection::Status::Connected { .. }))
        .await;
    let sid = Uuid::now_v7();
    let mut p = start(&env, sid, TOKEN_A);
    p["mcp_servers"] = json!(["fake", "Not A Name"]);
    let id = c.frame("session.start", p).await;
    let ack = c.expect("ack").await;
    assert_eq!(ack["id"], id.as_str(), "{ack}");

    let mut rt = Runtime::spawn_upstream(&env, TOKEN_A, "fake");
    rt.send(json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
                   "params": {"protocolVersion": "2025-06-18", "capabilities": {},
                              "clientInfo": {"name": "claude-code", "version": "2.1.330"}}}))
        .await;
    let f = c.expect("mcp.upstream").await;
    let up = &f["payload"];
    assert_eq!(
        (&up["server"], &up["method"], &up["session_token"]),
        (&json!("fake"), &json!("initialize"), &json!(TOKEN_A)),
        "{f}"
    );
    c.send(
        json!({"id": f["id"], "type": "mcp.result", "payload": {"request_id": up["request_id"],
                  "result": {"upstream": {"serverInfo": {"name": "fake", "version": "1.0"},
                                          "instructions": "call ping first"}}}}),
    )
    .await;
    let r = rt.recv().await;
    assert_eq!(r["id"], 1);
    assert_eq!(r["result"]["serverInfo"]["name"], "fake", "{r}");
    assert_eq!(r["result"]["instructions"], "call ping first");
    assert_eq!(r["result"]["protocolVersion"], "2025-06-18");

    rt.send(json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}}))
        .await;
    let f = c.expect("mcp.upstream").await;
    c.send(json!({"id": f["id"], "type": "mcp.result", "payload": {"request_id": f["payload"]["request_id"],
                  "result": {"upstream": {"tools": [{"name": "ping", "inputSchema": {"type": "object"}}]}}}}))
        .await;
    let r = rt.recv().await;
    assert_eq!(r["result"]["tools"][0]["name"], "ping", "{r}");

    // The server's result as it is.
    rt.send(json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call",
                   "params": {"name": "ping", "arguments": {"x": 1}}}))
        .await;
    let f = c.expect("mcp.upstream").await;
    assert_eq!(f["payload"]["params"]["arguments"], json!({"x": 1}));
    // The agent's own relay call carries no line for the chat (a script's does, SPEC 0.321).
    assert!(f["payload"].get("script_call").is_none(), "{f}");
    let result = json!({"content": [{"type": "text", "text": "pong"}], "isError": false, "structuredContent": {"ok": true}});
    c.send(json!({"id": f["id"], "type": "mcp.result", "payload": {"request_id": f["payload"]["request_id"],
                  "result": {"upstream": result}}}))
        .await;
    let r = rt.recv().await;
    assert_eq!(r["result"], result, "{r}");

    // The hub's error is a tool error.
    rt.send(json!({"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {"name": "ping"}}))
        .await;
    let f = c.expect("mcp.upstream").await;
    c.send(json!({"id": f["id"], "type": "mcp.result", "payload": {"request_id": f["payload"]["request_id"],
                  "error": {"code": "mcp_timeout", "message": "the MCP server fake did not answer in 300 s"}}}))
        .await;
    let r = rt.recv().await;
    assert_eq!(r["result"]["isError"], true, "{r}");
    assert!(r["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .starts_with("mcp_timeout:"));

    // A large result: downloaded from the hub and checked.
    let big = json!({"content": [{"type": "text", "text": "y".repeat(2 * 1024 * 1024)}]});
    let bytes = serde_json::to_vec(&big).unwrap();
    let art = Uuid::now_v7();
    hub.artifacts.insert(
        art,
        FakeArtifact {
            name: "fake-result.json".into(),
            kind: "file".into(),
            mime: "application/json".into(),
            bytes: bytes.clone(),
        },
    );
    use sha2::Digest;
    let sha: String = sha2::Sha256::digest(&bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    rt.send(json!({"jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": {"name": "big"}}))
        .await;
    let f = c.expect("mcp.upstream").await;
    c.send(json!({"id": f["id"], "type": "mcp.result", "payload": {"request_id": f["payload"]["request_id"],
                  "result": {"upstream_artifact": {"id": art, "size": bytes.len(), "sha256": sha}}}}))
        .await;
    let r = rt.recv().await;
    assert_eq!(r["result"], big, "the large result whole");

    // A server the agent was not started with gets no frame.
    let mut other = Runtime::spawn_upstream(&env, TOKEN_A, "other");
    other
        .send(json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {}}))
        .await;
    let r = other.recv().await;
    assert!(
        r["error"]["message"]
            .as_str()
            .unwrap()
            .contains("not_found"),
        "{r}"
    );
    while let Some(f) = c.try_recv(Duration::from_millis(300)).await {
        assert_ne!(f["type"], "mcp.upstream", "no frame for it: {f}");
    }
    drop(rt);
    drop(other);
    w.stop().await;
}

/// Without `hub_mcp` the names in `session.start` are dropped: a relay gets nothing.
#[tokio::test]
async fn without_hub_mcp_no_server_is_relayed() {
    let (env, _hub, w, mut c, _sid) = setup().await;
    let sid = Uuid::now_v7();
    let mut p = start(&env, sid, TOKEN_B);
    p["mcp_servers"] = json!(["fake"]);
    c.frame("session.start", p).await;
    c.expect("ack").await;
    let mut rt = Runtime::spawn_upstream(&env, TOKEN_B, "fake");
    rt.send(json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {}}))
        .await;
    let r = rt.recv().await;
    assert!(
        r["error"]["message"]
            .as_str()
            .unwrap()
            .contains("not_found"),
        "{r}"
    );
    while let Some(f) = c.try_recv(Duration::from_millis(300)).await {
        assert_ne!(f["type"], "mcp.upstream", "no frame for it: {f}");
    }
    drop(rt);
    w.stop().await;
}

/// SPEC 0.311: the reactions of `session.start` make `hqc_react` listed, with its lines in the
/// instructions; `session.agent_reactions` without them is a `tools/list_changed`, and the next
/// list has no `hqc_react`.
#[tokio::test]
async fn hqc_react_follows_the_hubs_reactions() {
    let env = Env::new();
    let mut hub = FakeHub::start().await;
    let adapters = FakeAdapters::new();
    let mut w = start_worker(&env, &hub.url(), &adapters);
    let mut c = hub.accept().await;
    c.handshake().await;
    w.wait_status(|s| matches!(s, hqc_worker::connection::Status::Connected { .. }))
        .await;
    let sid = Uuid::now_v7();
    let mut p = start(&env, sid, TOKEN_A);
    p["agent_reactions"] =
        json!({"list": [{"emoji": "✅", "meaning": "Done"}, {"emoji": "👀", "meaning": "Seen"}]});
    let id = c.frame("session.start", p).await;
    assert_eq!(c.expect("ack").await["id"], id.as_str());

    let mut rt = Runtime::spawn(&env, Some(TOKEN_A));
    let r = rt
        .request(
            1,
            "initialize",
            json!({"protocolVersion": "2025-06-18", "capabilities": {},
                   "clientInfo": {"name": "claude-code", "version": "2.1.310"}}),
        )
        .await;
    assert!(r["result"]["instructions"]
        .as_str()
        .unwrap()
        .contains("hqc_react"));
    let list = |r: &Value| -> Vec<Value> { r["result"]["tools"].as_array().unwrap().clone() };
    let r = rt.request(2, "tools/list", json!({})).await;
    let react = list(&r)
        .into_iter()
        .find(|t| t["name"] == "hqc_react")
        .expect("hqc_react listed");
    assert_eq!(
        react["inputSchema"]["properties"]["emoji"]["enum"],
        json!(["✅", "👀"])
    );

    // The owner turns agents' reactions off.
    c.frame("session.agent_reactions", json!({"session_id": sid}))
        .await;
    let n = rt.recv().await;
    assert_eq!(n["method"], "notifications/tools/list_changed", "{n}");
    let r = rt.request(3, "tools/list", json!({})).await;
    assert!(!list(&r).iter().any(|t| t["name"] == "hqc_react"));
    drop(w);
}

// ---- hqc_card (SPEC 0.313): the daemon's checks and the script on the worker ----

/// Like [`setup`], with the worker's own binary as the program the scripts' `hqc-card` is.
async fn setup_cards() -> (Env, FakeHub, RunningWorker, HubConn, Uuid) {
    let env = Env::new();
    let mut hub = FakeHub::start().await;
    let adapters = FakeAdapters::new();
    adapters.set_mcp_program(std::path::PathBuf::from(binary()));
    let mut w = start_worker(&env, &hub.url(), &adapters);
    let mut c = hub.accept().await;
    c.handshake().await;
    w.wait_status(|s| matches!(s, hqc_worker::connection::Status::Connected { .. }))
        .await;
    let sid = Uuid::now_v7();
    start_session(&mut c, &env, sid, TOKEN_A).await;
    (env, hub, w, c, sid)
}

/// The next `event` frame of the inner type `ty` (the others are dropped).
async fn event_of(c: &mut HubConn, ty: &str) -> Value {
    // One that came while another frame was waited for (the card of the next call arrives before
    // the frame of the call just answered) is among the skipped.
    if let Some(i) = c
        .skipped
        .iter()
        .position(|f| f["type"] == "event" && f["payload"]["event"]["type"] == ty)
    {
        return c.skipped.remove(i);
    }
    loop {
        let f = c.expect("event").await;
        if f["payload"]["event"]["type"] == ty {
            return f;
        }
    }
}

/// The `card.state` frames that come within `d`.
async fn states_within(c: &mut HubConn, d: Duration) -> Vec<Value> {
    let deadline = tokio::time::Instant::now() + d;
    let mut out = vec![];
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        let Some(f) = c.maybe("event", left).await else {
            return out;
        };
        if f["payload"]["event"]["type"] == "card.state" {
            out.push(f["payload"]["event"]["payload"].clone());
        }
    }
}

/// Calls `hqc_card` and answers the call as the hub does once the owner allowed it, for a turn
/// with no cap (`cap: null`); returns the card's id and its `card` event frame.
async fn start_card(
    env: &Env,
    hub: &FakeHub,
    rt: &mut Runtime,
    c: &mut HubConn,
    call_id: u64,
    card: Uuid,
    command: &str,
) -> Value {
    start_card_with(
        env,
        hub,
        rt,
        c,
        call_id,
        card,
        command,
        json!({"cap": null}),
    )
    .await
}

/// [`start_card`] with only the fields of `extra` added to the hub's answer (`cap`, or none).
#[allow(clippy::too_many_arguments)]
async fn start_card_with(
    env: &Env,
    hub: &FakeHub,
    rt: &mut Runtime,
    c: &mut HubConn,
    call_id: u64,
    card: Uuid,
    command: &str,
    extra: Value,
) -> Value {
    std::fs::write(env.workspace().join("page.html"), b"<p>hi</p>").unwrap();
    rt.call_tool(
        call_id,
        "hqc_card",
        json!({"title": "Probe", "command": command, "page_file": "page.html"}),
    )
    .await;
    let f = c.expect("mcp.call").await;
    let page = hub.artifacts.uploads().last().unwrap().id;
    let mut answer = json!({"card": card, "run": true, "page": page});
    for (k, v) in extra.as_object().unwrap() {
        answer[k] = v.clone();
    }
    c.send(json!({"id": f["id"], "type": "mcp.result", "payload": {
        "request_id": f["payload"]["request_id"],
        "result": answer}}))
        .await;
    let ev = event_of(c, "card").await;
    let r = rt.recv().await;
    let (is_err, text) = result_text(&r);
    assert!(!is_err, "{r}");
    assert_eq!(
        serde_json::from_str::<Value>(&text).unwrap(),
        json!({"card": card})
    );
    ev
}

async fn ack_without_seq(c: &mut HubConn, frame: &Value) {
    c.send(json!({"id": frame["id"], "type": "ack",
                  "payload": {"event_id": frame["payload"]["event"]["event_id"]}}))
        .await;
}

fn alive(pid: i32) -> bool {
    unsafe { libc::kill(pid, 0) == 0 }
}

async fn pid_of(file: &std::path::Path) -> i32 {
    let deadline = std::time::Instant::now() + WAIT;
    loop {
        if let Ok(s) = std::fs::read_to_string(file) {
            if let Ok(p) = s.trim().parse() {
                return p;
            }
        }
        assert!(std::time::Instant::now() < deadline, "no pid file");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn gone(pid: i32) {
    let deadline = std::time::Instant::now() + WAIT;
    while alive(pid) {
        assert!(std::time::Instant::now() < deadline, "process {pid} lives");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// The daemon refuses before anything is uploaded or sent: a restricted session, a command a
/// `deny` rule stops, an unknown argument, a page outside the workspace, a missing page and a
/// page over 256 KiB.
#[tokio::test]
async fn a_card_the_daemon_refuses_uploads_nothing_and_sends_nothing() {
    let (env, hub, w, mut c, _sid) = setup_cards().await;
    let ws = env.workspace();
    std::fs::write(ws.join("page.html"), b"<p>hi</p>").unwrap();
    std::fs::write(ws.join("big.html"), vec![b'x'; 256 * 1024 + 1]).unwrap();
    let outside = env.dir.path().join("outside.html");
    std::fs::write(&outside, b"x").unwrap();
    let mut rt = Runtime::spawn(&env, Some(TOKEN_A));
    rt.initialize().await;

    let ok =
        |command: &str, page: &str| json!({"title": "T", "command": command, "page_file": page});
    let cases = [
        (ok("ssh host true", "page.html"), "invalid_args: "),
        (ok("true; sudo ls", "page.html"), "invalid_args: "),
        (ok("true", outside.to_str().unwrap()), "invalid_args: "),
        (ok("true", "big.html"), "invalid_args: "),
        (ok("true", "missing.html"), "not_found: "),
        (
            json!({"title": "T", "command": "true", "page_file": "page.html", "extra": 1}),
            "invalid_args: ",
        ),
        (json!({"title": "T", "command": "true"}), "invalid_args: "),
    ];
    for (n, (args, want)) in cases.into_iter().enumerate() {
        rt.call_tool(10 + n as u64, "hqc_card", args.clone()).await;
        let r = rt.recv().await;
        let (is_err, text) = result_text(&r);
        assert!(is_err && text.starts_with(want), "{args}: {text}");
    }

    // A session without a working folder runs no commands.
    let sid_b = Uuid::now_v7();
    let mut p = start(&env, sid_b, TOKEN_B);
    p["restricted"] = json!(true);
    let id = c.frame("session.start", p).await;
    assert_eq!(c.expect("ack").await["id"], id.as_str());
    let mut rt_b = Runtime::spawn(&env, Some(TOKEN_B));
    rt_b.initialize().await;
    rt_b.call_tool(2, "hqc_card", ok("true", "page.html")).await;
    let (is_err, text) = result_text(&rt_b.recv().await);
    assert!(is_err && text.starts_with("invalid_args: "), "{text}");

    assert!(hub.artifacts.uploads().is_empty());
    assert!(c
        .maybe("mcp.call", Duration::from_millis(300))
        .await
        .is_none());
    drop((rt, rt_b));
    w.stop().await;
}

/// A call that goes to the hub carries the page uploaded as `html`; a call cancelled before the
/// hub's `run` never starts its script; the hub's refusal goes to the agent as it is; a card
/// that already runs does not start twice.
#[tokio::test]
async fn a_card_script_starts_only_for_a_call_still_open_and_once() {
    let (env, hub, w, mut c, _sid) = setup_cards().await;
    let ws = env.workspace();
    std::fs::write(ws.join("page.html"), b"<p>hi</p>").unwrap();
    let mut rt = Runtime::spawn(&env, Some(TOKEN_A));
    rt.initialize().await;

    let marker = ws.join("started");
    let command = format!("echo x >> {}; sleep 30", marker.display());
    let args =
        json!({"title": "T", "command": command, "page_file": "page.html", "replaces": "abc"});
    rt.call_tool(2, "hqc_card", args.clone()).await;
    let f = c.expect("mcp.call").await;
    let up = hub.artifacts.uploads().pop().unwrap();
    assert_eq!(up.headers["x-hqc-artifact-kind"], "html");
    assert_eq!(up.body, b"<p>hi</p>");
    assert_eq!(f["payload"]["tool"], "hqc_card");
    assert_eq!(
        f["payload"]["args"],
        json!({"artifact_id": up.id, "title": "T", "command": command,
               "page_file": ws.join("page.html").canonicalize().unwrap().display().to_string(),
               "replaces": "abc"})
    );
    // Cancelled, and then the hub says run: nothing starts.
    rt.send(
        json!({"jsonrpc": "2.0", "method": "notifications/cancelled",
                   "params": {"requestId": 2, "reason": "timeout"}}),
    )
    .await;
    c.expect("mcp.cancel").await;
    c.send(json!({"id": f["id"], "type": "mcp.result", "payload": {
        "request_id": f["payload"]["request_id"],
        "result": {"card": Uuid::now_v7(), "run": true, "page": up.id}}}))
        .await;
    assert!(c.maybe("event", Duration::from_millis(600)).await.is_none());
    assert!(!marker.exists(), "the script of a cancelled call ran");

    // The hub's refusal goes to the agent as it is.
    rt.call_tool(3, "hqc_card", args.clone()).await;
    let f = c.expect("mcp.call").await;
    c.send(json!({"id": f["id"], "type": "mcp.result", "payload": {
        "request_id": f["payload"]["request_id"], "result": {"denied": true}}}))
        .await;
    let (is_err, text) = result_text(&rt.recv().await);
    assert!(!is_err);
    assert_eq!(
        serde_json::from_str::<Value>(&text).unwrap(),
        json!({"denied": true})
    );
    assert!(!marker.exists());

    // Started once, though the hub answers run twice for the same card.
    let card = Uuid::now_v7();
    let _ = start_card(&env, &hub, &mut rt, &mut c, 4, card, &command).await;
    rt.call_tool(5, "hqc_card", args.clone()).await;
    let f = c.expect("mcp.call").await;
    let page = hub.artifacts.uploads().last().unwrap().id;
    c.send(json!({"id": f["id"], "type": "mcp.result", "payload": {
        "request_id": f["payload"]["request_id"],
        "result": {"card": card, "run": true, "page": page}}}))
        .await;
    let (is_err, _) = result_text(&rt.recv().await);
    assert!(!is_err);
    assert!(c.maybe("event", Duration::from_millis(300)).await.is_none());
    let n = std::fs::read_to_string(&marker).unwrap().lines().count();
    assert_eq!(n, 1, "one script for one card");
    drop(rt);
    w.stop().await;
}

/// The whole way of a card: nothing goes before the hub acked its `card` event; then the
/// values, whole; a press reaches the script and is acked; a stop ends it as `stopped` and kills
/// its process group.
#[tokio::test]
async fn a_card_script_sets_values_hears_presses_and_is_stopped() {
    let (env, hub, w, mut c, _sid) = setup_cards().await;
    let pidf = env.workspace().join("pid");
    let childf = env.workspace().join("child");
    let mut rt = Runtime::spawn(&env, Some(TOKEN_A));
    rt.initialize().await;
    let command = format!(
        "echo $$ > {}; sleep 60 & echo $! > {}; \
         printf '{{\"set\":{{\"n\":1,\"s\":\"a\"}}}}\\n' >&3; \
         while read id <&4; do printf '{{\"set\":{{\"pressed\":\"%s\"}}}}\\n' \"$id\" >&3; done",
        pidf.display(),
        childf.display()
    );
    let card = Uuid::now_v7();
    let ev = start_card(&env, &hub, &mut rt, &mut c, 2, card, &command).await;
    let p = &ev["payload"]["event"]["payload"];
    assert_eq!(p["card_id"], card.to_string());
    assert_eq!(p["title"], "Probe");
    assert_eq!(p["command"], command);
    assert_eq!(p["artifact_id"], hub.artifacts.uploads()[0].id.to_string());
    assert!(p["request_id"].as_str().is_some());
    let pid = pid_of(&pidf).await;
    let child = pid_of(&childf).await;

    // The script has written, but nothing goes before the ack.
    assert!(states_within(&mut c, Duration::from_millis(500))
        .await
        .is_empty());
    c.ack_event(&ev, 7).await;
    let st = states_within(&mut c, Duration::from_millis(600)).await;
    assert_eq!(st[0]["full"], true, "{st:?}");
    assert_eq!(st[0]["card_id"], card.to_string());
    assert_eq!(st[0]["values"], json!({"n": 1, "s": "a"}));

    // A press reaches the script; the ack does not wait for it.
    let id = c
        .frame("card.press", json!({"card_id": card, "id": "go"}))
        .await;
    assert_eq!(c.expect("ack").await["id"], id.as_str());
    let st = states_within(&mut c, Duration::from_millis(800)).await;
    assert_eq!(
        st.last().unwrap()["values"],
        json!({"pressed": "go"}),
        "{st:?}"
    );
    assert_eq!(st.last().unwrap()["full"], false);

    // An unknown card is acked too.
    let id = c
        .frame("card.press", json!({"card_id": Uuid::now_v7(), "id": "x"}))
        .await;
    assert_eq!(c.expect("ack").await["id"], id.as_str());

    let id = c.frame("card.stop", json!({"card_id": card})).await;
    assert_eq!(c.expect("ack").await["id"], id.as_str());
    let end = event_of(&mut c, "card.ended").await;
    let e = &end["payload"]["event"]["payload"];
    assert_eq!(e["state"], "stopped", "{e}");
    assert_eq!(e["card_id"], card.to_string());
    assert_eq!(e["values"], json!({"n": 1, "s": "a", "pressed": "go"}));
    assert_eq!(e["artifact_id"], hub.artifacts.uploads()[0].id.to_string());
    gone(pid).await;
    // What the script left running dies with its group, not only its leader.
    gone(child).await;
    // A stop of a card that is gone is acked too.
    let id = c.frame("card.stop", json!({"card_id": card})).await;
    assert_eq!(c.expect("ack").await["id"], id.as_str());
    drop(rt);
    w.stop().await;
}

/// The end by the exit code: 0 is `done` with the values it set; another code is `failed` with
/// the tail of stderr, the code, and a signal is named.
#[tokio::test]
async fn a_card_script_ends_done_or_failed_with_its_tail() {
    let (env, hub, w, mut c, _sid) = setup_cards().await;
    let mut rt = Runtime::spawn(&env, Some(TOKEN_A));
    rt.initialize().await;

    let card = Uuid::now_v7();
    let ev = start_card(
        &env,
        &hub,
        &mut rt,
        &mut c,
        2,
        card,
        "printf '{\"set\":{\"x\":2}}\\n' >&3",
    )
    .await;
    c.ack_event(&ev, 1).await;
    let e = event_of(&mut c, "card.ended").await;
    let e = &e["payload"]["event"]["payload"];
    assert_eq!(e["state"], "done", "{e}");
    assert_eq!(e["values"], json!({"x": 2}));
    assert!(e.get("code").is_none(), "{e}");

    let card = Uuid::now_v7();
    let ev = start_card(
        &env,
        &hub,
        &mut rt,
        &mut c,
        3,
        card,
        "echo first >&2; echo oops >&2; exit 3",
    )
    .await;
    c.ack_event(&ev, 2).await;
    let e = event_of(&mut c, "card.ended").await;
    let e = &e["payload"]["event"]["payload"];
    assert_eq!(e["state"], "failed", "{e}");
    assert_eq!(e["code"], 3);
    assert_eq!(e["error_tail"], "first\noops\n");

    let card = Uuid::now_v7();
    let ev = start_card(&env, &hub, &mut rt, &mut c, 4, card, "kill -KILL $$").await;
    c.ack_event(&ev, 3).await;
    let e = event_of(&mut c, "card.ended").await;
    let e = &e["payload"]["event"]["payload"];
    assert_eq!(e["state"], "failed", "{e}");
    assert_eq!(e["signal"], "SIGKILL");
    assert!(e.get("code").is_none() || e["code"].is_null());
    drop(rt);
    w.stop().await;
}

/// An ack without a `seq` (the hub did not take the event) stops the script and forgets the
/// card: no `card.ended`, no values.
#[tokio::test]
async fn a_card_the_hub_did_not_take_is_stopped_and_forgotten() {
    let (env, hub, w, mut c, _sid) = setup_cards().await;
    let pidf = env.workspace().join("pid");
    let mut rt = Runtime::spawn(&env, Some(TOKEN_A));
    rt.initialize().await;
    let command = format!(
        "echo $$ > {}; printf '{{\"set\":{{\"n\":1}}}}\\n' >&3; sleep 60",
        pidf.display()
    );
    let ev = start_card(&env, &hub, &mut rt, &mut c, 2, Uuid::now_v7(), &command).await;
    let pid = pid_of(&pidf).await;
    ack_without_seq(&mut c, &ev).await;
    gone(pid).await;
    assert!(c
        .maybe("event", Duration::from_millis(1200))
        .await
        .is_none());
    drop(rt);
    w.stop().await;
}

/// A worker that stops ends its cards as `lost`, whatever they were doing, and kills the
/// scripts' processes.
#[tokio::test]
async fn a_worker_stop_ends_the_cards_lost() {
    let (env, hub, w, mut c, _sid) = setup_cards().await;
    let pidf = env.workspace().join("pid");
    let childf = env.workspace().join("child");
    let mut rt = Runtime::spawn(&env, Some(TOKEN_A));
    rt.initialize().await;
    let command = format!(
        "echo $$ > {}; printf '{{\"set\":{{\"n\":5}}}}\\n' >&3; trap '' TERM; \
         sleep 60 & echo $! > {}; wait",
        pidf.display(),
        childf.display()
    );
    let ev = start_card(&env, &hub, &mut rt, &mut c, 2, Uuid::now_v7(), &command).await;
    c.ack_event(&ev, 1).await;
    let pid = pid_of(&pidf).await;
    let child = pid_of(&childf).await;
    states_within(&mut c, Duration::from_millis(500)).await;
    drop(rt);
    w.stop().await;
    gone(pid).await;
    gone(child).await;
    let ob = Outbox::open(&env.outbox()).unwrap();
    let entries = ob.after(0, i64::MAX).unwrap();
    let ended: Vec<_> = entries
        .iter()
        .filter(|e| e.event["type"] == "card.ended")
        .collect();
    assert_eq!(ended.len(), 1, "{entries:?}");
    assert_eq!(ended[0].event["payload"]["state"], "lost");
    assert_eq!(ended[0].event["payload"]["values"], json!({"n": 5}));
}

/// `sh` that exits with a process left behind: the card is `done` by the exit code, and the
/// process does not outlive it (the worker drains the channel, then signals the whole group).
#[tokio::test]
async fn a_process_the_script_leaves_behind_dies_when_the_card_ends() {
    let (env, hub, w, mut c, _sid) = setup_cards().await;
    let childf = env.workspace().join("child");
    let mut rt = Runtime::spawn(&env, Some(TOKEN_A));
    rt.initialize().await;
    let command = format!("sleep 60 & echo $! > {}; exit 0", childf.display());
    let ev = start_card(&env, &hub, &mut rt, &mut c, 2, Uuid::now_v7(), &command).await;
    c.ack_event(&ev, 1).await;
    let child = pid_of(&childf).await;
    let e = event_of(&mut c, "card.ended").await;
    assert_eq!(e["payload"]["event"]["payload"]["state"], "done", "{e}");
    gone(child).await;
    drop(rt);
    w.stop().await;
}

/// The worker's ends of a card's channel are close-on-exec: the script of a second card sees the
/// descriptors the first one saw (0 to 4, and whatever the worker itself got from its parent
/// without close-on-exec, as a CI runner's) and nothing of the first card's pipes.
#[tokio::test]
async fn a_script_inherits_only_its_own_channel() {
    let (env, hub, w, mut c, _sid) = setup_cards().await;
    let (seen1, seen2) = (env.workspace().join("seen1"), env.workspace().join("seen2"));
    // `[` is a builtin: it looks at the shell's own descriptors, and opens none.
    let list = |to: &std::path::Path| {
        format!(
            "out=; n=0; while [ $n -lt 1024 ]; do [ -e /dev/fd/$n ] && out=\"$out $n\"; n=$((n+1)); done; \
             echo $out > {}",
            to.display()
        )
    };
    let mut rt = Runtime::spawn(&env, Some(TOKEN_A));
    rt.initialize().await;
    let command = format!("{}; while read id <&4; do :; done", list(&seen1));
    let first = start_card(&env, &hub, &mut rt, &mut c, 2, Uuid::now_v7(), &command).await;
    c.ack_event(&first, 1).await;
    let second = start_card(
        &env,
        &hub,
        &mut rt,
        &mut c,
        3,
        Uuid::now_v7(),
        &list(&seen2),
    )
    .await;
    c.ack_event(&second, 2).await;
    let e = event_of(&mut c, "card.ended").await;
    assert_eq!(e["payload"]["event"]["payload"]["state"], "done", "{e}");
    let mut first_saw = String::new();
    for _ in 0..100 {
        first_saw = std::fs::read_to_string(&seen1).unwrap_or_default();
        if first_saw.ends_with('\n') {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(first_saw.trim().starts_with("0 1 2 3 4"), "{first_saw}");
    assert_eq!(std::fs::read_to_string(&seen2).unwrap(), first_saw);
    drop(rt);
    w.stop().await;
}

/// A script that sets values faster than five a second: the frames are few and the last value
/// arrives; `hqc-card set` is the command the script calls.
#[tokio::test]
async fn fast_values_go_at_most_five_times_a_second_and_the_last_arrives() {
    let (env, hub, w, mut c, _sid) = setup_cards().await;
    let mut rt = Runtime::spawn(&env, Some(TOKEN_A));
    rt.initialize().await;
    let command = "i=0; while [ $i -lt 400 ]; do hqc-card set n:=$i k=v$i || exit 9; \
                   i=$((i+1)); done; sleep 1";
    let ev = start_card(&env, &hub, &mut rt, &mut c, 2, Uuid::now_v7(), command).await;
    c.ack_event(&ev, 1).await;
    let start = std::time::Instant::now();
    let mut frames = vec![];
    let end = loop {
        let f = c.expect("event").await;
        match f["payload"]["event"]["type"].as_str() {
            Some("card.state") => frames.push(f["payload"]["event"]["payload"].clone()),
            Some("card.ended") => break f,
            _ => {}
        }
    };
    let took = start.elapsed().as_secs_f64();
    let e = &end["payload"]["event"]["payload"];
    assert_eq!(e["state"], "done", "{e}");
    assert_eq!(e["values"], json!({"n": 399, "k": "v399"}));
    let last = frames.last().unwrap();
    assert_eq!(last["values"]["n"], 399, "the last value arrives: {last}");
    assert!(
        frames.len() as f64 <= took * 5.0 + 2.0,
        "{} frames in {took:.1} s",
        frames.len()
    );
    assert!(frames.len() < 100);
    drop(rt);
    w.stop().await;
}

/// Lines the worker cannot take: a value or all values over the limits, a line that is not
/// JSON of the right shape. They change nothing, and the tail says so.
#[tokio::test]
async fn bad_lines_change_nothing_and_the_tail_says_why() {
    let (env, hub, w, mut c, _sid) = setup_cards().await;
    let mut rt = Runtime::spawn(&env, Some(TOKEN_A));
    rt.initialize().await;
    let command = "printf '{\"set\":{\"ok\":1}}\\n' >&3; echo 'not json' >&3; \
                   head -c 300000 /dev/zero | tr '\\0' x | sed 's/^/{\"set\":{\"big\":\"/; s/$/\"}}/' >&3; echo >&3; \
                   head -c 700000 /dev/zero | tr '\\0' y >&3; echo >&3; \
                   printf '{\"set\":{\"after\":2}}\\n' >&3; sleep 30";
    let ev = start_card(&env, &hub, &mut rt, &mut c, 2, Uuid::now_v7(), command).await;
    c.ack_event(&ev, 1).await;
    let mut values = json!({});
    let mut tail = String::new();
    let deadline = std::time::Instant::now() + WAIT;
    while values.get("after").is_none() || !tail.contains("values too large") {
        assert!(std::time::Instant::now() < deadline, "{values} {tail:?}");
        for s in states_within(&mut c, Duration::from_millis(300)).await {
            if let Some(m) = s["values"].as_object() {
                for (k, v) in m {
                    values[k] = v.clone();
                }
            }
            if let Some(t) = s["error_tail"].as_str() {
                tail = t.to_string();
            }
        }
    }
    assert_eq!(values, json!({"ok": 1, "after": 2}));
    assert!(tail.contains("hqc: bad channel line"), "{tail:?}");
    assert!(tail.contains("hqc: value too large"), "{tail:?}");
    assert!(tail.contains("hqc: values too large"), "{tail:?}");
    let id = c.frame("card.stop", json!({"card_id": Uuid::nil()})).await;
    assert_eq!(c.expect("ack").await["id"], id.as_str());
    drop(rt);
    w.stop().await;
}

/// A script that does not read its presses: the ones that do not fit are dropped, and the tail
/// says so; the worker is not blocked.
#[tokio::test]
async fn presses_that_do_not_fit_are_dropped_and_the_tail_says_so() {
    let (env, hub, w, mut c, _sid) = setup_cards().await;
    let mut rt = Runtime::spawn(&env, Some(TOKEN_A));
    rt.initialize().await;
    let card = Uuid::now_v7();
    let ev = start_card(&env, &hub, &mut rt, &mut c, 2, card, "sleep 60").await;
    c.ack_event(&ev, 1).await;
    let id = "p".repeat(1000);
    for _ in 0..200 {
        let f = c
            .frame("card.press", json!({"card_id": card, "id": id}))
            .await;
        assert_eq!(c.expect("ack").await["id"], f.as_str());
    }
    let mut tail = String::new();
    let deadline = std::time::Instant::now() + WAIT;
    while !tail.contains("hqc: press dropped") {
        assert!(std::time::Instant::now() < deadline, "{tail:?}");
        for s in states_within(&mut c, Duration::from_millis(300)).await {
            if let Some(t) = s["error_tail"].as_str() {
                tail = t.to_string();
            }
        }
    }
    drop(rt);
    w.stop().await;
}

/// `hqc-card set` when the worker is gone (the descriptor has no reader): exit 1, and the
/// whole process group of the script gets SIGTERM, so a shell loop ends.
#[test]
fn hqc_card_set_without_a_worker_stops_its_group_and_exits_one() {
    use std::os::unix::process::{CommandExt, ExitStatusExt};
    let d = tempfile::tempdir().unwrap();
    let link = d.path().join("hqc-card");
    std::os::unix::fs::symlink(binary(), &link).unwrap();
    let run = |program: &str, args: &[&str]| {
        let mut fds = [0i32; 2];
        assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
        unsafe { libc::close(fds[0]) };
        let w = fds[1];
        let mut cmd = std::process::Command::new(program);
        cmd.args(args)
            .env("PATH", format!("{}:/usr/bin:/bin", d.path().display()))
            .env("HQC_CARD_FD", "3")
            .process_group(0);
        unsafe {
            cmd.pre_exec(move || {
                if libc::dup2(w, 3) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let st = cmd.status().unwrap();
        unsafe { libc::close(w) };
        st
    };
    // Called directly: it ignores its own SIGTERM and exits with 1.
    let st = run(link.to_str().unwrap(), &["set", "a=1"]);
    assert_eq!(st.code(), Some(1), "{st:?}");
    // The shell that called it is stopped by the group's SIGTERM before its next command.
    let st = run("sh", &["-c", "hqc-card set a=1; sleep 30"]);
    assert_eq!(st.signal(), Some(libc::SIGTERM), "{st:?}");
}

// ---- MCP calls from the agent's scripts (SPEC 0.321) ----

/// What a script test sets up: the worker's flag and `[permissions]`, the session's mode and
/// start payload, and more of the environment's tables.
struct Setup {
    flag: bool,
    mode: &'static str,
    permissions: String,
    pid: Option<u32>,
    runtime: Option<&'static str>,
    approver: bool,
    allow_rules: Vec<&'static str>,
    env_extra: String,
}

impl Setup {
    fn new(mode: &'static str) -> Self {
        Self {
            flag: true,
            mode,
            permissions: String::new(),
            pid: None,
            runtime: None,
            approver: false,
            allow_rules: vec![],
            env_extra: String::new(),
        }
    }
}

/// A worker whose environment has `hub_mcp`, with `script_mcp` as asked and `permissions` (the
/// body of `[permissions]`) as given.
fn script_config(env: &Env, hub_url: &str, s: &Setup) -> hqc_worker::config::Config {
    let toml = format!(
        "{}script_mcp = {}\n[permissions]\n{}\n[environments.mcp]\nhub_mcp = true\n{}\
         [[env_bindings]]\npath = {:?}\nenvironment = \"mcp\"\n",
        env.config_toml(hub_url),
        s.flag,
        s.permissions,
        s.env_extra,
        env.workspace().display().to_string(),
    );
    hqc_worker::config::Config::parse(&toml).unwrap()
}

type ScriptWorld = (Env, FakeHub, RunningWorker, HubConn, Uuid, FakeAdapters);

/// Starts a worker and a session with the hub server `fake` given, as `s` says.
async fn script_world(s: Setup) -> ScriptWorld {
    let env = Env::new();
    let mut hub = FakeHub::start().await;
    let adapters = FakeAdapters::new();
    if s.pid.is_some() {
        adapters.set_pid(s.pid);
    }
    adapters.set_mcp_program(std::path::PathBuf::from(binary()));
    if s.runtime.is_some() {
        adapters.support(hqc_proto::frame::Runtime::Codex);
    }
    let cfg = script_config(&env, &hub.url(), &s);
    let mut w = start_worker_with(&env, cfg, &adapters);
    let mut c = hub.accept().await;
    c.handshake().await;
    w.wait_status(|st| matches!(st, hqc_worker::connection::Status::Connected { .. }))
        .await;
    let sid = Uuid::now_v7();
    let mut p = start(&env, sid, TOKEN_A);
    p["mcp_servers"] = json!(["fake"]);
    p["permission_mode"] = json!(s.mode);
    if let Some(r) = s.runtime {
        p["runtime"] = json!(r);
    }
    if s.approver {
        p["approver"] = json!(true);
    }
    if !s.allow_rules.is_empty() {
        p["allow_rules"] = json!(s.allow_rules);
    }
    let id = c.frame("session.start", p).await;
    let ack = c.expect("ack").await;
    assert_eq!(ack["id"], id.as_str(), "{ack}");
    (env, hub, w, c, sid, adapters)
}

async fn script_setup(flag: bool, mode: &'static str, permissions: &str) -> ScriptWorld {
    let mut s = Setup::new(mode);
    s.flag = flag;
    s.permissions = permissions.into();
    script_world(s).await
}

/// [`script_setup`] with the agent's process id as the fake adapter reports it at the start.
async fn script_setup_with(
    flag: bool,
    mode: &'static str,
    permissions: &str,
    pid: Option<u32>,
) -> ScriptWorld {
    let mut s = Setup::new(mode);
    s.flag = flag;
    s.permissions = permissions.into();
    s.pid = pid;
    script_world(s).await
}

/// `hqc-worker mcp call <server> <tool> <args>` on the test process's socket, a child of the
/// test process, which the fake adapter reports as the agent.
fn script_call(
    env: &Env,
    server: &str,
    tool: &str,
    args: &str,
) -> tokio::task::JoinHandle<std::process::Output> {
    let mut cmd = tokio::process::Command::new(binary());
    cmd.args(["mcp", "call", server, tool, args, "--socket"])
        .arg(env.mcp_socket())
        .env_remove(hqc_worker::mcp::TOKEN_ENV)
        .stdin(Stdio::null())
        .kill_on_drop(true);
    tokio::spawn(async move { cmd.output().await.unwrap() })
}

fn stderr_of(o: &std::process::Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

/// Answers the `mcp.upstream` frame that comes next with `result` as the hub does.
async fn upstream_answer(c: &mut HubConn, result: Value) -> Value {
    let f = c.expect("mcp.upstream").await;
    c.send(json!({"id": f["id"], "type": "mcp.result", "payload": {
        "request_id": f["payload"]["request_id"], "result": {"upstream": result}}}))
        .await;
    f
}

async fn respond(c: &mut HubConn, sid: Uuid, req: &str, option: &str) {
    c.frame(
        "approval.response",
        json!({"session_id": sid, "request_id": req, "option_id": option}),
    )
    .await;
}

/// No permission card comes within `d`: the other events (the lines of the calls that ran) may.
async fn no_card_within(c: &mut HubConn, d: Duration) {
    assert!(
        !c.skipped
            .iter()
            .any(|f| f["payload"]["event"]["type"] == "approval.request"),
        "a card came"
    );
    let deadline = tokio::time::Instant::now() + d;
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        let Some(f) = c.maybe("event", left).await else {
            return;
        };
        assert_ne!(f["payload"]["event"]["type"], "approval.request", "{f}");
    }
}

fn calls_to_adapter(adapters: &FakeAdapters) -> usize {
    adapters
        .calls()
        .iter()
        .filter(|c| matches!(c, FakeCall::Approval { .. }))
        .count()
}

/// A script of the agent calls the hub's server with no token, in Allow all at once; the result is
/// printed and an `isError` result is exit 1.
#[tokio::test]
async fn a_script_the_agent_started_calls_a_hub_server_without_a_token() {
    let (env, _hub, w, mut c, _sid, _a) = script_setup(true, "allow_all", "allow_all = true").await;
    let run = script_call(&env, "fake", "ping", r#"{"x":1}"#);
    let f = upstream_answer(
        &mut c,
        json!({"content": [{"type": "text", "text": "pong"}], "isError": false}),
    )
    .await;
    let up = &f["payload"];
    assert_eq!(
        (&up["server"], &up["method"], &up["session_token"]),
        (&json!("fake"), &json!("tools/call"), &json!(TOKEN_A)),
        "{f}"
    );
    assert_eq!(up["params"], json!({"name": "ping", "arguments": {"x": 1}}));
    let out = run.await.unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", stderr_of(&out));
    let printed: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(printed["content"][0]["text"], "pong");

    let run = script_call(&env, "fake", "ping", "{}");
    upstream_answer(&mut c, json!({"content": [], "isError": true})).await;
    assert_eq!(run.await.unwrap().status.code(), Some(1));
    // No card in Allow all.
    no_card_within(&mut c, Duration::from_millis(300)).await;
    w.stop().await;
}

/// A process that is no descendant of the agent is refused, with no frame to the hub.
#[tokio::test]
async fn a_script_outside_the_agents_process_tree_is_refused() {
    let mut other = std::process::Command::new("sleep")
        .arg("30")
        .spawn()
        .unwrap();
    let (env, _hub, w, mut c, _sid, _a) =
        script_setup_with(true, "auto", "", Some(other.id())).await;
    let out = script_call(&env, "fake", "ping", "{}").await.unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(
        stderr_of(&out).contains("not part of a session"),
        "{}",
        stderr_of(&out)
    );
    assert!(c
        .maybe("mcp.upstream", Duration::from_millis(300))
        .await
        .is_none());
    other.kill().unwrap();
    other.wait().unwrap();
    w.stop().await;
}

/// Without `script_mcp` every call is refused and says which setting.
#[tokio::test]
async fn a_script_call_is_refused_where_script_mcp_is_off() {
    let (env, _hub, w, mut c, _sid, _a) = script_setup(false, "auto", "").await;
    let out = script_call(&env, "fake", "ping", "{}").await.unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(
        stderr_of(&out).contains("script_mcp"),
        "{}",
        stderr_of(&out)
    );
    assert!(c
        .maybe("mcp.upstream", Duration::from_millis(300))
        .await
        .is_none());
    w.stop().await;
}

/// `hqc`, a server the session was not given, and a machine server get no frame; a tokenless
/// connection is served nothing else: no local spec, no call, no reactions.
#[tokio::test]
async fn a_script_reaches_hub_servers_only() {
    let mut setup = Setup::new("auto");
    setup.env_extra =
        "[environments.mcp.mcp_servers.local-thing]\ncommand = \"/bin/true\"\n".into();
    let (env, _hub, w, mut c, _sid, _a) = script_world(setup).await;
    for (server, why) in [
        ("hqc", "not reachable from a script"),
        ("other", "was not given the hub's MCP server other"),
        ("local-thing", "a server of this machine"),
    ] {
        let out = script_call(&env, server, "ping", "{}").await.unwrap();
        assert_eq!(out.status.code(), Some(2), "{server}");
        assert!(
            stderr_of(&out).contains(why),
            "{server}: {}",
            stderr_of(&out)
        );
    }
    assert!(c
        .maybe("mcp.upstream", Duration::from_millis(300))
        .await
        .is_none());

    use hqc_worker::mcp::{FromDaemon, ToDaemon};
    use tokio::net::UnixStream;
    let s = UnixStream::connect(env.mcp_socket()).await.unwrap();
    let (r, mut wr) = s.into_split();
    let mut lines = BufReader::new(r).lines();
    let send = |m: ToDaemon| format!("{}\n", serde_json::to_string(&m).unwrap());
    wr.write_all(send(ToDaemon::ScriptHello).as_bytes())
        .await
        .unwrap();
    let ready: FromDaemon =
        serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
    assert_eq!(ready, FromDaemon::Ready);
    for m in [
        ToDaemon::Local {
            id: 1,
            server: "x".into(),
        },
        ToDaemon::Call {
            id: 2,
            tool: "hqc_list_sessions".into(),
            args: json!({}),
        },
        ToDaemon::Reactions { id: 3 },
    ] {
        let s = UnixStream::connect(env.mcp_socket()).await.unwrap();
        let (r, mut wr) = s.into_split();
        let mut lines = BufReader::new(r).lines();
        wr.write_all(send(ToDaemon::ScriptHello).as_bytes())
            .await
            .unwrap();
        let _: FromDaemon =
            serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        wr.write_all(send(m.clone()).as_bytes()).await.unwrap();
        let answer: FromDaemon =
            serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        assert!(
            matches!(answer, FromDaemon::Refused { .. }),
            "{m:?}: {answer:?}"
        );
    }
    w.stop().await;
}

/// In Ask a call raises a permission card to the owner and waits: allowed once it runs, the
/// session answer lets the next call run at once, a deny is a refusal; none of the answers
/// reaches the adapter.
#[tokio::test]
async fn a_script_call_in_ask_mode_goes_through_a_card() {
    let (env, _hub, w, mut c, sid, adapters) = script_setup(true, "ask", "").await;
    let run = script_call(&env, "fake", "ping", r#"{"x":1}"#);
    let ev = event_of(&mut c, "approval.request").await;
    let p = &ev["payload"]["event"]["payload"];
    assert_eq!(p["tool"], "mcp__fake__ping");
    assert_ne!(
        p["approver_mode"], true,
        "the owner answers, not an approver"
    );
    let ids: Vec<&str> = p["options"]
        .as_array()
        .unwrap()
        .iter()
        .map(|o| o["id"].as_str().unwrap())
        .collect();
    for want in ["once", "session", "deny"] {
        assert!(ids.contains(&want), "{ids:?}");
    }
    let req = p["request_id"].as_str().unwrap().to_string();
    assert!(
        c.maybe("mcp.upstream", Duration::from_millis(300))
            .await
            .is_none(),
        "nothing goes before the owner answers"
    );
    respond(&mut c, sid, &req, "once").await;
    upstream_answer(&mut c, json!({"content": [], "isError": false})).await;
    assert_eq!(run.await.unwrap().status.code(), Some(0));

    // Once does not carry over: the next call asks again; "session" lets it run and the one
    // after it too, with no card.
    let run = script_call(&env, "fake", "ping", "{}");
    let ev = event_of(&mut c, "approval.request").await;
    let req = ev["payload"]["event"]["payload"]["request_id"]
        .as_str()
        .unwrap()
        .to_string();
    respond(&mut c, sid, &req, "session").await;
    upstream_answer(&mut c, json!({"content": [], "isError": false})).await;
    assert_eq!(run.await.unwrap().status.code(), Some(0));
    // "Allow for this session" is the whole tool, whatever the arguments.
    let run = script_call(&env, "fake", "ping", r#"{"y":2}"#);
    upstream_answer(&mut c, json!({"content": [], "isError": false})).await;
    assert_eq!(run.await.unwrap().status.code(), Some(0));
    no_card_within(&mut c, Duration::from_millis(300)).await;

    // The answer to a card of a script never reaches the adapter.
    assert_eq!(calls_to_adapter(&adapters), 0);
    w.stop().await;
}

/// A deny answer ends the call as a refusal with no frame to the hub.
#[tokio::test]
async fn a_denied_script_call_is_a_refusal() {
    let (env, _hub, w, mut c, sid, adapters) = script_setup(true, "ask", "").await;
    let run = script_call(&env, "fake", "ping", "{}");
    let ev = event_of(&mut c, "approval.request").await;
    let req = ev["payload"]["event"]["payload"]["request_id"]
        .as_str()
        .unwrap();
    c.frame(
        "approval.response",
        json!({"session_id": sid, "request_id": req, "option_id": "deny"}),
    )
    .await;
    let out = run.await.unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(stderr_of(&out).contains("denied"), "{}", stderr_of(&out));
    assert!(c
        .maybe("mcp.upstream", Duration::from_millis(300))
        .await
        .is_none());
    assert_eq!(calls_to_adapter(&adapters), 0);
    w.stop().await;
}

/// A `deny` rule of `[permissions]` refuses before any card, in every mode.
#[tokio::test]
async fn a_deny_rule_stops_a_script_call() {
    let (env, _hub, w, mut c, _sid, _a) =
        script_setup(true, "auto", "deny = [\"mcp__fake__danger\"]").await;
    let out = script_call(&env, "fake", "danger", "{}").await.unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(
        stderr_of(&out).contains("mcp__fake__danger"),
        "{}",
        stderr_of(&out)
    );
    assert!(c
        .maybe("mcp.upstream", Duration::from_millis(300))
        .await
        .is_none());
    w.stop().await;
}

/// A live card's script keeps calling after the agent's process is gone (SPEC 0.321): the
/// session's registration outlives the agent, and a card made by a turn with no cap runs in the
/// session's mode (Allow all here).
#[tokio::test]
async fn a_card_script_calls_after_the_agent_stopped() {
    let (env, hub, w, mut c, sid, _a) = script_setup(true, "allow_all", "allow_all = true").await;
    let trigger = env.workspace().join("go");
    let command = format!(
        "while [ ! -e {t} ]; do sleep 0.05; done; {bin} mcp call fake ping '{{}}' --socket {sock} \
         > {out} 2> {err}; echo $? > {code}",
        t = trigger.display(),
        bin = binary(),
        sock = env.mcp_socket().display(),
        out = env.workspace().join("out").display(),
        err = env.workspace().join("err").display(),
        code = env.workspace().join("code").display(),
    );
    let mut rt = Runtime::spawn(&env, Some(TOKEN_A));
    rt.initialize().await;
    let card = Uuid::now_v7();
    let ev = start_card(&env, &hub, &mut rt, &mut c, 2, card, &command).await;
    c.ack_event(&ev, 1).await;
    // The agent goes.
    let id = c.frame("session.kill", json!({"session_id": sid})).await;
    let ack = c.expect("ack").await;
    assert_eq!(ack["id"], id.as_str());
    std::fs::write(&trigger, b"1").unwrap();
    upstream_answer(
        &mut c,
        json!({"content": [{"type": "text", "text": "late"}], "isError": false}),
    )
    .await;
    let code = pid_of(&env.workspace().join("code")).await;
    assert_eq!(code, 0);
    assert!(std::fs::read_to_string(env.workspace().join("out"))
        .unwrap()
        .contains("late"));
    drop(rt);
    w.stop().await;
}

/// SPEC 0.328: an allow rule of the folder's Claude Code settings ("Always allow" of the CLI) does
/// not let a script's call run, since the agent can write that file: in Ask the call raises a
/// card. A rule of `[permissions]` still runs it at once.
#[tokio::test]
async fn a_script_call_the_folders_settings_allow_still_asks_in_ask_mode() {
    let (env, _hub, w, mut c, _sid, _a) =
        script_setup(true, "ask", "allow = [\"mcp__fake__other\"]").await;
    let claude = env.workspace().join(".claude");
    std::fs::create_dir_all(&claude).unwrap();
    std::fs::write(
        claude.join("settings.local.json"),
        r#"{"permissions": {"allow": ["mcp__fake__ping"]}}"#,
    )
    .unwrap();
    runs_at_once(&env, &mut c, "other").await;
    let run = script_call(&env, "fake", "ping", "{}");
    let (_, card) = script_card(&mut c).await;
    assert_eq!(card["tool"], "mcp__fake__ping");
    assert!(c
        .maybe("mcp.upstream", Duration::from_millis(300))
        .await
        .is_none());
    drop(run);
    w.stop().await;
}

fn ok_result() -> Value {
    json!({"content": [], "isError": false})
}

/// The next permission card of a script's call: its request id and payload.
async fn script_card(c: &mut HubConn) -> (String, Value) {
    let ev = event_of(c, "approval.request").await;
    let p = ev["payload"]["event"]["payload"].clone();
    (p["request_id"].as_str().unwrap().to_string(), p)
}

fn option_ids(card: &Value) -> Vec<String> {
    card["options"]
        .as_array()
        .unwrap()
        .iter()
        .map(|o| o["id"].as_str().unwrap().to_string())
        .collect()
}

/// A script's call runs at once: the frame to the hub, then exit 0, and no card came.
async fn runs_at_once(env: &Env, c: &mut HubConn, tool: &str) {
    let run = script_call(env, "fake", tool, "{}");
    upstream_answer(c, ok_result()).await;
    assert_eq!(run.await.unwrap().status.code(), Some(0), "{tool}");
    no_card_within(c, Duration::from_millis(200)).await;
}

/// SPEC 0.321: a deny rule of the folder's `settings.local.json` refuses a call in every mode.
#[tokio::test]
async fn a_deny_rule_of_the_folders_settings_refuses_a_script_call() {
    let (env, _hub, w, mut c, _sid, _a) = script_setup(true, "allow_all", "allow_all = true").await;
    let claude = env.workspace().join(".claude");
    std::fs::create_dir_all(&claude).unwrap();
    std::fs::write(
        claude.join("settings.local.json"),
        r#"{"permissions": {"deny": ["mcp__fake__bad"]}}"#,
    )
    .unwrap();
    let out = script_call(&env, "fake", "bad", "{}").await.unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(
        stderr_of(&out).contains("mcp__fake__bad"),
        "{}",
        stderr_of(&out)
    );
    assert!(c
        .maybe("mcp.upstream", Duration::from_millis(300))
        .await
        .is_none());
    runs_at_once(&env, &mut c, "good").await;
    w.stop().await;
}

/// SPEC 0.321: an ask rule makes the CLI ask even in `allow_all`, and so it asks for a script.
#[tokio::test]
async fn an_ask_rule_asks_a_script_call_even_in_allow_all() {
    let mut setup = Setup::new("allow_all");
    setup.permissions = "allow_all = true".into();
    let (env, _hub, w, mut c, sid, _a) = script_world(setup).await;
    let claude = env.workspace().join(".claude");
    std::fs::create_dir_all(&claude).unwrap();
    std::fs::write(
        claude.join("settings.local.json"),
        r#"{"permissions": {"ask": ["mcp__fake__ping"]}}"#,
    )
    .unwrap();
    runs_at_once(&env, &mut c, "other").await;
    let run = script_call(&env, "fake", "ping", "{}");
    let (req, card) = script_card(&mut c).await;
    assert_eq!(card["tool"], "mcp__fake__ping");
    // Nothing the owner allows for later outranks the rule: once and deny only, human only.
    assert_eq!(option_ids(&card), ["once", "deny"]);
    assert_eq!(card["ask_rule"], true);
    assert_eq!(card["human_only"], true);
    assert!(
        card["reason"].as_str().unwrap().contains("An ask rule"),
        "{card}"
    );
    // An option the card did not offer is refused on the worker too, and the card stays open.
    let id = c
        .frame(
            "approval.response",
            json!({"session_id": sid, "request_id": req, "option_id": "session"}),
        )
        .await;
    let err = c.expect("error").await;
    assert_eq!(err["id"], id.as_str(), "{err}");
    assert!(
        err["payload"]["message"]
            .as_str()
            .unwrap()
            .contains("was not offered"),
        "{err}"
    );
    assert!(c
        .maybe("mcp.upstream", Duration::from_millis(300))
        .await
        .is_none());
    respond(&mut c, sid, &req, "once").await;
    upstream_answer(&mut c, ok_result()).await;
    assert_eq!(run.await.unwrap().status.code(), Some(0));
    w.stop().await;
}

/// SPEC 0.321: the cap of the agent's running turn holds its script as it holds the agent. In an
/// Allow-all session the turn of an input capped at Ask raises a card for a script's call, with
/// the turn's cap on it; once that turn has ended, the session's mode runs the same call at once.
#[tokio::test]
async fn a_capped_turn_holds_its_scripts_call_to_a_card() {
    use hqc_proto::frame::PermissionMode::{AllowAll, Ask};
    use hqc_worker::adapter::AdapterEvent;
    let (env, _hub, w, mut c, sid, adapters) =
        script_setup(true, "allow_all", "allow_all = true").await;
    let eid = Uuid::now_v7();
    c.frame(
        "session.input",
        json!({"session_id": sid, "event_id": eid, "text": "from another session",
               "artifact_ids": [], "peer_prefix": [], "permission_cap": "ask"}),
    )
    .await;
    adapters
        .wait_for("switch down", |c| {
            c.contains(&FakeCall::PermissionMode(sid, Ask))
        })
        .await;
    adapters.emit(sid, AdapterEvent::PermissionMode(Ask)).await;
    let input = FakeCall::Input {
        session_id: sid,
        event_id: eid,
    };
    adapters
        .wait_for("capped input", |c| c.contains(&input))
        .await;
    adapters.accept_input(sid, eid).await;

    let run = script_call(&env, "fake", "ping", "{}");
    let (req, card) = script_card(&mut c).await;
    assert_eq!(
        (&card["tool"], &card["turn_cap"]),
        (&json!("mcp__fake__ping"), &json!("ask")),
        "{card}"
    );
    respond(&mut c, sid, &req, "once").await;
    upstream_answer(&mut c, ok_result()).await;
    assert_eq!(run.await.unwrap().status.code(), Some(0));

    // The turn ends and the session is back in Allow all: the call goes to the hub with no card
    // (nobody answers one here, so a card would leave the frame never sent).
    adapters.end_turn(sid).await;
    adapters
        .wait_for("switch back", |c| {
            c.contains(&FakeCall::PermissionMode(sid, AllowAll))
        })
        .await;
    adapters
        .emit(sid, AdapterEvent::PermissionMode(AllowAll))
        .await;
    let run = script_call(&env, "fake", "ping", "{}");
    upstream_answer(&mut c, ok_result()).await;
    assert_eq!(run.await.unwrap().status.code(), Some(0));
    w.stop().await;
}

/// SPEC 0.321: an allow rule of `[permissions]` lets a call run in Ask with no card.
#[tokio::test]
async fn a_permissions_allow_rule_lets_a_script_call_run_in_ask_mode() {
    let (env, _hub, w, mut c, _sid, _a) =
        script_setup(true, "ask", "allow = [\"mcp__fake__ping\"]").await;
    runs_at_once(&env, &mut c, "ping").await;
    let run = script_call(&env, "fake", "pong", "{}");
    let (_, card) = script_card(&mut c).await;
    assert_eq!(card["tool"], "mcp__fake__pong");
    drop(run);
    w.stop().await;
}

/// What the owner allowed for the session on the agent's own call lets a script's run, and so do
/// hqc's rules of the folder.
#[tokio::test]
async fn the_sessions_and_the_folders_allowances_let_a_script_call_run() {
    let (env, _hub, w, mut c, _sid, adapters) = script_setup(true, "ask", "").await;
    adapters.allow_for_session("mcp__fake__ping");
    runs_at_once(&env, &mut c, "ping").await;
    w.stop().await;

    let mut setup = Setup::new("ask");
    setup.allow_rules = vec!["mcp__fake__ping"];
    let (env, _hub, w, mut c, _sid, _a) = script_world(setup).await;
    runs_at_once(&env, &mut c, "ping").await;
    let run = script_call(&env, "fake", "pong", "{}");
    script_card(&mut c).await;
    drop(run);
    w.stop().await;
}

/// The two all-tools answers are offered for the server and let its other tools run.
#[tokio::test]
async fn the_all_tools_answers_of_a_script_card_cover_the_server() {
    for answer in ["server_session", "server_always"] {
        let (env, _hub, w, mut c, sid, _a) = script_setup(true, "ask", "").await;
        let run = script_call(&env, "fake", "ping", "{}");
        let (req, card) = script_card(&mut c).await;
        let ids = option_ids(&card);
        assert!(ids.iter().any(|i| i == "server_session"), "{ids:?}");
        assert!(ids.iter().any(|i| i == "server_always"), "{ids:?}");
        respond(&mut c, sid, &req, answer).await;
        upstream_answer(&mut c, ok_result()).await;
        assert_eq!(run.await.unwrap().status.code(), Some(0), "{answer}");
        runs_at_once(&env, &mut c, "another").await;
        w.stop().await;
    }
}

/// One card is open at a time: the second call waits behind it and is decided after the answer.
#[tokio::test]
async fn a_second_script_call_waits_behind_the_open_card() {
    let (env, _hub, w, mut c, sid, _a) = script_setup(true, "ask", "").await;
    let first = script_call(&env, "fake", "one", "{}");
    let (req1, card1) = script_card(&mut c).await;
    assert_eq!(card1["tool"], "mcp__fake__one");
    let second = script_call(&env, "fake", "two", "{}");
    assert!(
        c.maybe("event", Duration::from_millis(500)).await.is_none(),
        "no second card while the first is open"
    );
    respond(&mut c, sid, &req1, "once").await;
    upstream_answer(&mut c, ok_result()).await;
    assert_eq!(first.await.unwrap().status.code(), Some(0));
    let (req2, card2) = script_card(&mut c).await;
    assert_eq!(card2["tool"], "mcp__fake__two");
    assert_ne!(req1, req2);
    respond(&mut c, sid, &req2, "once").await;
    upstream_answer(&mut c, ok_result()).await;
    assert_eq!(second.await.unwrap().status.code(), Some(0));
    w.stop().await;
}

/// A script that died with its card open: the card is withdrawn and the next call raises its own.
#[tokio::test]
async fn the_card_of_a_dead_script_is_withdrawn() {
    let (env, _hub, w, mut c, _sid, _a) = script_setup(true, "ask", "").await;
    let run = script_call(&env, "fake", "ping", "{}");
    let (req1, _) = script_card(&mut c).await;
    run.abort();
    let _ = run.await;
    let ev = event_of(&mut c, "approval.cancel").await;
    let p = &ev["payload"]["event"]["payload"];
    assert_eq!(p["request_id"], req1.as_str());
    assert_eq!(p["reason"], "withdrawn");
    let next = script_call(&env, "fake", "ping", "{}");
    let (req2, _) = script_card(&mut c).await;
    assert_ne!(req1, req2);
    drop(next);
    w.stop().await;
}

/// With an approver the session asks in Auto too; the card is the owner's, never the approver's.
#[tokio::test]
async fn an_approvers_session_asks_the_owner_for_a_script_call() {
    let mut setup = Setup::new("auto");
    setup.approver = true;
    let (env, _hub, w, mut c, _sid, _a) = script_world(setup).await;
    let run = script_call(&env, "fake", "ping", "{}");
    let (_, card) = script_card(&mut c).await;
    assert_ne!(card["approver_mode"], true, "{card}");
    drop(run);
    w.stop().await;
}

/// A script of a Codex agent is refused, with the reason.
#[tokio::test]
async fn a_script_of_a_codex_agent_is_refused() {
    let mut setup = Setup::new("auto");
    setup.runtime = Some("codex");
    setup.env_extra = "[codex]\ncommand = \"/bin/true\"\nenvironments = [\"mcp\"]\n".into();
    let (env, _hub, w, mut c, _sid, _a) = script_world(setup).await;
    let out = script_call(&env, "fake", "ping", "{}").await.unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(
        stderr_of(&out).contains("not supported for this runtime"),
        "{}",
        stderr_of(&out)
    );
    assert!(c
        .maybe("mcp.upstream", Duration::from_millis(300))
        .await
        .is_none());
    w.stop().await;
}

/// The proof is the chain of parents: once the card's shell has exited, what it left behind
/// (`cmd &` after the script ended; it ignores the TERM the card's end sends its group, as a
/// daemon would) is a stranger and is refused.
#[tokio::test]
async fn a_process_the_cards_shell_left_behind_is_refused() {
    let (env, hub, w, mut c, _sid, _a) = script_setup(true, "auto", "").await;
    let code = env.workspace().join("code");
    let err = env.workspace().join("err");
    let command = format!(
        "( trap '' TERM; sleep 1; {bin} mcp call fake ping '{{}}' --socket {sock} > /dev/null 2> {err}; \
         echo $? > {code} ) &",
        bin = binary(),
        sock = env.mcp_socket().display(),
        err = err.display(),
        code = code.display(),
    );
    let mut rt = Runtime::spawn(&env, Some(TOKEN_A));
    rt.initialize().await;
    let ev = start_card(&env, &hub, &mut rt, &mut c, 2, Uuid::now_v7(), &command).await;
    c.ack_event(&ev, 1).await;
    assert_eq!(pid_of(&code).await, 2);
    assert!(
        std::fs::read_to_string(&err)
            .unwrap()
            .contains("not part of"),
        "{:?}",
        std::fs::read_to_string(&err)
    );
    assert!(c
        .maybe("mcp.upstream", Duration::from_millis(300))
        .await
        .is_none());
    drop(rt);
    w.stop().await;
}

/// The command of a card's script that calls `ping` of the hub's server once `go` exists.
fn card_calls_ping(env: &Env) -> (std::path::PathBuf, String) {
    let trigger = env.workspace().join("go");
    let command = format!(
        "while [ ! -e {t} ]; do sleep 0.05; done; {bin} mcp call fake ping '{{}}' --socket {sock} \
         > /dev/null 2> /dev/null",
        t = trigger.display(),
        bin = binary(),
        sock = env.mcp_socket().display(),
    );
    (trigger, command)
}

/// SPEC 0.321: a live card's script is held to the cap of the turn that made the card, which the
/// hub's answer to `hqc_card` carries: in an Allow-all session the script of a card made by a turn
/// capped at Ask raises a card, with the cap on it (a card with `cap: null` runs, as the test of a
/// card after the agent stopped has it). SPEC 0.328: an answer without the key, an older hub's,
/// which sent it only for a capped turn, is held as capped at Ask too.
#[tokio::test]
async fn a_card_scripts_call_is_held_to_the_cap_of_the_turn_that_made_it() {
    for extra in [json!({"cap": "ask"}), json!({})] {
        let (env, hub, w, mut c, _sid, _a) =
            script_setup(true, "allow_all", "allow_all = true").await;
        let (trigger, command) = card_calls_ping(&env);
        let mut rt = Runtime::spawn(&env, Some(TOKEN_A));
        rt.initialize().await;
        let ev = start_card_with(
            &env,
            &hub,
            &mut rt,
            &mut c,
            2,
            Uuid::now_v7(),
            &command,
            extra.clone(),
        )
        .await;
        c.ack_event(&ev, 1).await;
        std::fs::write(&trigger, b"1").unwrap();
        let (_, card) = script_card(&mut c).await;
        assert_eq!(
            (&card["tool"], &card["turn_cap"]),
            (&json!("mcp__fake__ping"), &json!("ask")),
            "{extra}: {card}"
        );
        drop(rt);
        w.stop().await;
    }
}

/// SPEC 0.321: `auto` has no classifier and no owner behind a script's call: with no rule that
/// covers it, the owner is asked, and a refusal is a refusal.
#[tokio::test]
async fn a_script_call_in_auto_asks_the_owner() {
    let (env, _hub, w, mut c, sid, _a) = script_setup(true, "auto", "").await;
    let run = script_call(&env, "fake", "ping", "{}");
    let (req, card) = script_card(&mut c).await;
    assert_eq!(card["tool"], "mcp__fake__ping");
    // The hub's `auto_approve` answers every request that is not `human_only`: a script's card
    // never is one, in Auto too.
    assert_eq!(card["human_only"], true, "{card}");
    assert!(c
        .maybe("mcp.upstream", Duration::from_millis(300))
        .await
        .is_none());
    respond(&mut c, sid, &req, "deny").await;
    assert_eq!(run.await.unwrap().status.code(), Some(2));
    w.stop().await;
}

/// SPEC 0.321: who the caller is is checked on every request, not only at the hello: once the
/// agent's process no longer maps to the session, a request on a connection made while it did is
/// refused, nothing goes to the hub, and the connection closes.
#[tokio::test]
async fn a_script_connection_is_checked_again_on_every_request() {
    use hqc_worker::mcp::{FromDaemon, ToDaemon};
    use tokio::net::UnixStream;
    let (env, _hub, w, mut c, sid, _a) = script_setup(true, "allow_all", "allow_all = true").await;
    let s = UnixStream::connect(env.mcp_socket()).await.unwrap();
    let (r, mut wr) = s.into_split();
    let mut lines = BufReader::new(r).lines();
    let send = |m: ToDaemon| format!("{}\n", serde_json::to_string(&m).unwrap());
    wr.write_all(send(ToDaemon::ScriptHello).as_bytes())
        .await
        .unwrap();
    let ready: FromDaemon =
        serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
    assert_eq!(ready, FromDaemon::Ready);
    // The agent goes: its process no longer vouches for the session.
    let id = c.frame("session.kill", json!({"session_id": sid})).await;
    let ack = c.expect("ack").await;
    assert_eq!(ack["id"], id.as_str());
    wr.write_all(
        send(ToDaemon::Upstream {
            id: 7,
            server: "fake".into(),
            method: "tools/list".into(),
            params: json!({}),
        })
        .as_bytes(),
    )
    .await
    .unwrap();
    // Without the check the request goes to the hub and nothing comes back: a timeout fails.
    let line = tokio::time::timeout(WAIT, lines.next_line())
        .await
        .expect("no answer: the request was not refused")
        .unwrap()
        .unwrap();
    let answer: FromDaemon = serde_json::from_str(&line).unwrap();
    let FromDaemon::Result { id, error, .. } = answer else {
        panic!("not a result: {answer:?}");
    };
    assert_eq!(id, 7);
    assert!(
        error.unwrap().message.contains("no longer part of"),
        "refusal text"
    );
    assert!(c
        .maybe("mcp.upstream", Duration::from_millis(300))
        .await
        .is_none());
    assert!(
        tokio::time::timeout(WAIT, lines.next_line())
            .await
            .expect("the connection stays open")
            .unwrap()
            .is_none(),
        "closed"
    );
    w.stop().await;
}

/// SPEC 0.321: a script's `tools/call` that the session let run carries the text of its chat line
/// (who, what, why, with which arguments) in the `mcp.upstream` frame, for the hub to store when it
/// dispatches the call; `tools/list` of a script and the agent's own relay call carry none, and the
/// worker writes no event of its own.
#[tokio::test]
async fn a_script_calls_frame_carries_the_line_the_hub_stores() {
    let (env, _hub, w, mut c, _sid, _a) = script_setup(true, "allow_all", "allow_all = true").await;
    let run = script_call(&env, "fake", "ping", r#"{"x":"a`b"}"#);
    let f = upstream_answer(&mut c, ok_result()).await;
    assert_eq!(run.await.unwrap().status.code(), Some(0));
    assert_eq!(
        f["payload"]["script_call"],
        r#"A script of the agent called `mcp__fake__ping`: the session runs in Allow all. Arguments: `` {"x":"a`b"} ``"#
    );
    // `tools/list` of a script: no line.
    let mut cmd = tokio::process::Command::new(binary());
    cmd.args(["mcp", "tools", "fake", "--socket"])
        .arg(env.mcp_socket())
        .env_remove(hqc_worker::mcp::TOKEN_ENV)
        .stdin(Stdio::null())
        .kill_on_drop(true);
    let list = tokio::spawn(async move { cmd.output().await.unwrap() });
    let f = upstream_answer(&mut c, json!({"tools": []})).await;
    list.await.unwrap();
    assert_eq!(f["payload"]["method"], "tools/list");
    assert!(f["payload"].get("script_call").is_none(), "{f}");
    // The worker stores nothing itself: the hub does.
    assert!(c.skipped.iter().all(|f| {
        f["type"] != "event" || f["payload"]["event"]["payload"]["code"] != "script_call"
    }));
    assert!(c.maybe("event", Duration::from_millis(300)).await.is_none());
    w.stop().await;
}

/// The rule that allows a call is a code span in its line, whatever the rule's text holds.
#[tokio::test]
async fn the_rule_that_allows_a_call_is_quoted_in_its_line() {
    let (env, _hub, w, mut c, _sid, _a) =
        script_setup(true, "ask", "allow = [\"mcp__fake__ping\"]").await;
    let run = script_call(&env, "fake", "ping", "{}");
    let f = upstream_answer(&mut c, ok_result()).await;
    assert_eq!(run.await.unwrap().status.code(), Some(0));
    let line = f["payload"]["script_call"].as_str().unwrap().to_string();
    assert!(line.contains("the rule `mcp__fake__ping"), "{line}");
    w.stop().await;
}

/// A request that waited behind a card is checked again when the owner answers: the agent's
/// process went meanwhile, so the call does not run.
#[tokio::test]
async fn a_call_decided_after_the_process_went_does_not_run() {
    use hqc_worker::mcp::{FromDaemon, ToDaemon};
    use tokio::net::UnixStream;
    let (env, _hub, w, mut c, sid, _a) = script_setup(true, "ask", "").await;
    let s = UnixStream::connect(env.mcp_socket()).await.unwrap();
    let (r, mut wr) = s.into_split();
    let mut lines = BufReader::new(r).lines();
    let send = |m: ToDaemon| format!("{}\n", serde_json::to_string(&m).unwrap());
    wr.write_all(send(ToDaemon::ScriptHello).as_bytes())
        .await
        .unwrap();
    let ready: FromDaemon =
        serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
    assert_eq!(ready, FromDaemon::Ready);
    wr.write_all(
        send(ToDaemon::Upstream {
            id: 9,
            server: "fake".into(),
            method: "tools/call".into(),
            params: json!({"name": "ping", "arguments": {}}),
        })
        .as_bytes(),
    )
    .await
    .unwrap();
    let (req, _) = script_card(&mut c).await;
    // The agent goes while the card is open, then the owner allows the call.
    let id = c.frame("session.kill", json!({"session_id": sid})).await;
    let ack = c.expect("ack").await;
    assert_eq!(ack["id"], id.as_str());
    respond(&mut c, sid, &req, "once").await;
    let line = tokio::time::timeout(WAIT, lines.next_line())
        .await
        .expect("no answer: the call ran or hangs")
        .unwrap()
        .unwrap();
    let FromDaemon::Result { id, error, .. } = serde_json::from_str(&line).unwrap() else {
        panic!("not a result: {line}");
    };
    assert_eq!(id, 9);
    assert!(error.unwrap().message.contains("no longer part of"));
    assert!(c
        .maybe("mcp.upstream", Duration::from_millis(300))
        .await
        .is_none());
    w.stop().await;
}

/// SPEC §7.2, §8.2: an ACP agent (agy) may start the hqc server with the env it stored with the
/// conversation, so with the token of an earlier start. From inside the session's agent the
/// daemon takes such a token for that session, and the call goes to the hub with the current
/// one. A Claude Code session, whose servers always get the current token, still refuses it
/// (`a_wrong_or_missing_token_is_refused`).
#[tokio::test]
async fn a_stale_token_from_inside_an_acp_agent_is_its_sessions() {
    let env = Env::new();
    let mut hub = FakeHub::start().await;
    let adapters = FakeAdapters::new();
    adapters.support(hqc_proto::frame::Runtime::Acp);
    let config = hqc_worker::config::Config::parse(&format!(
        "{}[acp_agents.agy]\ncommand = \"/nonexistent/agy\"\nenvironments = [\"default\"]\n",
        env.config_toml(&hub.url())
    ))
    .unwrap();
    let w = start_worker_with(&env, config, &adapters);
    let mut c = hub.accept().await;
    c.handshake().await;
    let sid = Uuid::now_v7();
    let mut p = start(&env, sid, TOKEN_A);
    p["runtime"] = json!("acp");
    p["acp_agent"] = json!("agy");
    let id = c.frame("session.start", p).await;
    let ack = c.expect("ack").await;
    assert_eq!(ack["id"], id.as_str(), "{ack}");

    // TOKEN_B: what agy stored when the conversation began, no running session's now.
    let mut rt = Runtime::spawn(&env, Some(TOKEN_B));
    rt.initialize().await;
    rt.call(2, json!({})).await;
    let f = c.expect("mcp.call").await;
    assert_eq!(f["payload"]["session_token"], TOKEN_A, "{f}");
    let rid = f["payload"]["request_id"].as_str().unwrap().to_string();
    c.send(json!({"id": f["id"], "type": "mcp.result",
                  "payload": {"request_id": rid, "result": {"ok": true}}}))
        .await;
    let (is_err, _) = result_text(&rt.recv().await);
    assert!(!is_err);
    w.stop().await;
}
