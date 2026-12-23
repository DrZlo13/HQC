//! The stdio server against a scripted runtime (an in-memory pipe) and a scripted daemon (a
//! socket in a temp dir). The real daemon is in `tests/mcp.rs`.

use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, Lines};
use tokio::net::UnixListener;

use super::*;

const WAIT: Duration = Duration::from_secs(5);

struct Pipe {
    to_server: DuplexStream,
    from_server: Lines<BufReader<DuplexStream>>,
    server: tokio::task::JoinHandle<anyhow::Result<()>>,
}

fn serve(token: Option<&str>, socket: PathBuf) -> Pipe {
    let (to_server, server_in) = tokio::io::duplex(1 << 20);
    let (server_out, from_server) = tokio::io::duplex(1 << 20);
    let server =
        tokio::spawn(McpServer::new(token.map(String::from), socket).serve(server_in, server_out));
    Pipe {
        to_server,
        from_server: BufReader::new(from_server).lines(),
        server,
    }
}

impl Pipe {
    async fn send_raw(&mut self, line: &str) {
        self.to_server
            .write_all(format!("{line}\n").as_bytes())
            .await
            .unwrap();
    }

    async fn recv(&mut self) -> Value {
        let l = tokio::time::timeout(WAIT, self.from_server.next_line())
            .await
            .expect("an answer")
            .unwrap()
            .expect("open");
        serde_json::from_str(&l).unwrap()
    }

    async fn request(&mut self, id: u64, method: &str, params: Value) -> Value {
        self.send_raw(
            &json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string(),
        )
        .await;
        self.recv().await
    }
}

#[tokio::test]
async fn initialize_and_malformed_input() {
    let dir = tempfile::tempdir().unwrap();
    let mut p = serve(Some("t"), dir.path().join("none.sock"));
    // A version the server does not know gets its newest one.
    let r = p
        .request(1, "initialize", json!({"protocolVersion": "1999-01-01"}))
        .await;
    assert_eq!(r["result"]["protocolVersion"], PROTOCOL_VERSIONS[0]);
    assert_eq!(r["result"]["serverInfo"]["name"], "hqc");
    assert!(r["result"]["capabilities"]["tools"].is_object());
    for v in PROTOCOL_VERSIONS {
        let r = p
            .request(2, "initialize", json!({"protocolVersion": v}))
            .await;
        assert_eq!(r["result"]["protocolVersion"], *v);
    }

    p.send_raw("{not json").await;
    assert_eq!(p.recv().await["error"]["code"], PARSE_ERROR);
    p.send_raw(&"x".repeat(MAX_LINE + 10)).await;
    assert_eq!(p.recv().await["error"]["code"], INVALID_REQUEST);
    // Still serving after both.
    let r = p.request(3, "ping", json!({})).await;
    assert_eq!(r["id"], 3);

    // Over the size cap: refused before the daemon is asked.
    let big = "y".repeat(MAX_ARGS);
    let r = p
        .request(
            4,
            "tools/call",
            json!({"name": "hqc_list_sessions", "arguments": {"project": big}}),
        )
        .await;
    assert_eq!(r["result"]["isError"], true);
    assert!(r["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .starts_with("invalid_args:"));
    // No daemon at that path.
    let r = p
        .request(5, "tools/call", json!({"name": "hqc_list_sessions"}))
        .await;
    assert!(r["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .starts_with("unavailable: the hqc worker daemon is not reachable"));

    drop(p.to_server);
    tokio::time::timeout(WAIT, p.server)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}

type DaemonEnd = (
    Lines<BufReader<tokio::net::unix::OwnedReadHalf>>,
    tokio::net::unix::OwnedWriteHalf,
);

/// The next connection to the scripted daemon, its hello checked and answered `ready`.
async fn accept_hello(listener: &UnixListener) -> DaemonEnd {
    let (s, _) = tokio::time::timeout(WAIT, listener.accept())
        .await
        .unwrap()
        .unwrap();
    let (rd, mut wr) = s.into_split();
    let mut rd = BufReader::new(rd).lines();
    match read_msg(&mut rd).await.unwrap() {
        ToDaemon::Hello {
            token,
            protocol_version,
            client,
        } => {
            assert!(token.starts_with("hqcs_"));
            assert_eq!(protocol_version.as_deref(), Some("2025-06-18"));
            assert_eq!(client.unwrap()["name"], "claude-code");
        }
        other => panic!("{other:?}"),
    }
    wr.write_all(b"{\"type\":\"ready\"}\n").await.unwrap();
    (rd, wr)
}

/// The scripted daemon answers request `id` with `result`.
async fn answer(wr: &mut tokio::net::unix::OwnedWriteHalf, id: u64, result: Value) {
    let a = FromDaemon::Result {
        id,
        result: Some(result),
        error: None,
    };
    wr.write_all(format!("{}\n", serde_json::to_string(&a).unwrap()).as_bytes())
        .await
        .unwrap();
}

/// SPEC 0.311: `hqc_react` is listed with the daemon's reactions as `emoji`'s enum and the lines
/// in the instructions; a change the daemon reports is a `tools/list_changed`, and the next list
/// is built anew: without reactions there is no `hqc_react`.
#[tokio::test]
async fn hqc_react_follows_the_reactions_the_daemon_has() {
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("d.sock");
    let listener = UnixListener::bind(&sock).unwrap();
    let mut p = serve(Some("hqcs_r"), sock);
    p.send_raw(
        &json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
                "params": {"protocolVersion": "2025-06-18", "clientInfo": {"name": "claude-code"}}})
        .to_string(),
    )
    .await;
    let (mut rd, mut wr) = accept_hello(&listener).await;
    let list = json!({"list": [{"emoji": "✅", "meaning": "Done"}, {"emoji": "🚧", "meaning": "Blocked"}]});
    let Some(ToDaemon::Reactions { id }) = read_msg(&mut rd).await else {
        panic!("reactions asked");
    };
    answer(&mut wr, id, list.clone()).await;
    let r = p.recv().await;
    assert_eq!(r["result"]["capabilities"]["tools"]["listChanged"], true);
    let instructions = r["result"]["instructions"].as_str().unwrap();
    assert!(instructions.contains(hqc_proto::mcp::REACT_INSTRUCTIONS));

    p.send_raw(&json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}).to_string())
        .await;
    let Some(ToDaemon::Reactions { id }) = read_msg(&mut rd).await else {
        panic!("reactions asked");
    };
    answer(&mut wr, id, list).await;
    let r = p.recv().await;
    let react = r["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "hqc_react")
        .expect("listed")
        .clone();
    assert_eq!(
        react["inputSchema"]["properties"]["emoji"]["enum"],
        json!(["✅", "🚧"])
    );
    assert!(react["description"]
        .as_str()
        .unwrap()
        .ends_with("✅ Done; 🚧 Blocked."));

    // The owner turned reactions off: the daemon says the tools changed.
    wr.write_all(b"{\"type\":\"tools_changed\"}\n")
        .await
        .unwrap();
    let n = p.recv().await;
    assert_eq!(n["method"], "notifications/tools/list_changed");
    assert!(n.get("id").is_none());
    p.send_raw(&json!({"jsonrpc": "2.0", "id": 3, "method": "tools/list"}).to_string())
        .await;
    let Some(ToDaemon::Reactions { id }) = read_msg(&mut rd).await else {
        panic!("reactions asked");
    };
    answer(&mut wr, id, Value::Null).await;
    let r = p.recv().await;
    let names: Vec<&str> = r["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert!(!names.contains(&"hqc_react"), "{names:?}");
    assert!(names.contains(&"hqc_send"));
}

/// What a scripted daemon reads, line by line.
async fn read_msg(r: &mut Lines<BufReader<tokio::net::unix::OwnedReadHalf>>) -> Option<ToDaemon> {
    let l = tokio::time::timeout(WAIT, r.next_line())
        .await
        .ok()?
        .ok()??;
    Some(serde_json::from_str(&l).unwrap())
}

#[tokio::test]
async fn the_token_goes_only_to_the_daemon_and_a_lost_daemon_is_reconnected() {
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("d.sock");
    let listener = UnixListener::bind(&sock).unwrap();
    let mut p = serve(Some("hqcs_secret"), sock);
    p.send_raw(
        &json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
                "params": {"protocolVersion": "2025-06-18", "clientInfo": {"name": "claude-code"}}})
        .to_string(),
    )
    .await;
    // `initialize` connects to learn the agent's reactions (SPEC 0.311); the first call goes over
    // that connection.
    let mut conn = Some(accept_hello(&listener).await);
    let (rd, wr) = conn.as_mut().unwrap();
    let Some(ToDaemon::Reactions { id }) = read_msg(rd).await else {
        panic!("reactions asked");
    };
    answer(wr, id, Value::Null).await;
    let r = p.recv().await;
    assert_eq!(r["id"], 1);
    assert!(!r["result"]["instructions"]
        .as_str()
        .unwrap()
        .contains("hqc_react"));

    for round in 0..2 {
        p.send_raw(
            &json!({"jsonrpc": "2.0", "id": 10 + round, "method": "tools/call",
                    "params": {"name": "hqc_list_sessions", "arguments": {"project": "p"}}})
            .to_string(),
        )
        .await;
        let (mut rd, mut wr) = match conn.take() {
            Some(c) => c,
            None => accept_hello(&listener).await,
        };
        let Some(ToDaemon::Call { id, tool, args }) = read_msg(&mut rd).await else {
            panic!("a call");
        };
        assert_eq!(
            (tool.as_str(), &args),
            ("hqc_list_sessions", &json!({"project": "p"}))
        );
        if round == 0 {
            // The daemon goes away with the call open: it fails, the next call reconnects.
            drop((rd, wr));
            let r = p.recv().await;
            assert_eq!(r["id"], 10);
            let text = r["result"]["content"][0]["text"].as_str().unwrap();
            assert!(text.starts_with("unavailable:"), "{text}");
            continue;
        }
        let answer = FromDaemon::Result {
            id,
            result: Some(json!({"sessions": []})),
            error: None,
        };
        wr.write_all(format!("{}\n", serde_json::to_string(&answer).unwrap()).as_bytes())
            .await
            .unwrap();
        let r = p.recv().await;
        assert_eq!(r["id"], 11);
        assert_eq!(r["result"]["isError"], false);
        let text = r["result"]["content"][0]["text"].as_str().unwrap();
        assert!(!text.contains("hqcs_secret"));
    }
}

/// A write to the daemon fails while a call is open (the daemon stops reading but keeps its end
/// open): the open calls fail as on a lost connection, and the next call reconnects. Linux only:
/// there a `SHUT_RD` fails the peer's writes, on macOS it does not.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_failed_write_fails_the_open_calls_and_reconnects() {
    use std::os::fd::AsRawFd;

    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("d.sock");
    let listener = UnixListener::bind(&sock).unwrap();
    let mut p = serve(Some("hqcs_t"), sock);
    p.send_raw(
        &json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
                "params": {"protocolVersion": "2025-06-18", "clientInfo": {"name": "claude-code"}}})
        .to_string(),
    )
    .await;
    let (mut rd, mut wr) = accept_hello(&listener).await;
    let Some(ToDaemon::Reactions { id }) = read_msg(&mut rd).await else {
        panic!("reactions asked");
    };
    answer(&mut wr, id, Value::Null).await;
    assert_eq!(p.recv().await["id"], 1);

    let call = |id: u64| {
        json!({"jsonrpc": "2.0", "id": id, "method": "tools/call",
               "params": {"name": "hqc_list_sessions", "arguments": {}}})
        .to_string()
    };
    p.send_raw(&call(2)).await;
    assert!(matches!(
        read_msg(&mut rd).await,
        Some(ToDaemon::Call { .. })
    ));
    // Call 2 is open; the daemon stops reading, so writing call 3 fails.
    let fd = rd.get_ref().get_ref().as_ref().as_raw_fd();
    assert_eq!(unsafe { libc::shutdown(fd, libc::SHUT_RD) }, 0);
    p.send_raw(&call(3)).await;
    let mut ids = Vec::new();
    for _ in 0..2 {
        let r = p.recv().await;
        let text = r["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.starts_with("unavailable:"), "{text}");
        ids.push(r["id"].as_u64().unwrap());
    }
    ids.sort();
    assert_eq!(ids, [2, 3]);

    p.send_raw(&call(4)).await;
    let (mut rd2, mut wr2) = accept_hello(&listener).await;
    let Some(ToDaemon::Call { id, .. }) = read_msg(&mut rd2).await else {
        panic!("a call");
    };
    answer(&mut wr2, id, json!({"sessions": []})).await;
    let r = p.recv().await;
    assert_eq!(r["id"], 4);
    assert_eq!(r["result"]["isError"], false);
    drop((rd, wr));
}

#[tokio::test]
async fn a_waiting_call_reports_progress_until_it_is_answered() {
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("d.sock");
    let listener = UnixListener::bind(&sock).unwrap();
    let (mut to_server, server_in) = tokio::io::duplex(1 << 20);
    let (server_out, from_server) = tokio::io::duplex(1 << 20);
    tokio::spawn(
        McpServer::new(Some("hqcs_t".into()), sock)
            .with_progress_every(Duration::from_millis(30))
            .serve(server_in, server_out),
    );
    let mut from_server = BufReader::new(from_server).lines();
    let call = json!({"jsonrpc": "2.0", "id": 7, "method": "tools/call",
        "params": {"name": "hqc_ask", "arguments": {"text": "hi", "session": "p/s"},
                   "_meta": {"progressToken": "tok-7"}}});
    to_server
        .write_all(format!("{call}\n").as_bytes())
        .await
        .unwrap();
    let (s, _) = tokio::time::timeout(WAIT, listener.accept())
        .await
        .unwrap()
        .unwrap();
    let (rd, mut wr) = s.into_split();
    let mut rd = BufReader::new(rd).lines();
    assert!(matches!(
        read_msg(&mut rd).await,
        Some(ToDaemon::Hello { .. })
    ));
    wr.write_all(b"{\"type\":\"ready\"}\n").await.unwrap();
    let Some(ToDaemon::Call { id, tool, .. }) = read_msg(&mut rd).await else {
        panic!("a call");
    };
    assert_eq!(tool, "hqc_ask");

    for n in 1..=3 {
        let p = next(&mut from_server).await;
        assert_eq!(p["method"], "notifications/progress", "{p}");
        assert_eq!(p["params"]["progressToken"], "tok-7");
        assert_eq!(p["params"]["progress"], n, "progress only grows");
    }
    let answer = FromDaemon::Result {
        id,
        result: Some(json!({"from": "p/s", "reply": "hello"})),
        error: None,
    };
    wr.write_all(format!("{}\n", serde_json::to_string(&answer).unwrap()).as_bytes())
        .await
        .unwrap();
    let r = loop {
        let m = next(&mut from_server).await;
        if m.get("method").is_none() {
            break m;
        }
    };
    assert_eq!(r["id"], 7);
    assert_eq!(r["result"]["isError"], false);
    // Nothing after the answer.
    let quiet = tokio::time::timeout(Duration::from_millis(150), from_server.next_line()).await;
    assert!(quiet.is_err(), "{quiet:?}");
}

async fn next(r: &mut Lines<BufReader<DuplexStream>>) -> Value {
    let l = tokio::time::timeout(WAIT, r.next_line())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    serde_json::from_str(&l).unwrap()
}

#[test]
fn tool_results() {
    let ok = tool_result(Ok(json!({"a": 1})));
    assert_eq!(ok["isError"], false);
    assert_eq!(
        serde_json::from_str::<Value>(ok["content"][0]["text"].as_str().unwrap()).unwrap(),
        json!({"a": 1})
    );
    let e = tool_result(Err(McpError::new("not_found", "no project x")));
    assert_eq!(e["isError"], true);
    assert_eq!(e["content"][0]["text"], "not_found: no project x");
}

/// SPEC 0.147: the secret tools are listed only with `HQC_SECRET_TOOLS=1`.
#[test]
fn secret_tools_only_where_secrets_are_given() {
    let names = |v: Vec<Value>| -> Vec<String> {
        v.iter()
            .map(|t| t["name"].as_str().unwrap().to_string())
            .collect()
    };
    let secrets = Offer {
        secret_tools: true,
        ..Offer::default()
    };
    let off = names(listed_tools(Offer::default(), None));
    let on = names(listed_tools(secrets, None));
    for t in hqc_proto::mcp::SECRET_TOOLS {
        assert!(
            !off.iter().any(|n| n == t) && on.iter().any(|n| n == t),
            "{t}"
        );
    }
    assert_eq!(on.len(), off.len() + hqc_proto::mcp::SECRET_TOOLS.len());
    // SPEC 0.311: `hqc_react` only with reactions.
    assert!(!off.iter().any(|n| n == "hqc_react"));
    let r = AgentReactions {
        list: hqc_proto::event::default_agent_reactions(),
    };
    let with = names(listed_tools(Offer::default(), Some(&r)));
    assert_eq!(with.len(), off.len() + 1);
    assert!(with.iter().any(|n| n == "hqc_react"));
}

/// SPEC 0.314: `hqc_api` is listed only with `HQC_AGENT_API=1`, and not with the secret tools.
#[test]
fn hqc_api_only_where_the_hub_gave_the_api() {
    let names = |v: Vec<Value>| -> Vec<String> {
        v.iter()
            .map(|t| t["name"].as_str().unwrap().to_string())
            .collect()
    };
    let api = Offer {
        agent_api: true,
        ..Offer::default()
    };
    let off = names(listed_tools(Offer::default(), None));
    let on = names(listed_tools(api, None));
    assert!(!off.iter().any(|n| n == hqc_proto::mcp::API));
    assert!(on.iter().any(|n| n == hqc_proto::mcp::API));
    assert_eq!(on.len(), off.len() + 1);
    let secrets = Offer {
        secret_tools: true,
        ..Offer::default()
    };
    assert!(!names(listed_tools(secrets, None))
        .iter()
        .any(|n| n == hqc_proto::mcp::API));
}

/// SPEC 0.354: `hqc_trigger_memory` is listed only with `HQC_TRIGGER=1`, the flag of an armed
/// session's start; `hqc_trigger`, which arms one, is listed to every session.
#[test]
fn hqc_trigger_memory_only_in_an_armed_session() {
    let names = |offer: Offer| -> Vec<String> {
        listed_tools(offer, None)
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_string())
            .collect()
    };
    let off = names(Offer::default());
    let on = names(Offer {
        trigger: true,
        ..Offer::default()
    });
    assert!(!off.iter().any(|n| n == hqc_proto::mcp::TRIGGER_MEMORY));
    assert!(on.iter().any(|n| n == hqc_proto::mcp::TRIGGER_MEMORY));
    assert_eq!(on.len(), off.len() + 1);
    assert!(off.iter().any(|n| n == hqc_proto::mcp::TRIGGER));
    // The flag reaches the server through its environment, as `1`, alone.
    let vars: Vec<&str> = Offer {
        trigger: true,
        ..Offer::default()
    }
    .vars()
    .collect();
    assert_eq!(vars, [crate::mcp::TRIGGER_ENV]);
}

/// SPEC 0.321: the `hqc_card` description says how its script reaches the hub's MCP servers only
/// with `HQC_SCRIPT_MCP=1`.
#[test]
fn hqc_card_names_hqc_mcp_only_where_scripts_may_call() {
    let card = |script_mcp: bool| -> String {
        listed_tools(
            Offer {
                script_mcp,
                ..Offer::default()
            },
            None,
        )
        .iter()
        .find(|t| t["name"] == hqc_proto::mcp::CARD)
        .map(|t| t["description"].as_str().unwrap().to_string())
        .unwrap()
    };
    assert!(!card(false).contains("hqc-mcp"));
    let on = card(true);
    assert!(on.contains("hqc-mcp call <server> <tool>"));
    assert!(on.starts_with(
        hqc_proto::mcp::tool(hqc_proto::mcp::CARD)
            .unwrap()
            .description
    ));
}
