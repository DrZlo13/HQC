//! T3 acceptance (docs/ITERATION-1.md): a fake hub on tokio-tungstenite, the fake adapter,
//! no network beyond loopback and no `claude`.

mod common;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::*;
use hqc_proto::event::{EventKind, LiveKind, LiveSubagent};
use hqc_proto::frame::Hello;
use hqc_worker::adapter::fake::{agent_event, agent_message, FakeAdapters, FakeCall};
use hqc_worker::adapter::AdapterEvent;
use hqc_worker::connection::{Connection, Status};
use hqc_worker::link::HubLink;
use hqc_worker::outbox::Outbox;
use hqc_worker::token::Secret;
use serde_json::{json, Value};
use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

/// Next stored event frame (not `agent.delta`); `session.state`, acks etc. are skipped.
async fn stored_event(c: &mut HubConn) -> Value {
    loop {
        let f = c.expect("event").await;
        if f["payload"]["event"]["type"] != "agent.delta" {
            return f;
        }
        c.skipped.push(f);
    }
}

async fn start_session(c: &mut HubConn, env: &Env, sid: Uuid) {
    let id = c.frame("session.start", env.start_payload(sid)).await;
    let ack = c.expect("ack").await;
    assert_eq!(ack["id"], id.as_str(), "session.start must be acked: {ack}");
    assert_eq!(ack["payload"], json!({}));
}

async fn wait_outbox(env: &Env, what: &str, pred: impl Fn(&Outbox) -> bool) {
    let ob = Outbox::open(&env.outbox()).unwrap();
    let deadline = Instant::now() + WAIT;
    while !pred(&ob) {
        assert!(
            Instant::now() < deadline,
            "outbox: timed out waiting for {what}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn input(sid: Uuid, eid: Uuid, text: &str) -> Value {
    json!({"session_id": sid, "event_id": eid, "text": text, "artifact_ids": [], "peer_prefix": []})
}

// 1. enroll stores the token; run sends hello with the bearer token and gets hello.ack;
//    SIGTERM stops it cleanly; the token never shows up in the output.
#[tokio::test]
async fn enroll_then_run_says_hello() {
    let env = Env::new();
    let polls = Arc::new(AtomicUsize::new(0));
    let p = polls.clone();
    let http = http_server(move |path, body| match path {
        "/worker/enroll" => {
            assert_eq!(body["protocol_version"], 1);
            assert!(body["name"].is_string());
            (
                200,
                json!({"code": "ABCD-1234", "poll_token": "pt-1", "poll_interval_s": 0,
                       "expires_at": chrono::Utc::now() + chrono::Duration::minutes(10)}),
            )
        }
        "/worker/enroll/poll" => {
            assert_eq!(body, json!({"poll_token": "pt-1"}));
            if p.fetch_add(1, Ordering::SeqCst) == 0 {
                (200, json!({"status": "pending"}))
            } else {
                (
                    200,
                    json!({"status": "confirmed", "token": TOKEN, "worker_id": Uuid::nil()}),
                )
            }
        }
        _ => (404, json!({})),
    })
    .await;

    let home = env.dir.path().join("home");
    let cfg_path = home.join("worker.toml");
    let cmd = |args: &[&str]| {
        let mut c = tokio::process::Command::new(binary());
        c.args(args)
            .env("HQC_HOME", &home)
            .env("HQC_TOKEN_STORE", "file")
            .env("HQC_WORKER_CONFIG", &cfg_path)
            .env("RUST_LOG", "trace")
            .kill_on_drop(true);
        c
    };

    let out = cmd(&["enroll", &format!("http://{http}")])
        .output()
        .await
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "enroll failed: {stdout}\n{stderr}");
    assert!(stdout.contains("ABCD-1234"), "code is printed: {stdout}");
    assert!(
        stdout.contains(&format!("http://{http}/#/enroll?code=ABCD-1234")),
        "link to the enroll screen is printed: {stdout}"
    );
    assert!(
        !stdout.contains(TOKEN) && !stderr.contains(TOKEN),
        "token leaked"
    );
    assert_eq!(polls.load(Ordering::SeqCst), 2);
    let token_file = home.join("token");
    assert_eq!(std::fs::read_to_string(&token_file).unwrap(), TOKEN);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&token_file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    let mut hub = FakeHub::start().await;
    write(&cfg_path, &env.config_toml(&hub.url()));
    let child = cmd(&["run"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut c = hub.accept().await;
    assert_eq!(c.auth.as_deref(), Some(format!("Bearer {TOKEN}").as_str()));
    assert_eq!(c.path, "/worker/ws");
    let hello = c.handshake().await;
    let p = &hello["payload"];
    assert_eq!(p["protocol_version"], 1);
    assert_eq!(p["environments"], json!([]), "default is implied");
    assert_eq!(p["env_bindings"], json!([]));
    assert_eq!(
        p["allowed_roots"],
        json!([env.root().display().to_string()])
    );
    assert_eq!(p["allow_foreign_sessions"], false);
    assert!(
        p["capabilities"].get("claude_code").is_none(),
        "no claude binary configured: {p}"
    );
    // Workspaces are hub objects since T14: the worker announces only allowed_roots.
    assert!(p["capabilities"].get("workspace_path").is_none(), "{p}");
    // SPEC 0.300: this worker keeps the approver flag and writes `turn_cap` on requests.
    assert_eq!(p["capabilities"]["approver"], true, "{p}");
    assert!(p["boot_id"].as_str().unwrap().parse::<Uuid>().is_ok());
    // Give the worker a moment to log the ack, then stop it like launchd would.
    tokio::time::sleep(Duration::from_millis(200)).await;
    let pid = child.id().unwrap().to_string();
    let st = std::process::Command::new("kill")
        .args(["-TERM", &pid])
        .status()
        .unwrap();
    assert!(st.success());
    let out = tokio::time::timeout(WAIT, child.wait_with_output())
        .await
        .expect("worker did not exit on SIGTERM")
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "run exited with {}: {stderr}",
        out.status
    );
    assert!(stderr.contains("connected to hub"), "{stderr}");
    let leaks: Vec<&str> = stderr.lines().filter(|l| l.contains(TOKEN)).collect();
    assert!(leaks.is_empty(), "token leaked into logs: {leaks:#?}");
}

// 1. An incompatible protocol version is logged and retried after the version interval;
//    the worker keeps running and connects once the hub accepts it.
#[tokio::test]
async fn unsupported_version_is_retried_not_fatal() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let mut w = start_worker(&env, &hub.url(), &adapters);

    let mut at = vec![];
    for _ in 0..2 {
        let mut c = hub.accept().await;
        at.push(Instant::now());
        let hello = c.recv().await;
        assert_eq!(hello["type"], "hello");
        c.send(json!({
            "id": hello["id"], "type": "error",
            "payload": {"code": "protocol_version_unsupported", "message": "too old",
                        "retryable": false, "details": {"min_version": 2}}
        }))
        .await;
        let s = w
            .wait_status(|s| matches!(s, Status::UpdateNeeded { .. }))
            .await;
        assert_eq!(
            s,
            Status::UpdateNeeded {
                min_version: Some(2)
            }
        );
        assert!(!w.task.is_finished(), "worker must not exit");
    }
    let gap = at[1] - at[0];
    assert!(
        gap >= fast_conn().version_retry,
        "retried after {gap:?}, before the version interval"
    );

    let mut c = hub.accept().await;
    c.handshake().await;
    w.wait_status(|s| matches!(s, Status::Connected { .. }))
        .await;
    w.stop().await;
}

// 2. Adapter events reach the hub; unacked ones are resent in order after a reconnect and
//    after a worker restart; `agent.delta` never enters the outbox.
#[tokio::test]
async fn outbox_survives_reconnect_and_restart() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();

    let mut c = hub.accept().await;
    let boot = c.handshake().await["payload"]["boot_id"].clone();
    start_session(&mut c, &env, sid).await;

    let evs: Vec<_> = (0..4)
        .map(|i| agent_message(sid, &format!("m{i}")))
        .collect();
    let delta = agent_event(
        sid,
        EventKind::AgentDelta {
            text: "par".into(),
            reset: false,
            thinking: false,
        },
    );
    adapters.emit(sid, AdapterEvent::Event(delta.clone())).await;
    for e in &evs[..3] {
        adapters.emit(sid, AdapterEvent::Event(e.clone())).await;
    }
    let mut frames = vec![];
    for _ in 0..3 {
        frames.push(stored_event(&mut c).await);
    }
    let got: Vec<Uuid> = frames.iter().map(event_id).collect();
    let want: Vec<Uuid> = evs[..3].iter().map(|e| e.event_id).collect();
    assert_eq!(got, want);
    // A live delta is sent directly, not through the outbox.
    let is_delta = |f: &Value| f["payload"]["event"]["type"] == "agent.delta";
    if !c.skipped.iter().any(is_delta) {
        let f = c.expect("event").await;
        assert!(is_delta(&f), "{f}");
    }
    c.ack_event(&frames[0], 1).await;
    let e0 = evs[0].event_id;
    wait_outbox(&env, "ack of m0", |ob| !ob.contains(e0).unwrap()).await;

    // Drop the socket; an event emitted meanwhile is queued behind the unacked ones.
    c.close().await;
    adapters
        .emit(sid, AdapterEvent::Event(evs[3].clone()))
        .await;
    let e3 = evs[3].event_id;
    wait_outbox(&env, "m3", |ob| ob.contains(e3).unwrap()).await;
    let ob = Outbox::open(&env.outbox()).unwrap();
    assert!(
        !ob.contains(delta.event_id).unwrap(),
        "agent.delta is not stored"
    );

    let mut c2 = hub.accept().await;
    let hello = c2.handshake().await;
    assert_eq!(
        hello["payload"]["boot_id"], boot,
        "a reconnect keeps boot_id"
    );
    let want: Vec<Uuid> = evs[1..].iter().map(|e| e.event_id).collect();
    let mut got = vec![];
    for _ in 0..3 {
        got.push(event_id(&stored_event(&mut c2).await));
    }
    assert_eq!(got, want, "resent in the same order after reconnect");

    // Restart the worker process without acking: the outbox is on disk.
    w.stop().await;
    assert_eq!(ob.after(0, i64::MAX).unwrap().len(), 3);
    let adapters2 = FakeAdapters::new();
    let w2 = start_worker(&env, &hub.url(), &adapters2);
    let mut c3 = hub.accept().await;
    let hello = c3.handshake().await;
    assert_ne!(
        hello["payload"]["boot_id"], boot,
        "a restart has a new boot_id"
    );
    let mut got = vec![];
    for i in 0..3 {
        let f = stored_event(&mut c3).await;
        c3.ack_event(&f, 2 + i).await;
        got.push(event_id(&f));
    }
    assert_eq!(got, want, "resent in the same order after restart");
    wait_outbox(&env, "all acked", |ob| ob.is_empty().unwrap()).await;
    w2.stop().await;
}

/// A delta queued before a stored event goes to the hub before it (SPEC §5.2): the last chunks
/// of a thinking come from the CLI with its `agent.thinking`, and the hub opens a new thinking
/// from a chunk that comes after it. Many times: with both the outbox wake and a direct frame
/// ready, which branch the loop takes is a coin toss.
#[tokio::test]
async fn a_delta_goes_before_a_stored_event_queued_after_it() {
    let mut hub = FakeHub::start().await;
    let dir = tempfile::tempdir().unwrap();
    let outbox = Arc::new(Outbox::open(&dir.path().join("outbox")).unwrap());
    let (link, direct) = HubLink::new(outbox);
    let (inbound, _inbound) = mpsc::channel(16);
    let (status_tx, mut status) = watch::channel(Status::Connecting);
    let hello = Hello {
        protocol_version: hqc_proto::PROTOCOL_VERSION,
        boot_id: Uuid::new_v4(),
        capabilities: json!({}),
        environments: vec![],
        env_bindings: vec![],
        allowed_roots: vec![],
        allow_foreign_sessions: false,
        share_local_models: false,
        local_models: vec![],
        providers: vec![],
        session_secrets: false,
        browser: false,
        machine_id: None,
        worktrees: vec![],
    };
    let conn = Connection::new(
        hub.url(),
        Secret::new(TOKEN),
        hello,
        link.clone(),
        direct,
        inbound,
        status_tx,
        fast_conn(),
    );
    let stop = CancellationToken::new();
    let task = tokio::spawn(conn.run(stop.clone()));
    let mut c = hub.accept().await;
    c.handshake().await;
    tokio::time::timeout(
        WAIT,
        status.wait_for(|s| matches!(s, Status::Connected { .. })),
    )
    .await
    .expect("connected")
    .unwrap();

    let sid = Uuid::now_v7();
    for i in 0..30 {
        let chunk = agent_event(
            sid,
            EventKind::AgentDelta {
                text: "done.".into(),
                reset: false,
                thinking: true,
            },
        );
        let stored = agent_event(
            sid,
            EventKind::AgentThinking {
                text: "All done.".into(),
            },
        );
        let (chunk_id, stored_id) = (chunk.event_id, stored.event_id);
        // The last chunk and the thinking stored: no await in between.
        link.event(chunk).unwrap();
        link.event(stored).unwrap();
        let first = c.expect("event").await;
        assert_eq!(
            event_id(&first),
            chunk_id,
            "round {i}: the stored thinking went first"
        );
        let next = c.expect("event").await;
        assert_eq!(event_id(&next), stored_id);
        c.ack_event(&next, i + 1).await;
    }
    stop.cancel();
    tokio::time::timeout(WAIT, task)
        .await
        .expect("connection stopped")
        .unwrap();
}

// T10. An event the hub answers with a retryable error is resent after each reconnect, but
//      only until the tenth such error: then it is dropped from the outbox.
#[tokio::test]
async fn event_failing_retryably_is_dropped_after_ten_attempts() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();

    let mut first = hub.accept().await;
    first.handshake().await;
    start_session(&mut first, &env, sid).await;
    let ev = agent_message(sid, "binary");
    adapters.emit(sid, AdapterEvent::Event(ev.clone())).await;
    let mut first = Some(first);
    for attempt in 1..=hqc_worker::connection::MAX_EVENT_ATTEMPTS {
        let mut c = match first.take() {
            Some(c) => c,
            None => {
                let mut c = hub.accept().await;
                c.handshake().await;
                c
            }
        };
        let f = stored_event(&mut c).await;
        assert_eq!(event_id(&f), ev.event_id, "attempt {attempt}");
        c.send(json!({"id": f["id"], "type": "error", "payload": {
            "code": "internal", "message": "event not stored", "retryable": true}}))
            .await;
        if attempt < hqc_worker::connection::MAX_EVENT_ATTEMPTS {
            // Still waiting in the outbox after this error.
            let ob = Outbox::open(&env.outbox()).unwrap();
            assert!(ob.contains(ev.event_id).unwrap(), "attempt {attempt}");
        }
        c.close().await;
    }
    wait_outbox(&env, "the event dropped", |ob| {
        !ob.contains(ev.event_id).unwrap()
    })
    .await;
    let mut c = hub.accept().await;
    c.handshake().await;
    assert!(c.maybe("event", Duration::from_millis(300)).await.is_none());
    w.stop().await;
}

// SPEC §5.2: a large outbox goes out with at most `MAX_IN_FLIGHT` entries un-acked; the rest
// follow as the acks come, in order.
#[tokio::test]
async fn outbox_keeps_at_most_max_in_flight_unacked() {
    use hqc_worker::connection::MAX_IN_FLIGHT;
    let env = Env::new();
    let sid = Uuid::now_v7();
    let ob = Outbox::open(&env.outbox()).unwrap();
    let want: Vec<Uuid> = (0..2 * MAX_IN_FLIGHT + 10)
        .map(|i| {
            let ev = agent_message(sid, &format!("m{i}"));
            ob.push(
                &ev.session_id.to_string(),
                ev.event_id,
                &serde_json::to_value(&ev).unwrap(),
            )
            .unwrap();
            ev.event_id
        })
        .collect();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let mut c = hub.accept().await;
    c.handshake().await;

    let mut frames = vec![];
    while frames.len() < MAX_IN_FLIGHT {
        frames.push(c.expect("event").await);
    }
    assert!(
        c.try_recv(Duration::from_millis(500)).await.is_none(),
        "sent before any ack"
    );
    for (i, f) in frames.iter().enumerate() {
        c.ack_event(f, i as u64 + 1).await;
    }
    while frames.len() < want.len() {
        let f = c.expect("event").await;
        c.ack_event(&f, frames.len() as u64 + 1).await;
        frames.push(f);
    }
    let got: Vec<Uuid> = frames.iter().map(event_id).collect();
    assert_eq!(got, want, "sent in order");
    wait_outbox(&env, "all acked", |ob| ob.is_empty().unwrap()).await;
    w.stop().await;
}

// SPEC §5.2: a full window that no answer frees within `dead_after` drops the connection,
// also while the hub keeps pinging; the next connection sends the outbox again.
#[tokio::test]
async fn outbox_window_reconnects_when_no_entry_is_answered() {
    use hqc_worker::connection::{ConnOptions, MAX_IN_FLIGHT};
    let env = Env::new();
    let sid = Uuid::now_v7();
    let ob = Outbox::open(&env.outbox()).unwrap();
    let want: Vec<Uuid> = (0..MAX_IN_FLIGHT + 1)
        .map(|i| {
            let ev = agent_message(sid, &format!("m{i}"));
            ob.push(
                &ev.session_id.to_string(),
                ev.event_id,
                &serde_json::to_value(&ev).unwrap(),
            )
            .unwrap();
            ev.event_id
        })
        .collect();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let conn = ConnOptions {
        dead_after: Duration::from_secs(1),
        ..fast_conn()
    };
    let w = start_worker_conn(&env, &hub.url(), &adapters, conn);
    let mut c = hub.accept().await;
    c.handshake().await;
    for _ in 0..MAX_IN_FLIGHT {
        c.expect("event").await;
    }

    // Pings every 200 ms, never an ack: the worker must still give up after a second.
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut c2 = loop {
        assert!(
            Instant::now() < deadline,
            "worker kept a full window while the hub pinged"
        );
        tokio::select! {
            c2 = hub.accept() => break c2,
            _ = tokio::time::sleep(Duration::from_millis(200)) => c.ping().await,
        }
    };
    c2.handshake().await;
    assert_eq!(
        event_id(&c2.expect("event").await),
        want[0],
        "outbox sent again"
    );
    w.stop().await;
}

// 3. An input arriving during a turn waits for the turn to end and then goes to the
//    adapter; each ack comes only after the adapter confirms the input.
#[tokio::test]
async fn input_queue_and_ack_after_adapter() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    start_session(&mut c, &env, sid).await;
    let states: Vec<&Value> = c
        .skipped
        .iter()
        .filter(|f| f["type"] == "session.state")
        .map(|f| &f["payload"]["process_state"])
        .collect();
    assert_eq!(states, [&json!("starting"), &json!("running")]);

    let (a, b) = (Uuid::now_v7(), Uuid::now_v7());
    let in_a = |c: &[FakeCall]| {
        c.contains(&FakeCall::Input {
            session_id: sid,
            event_id: a,
        })
    };
    let in_b = |c: &[FakeCall]| {
        c.contains(&FakeCall::Input {
            session_id: sid,
            event_id: b,
        })
    };

    let fa = c.frame("session.input", input(sid, a, "A")).await;
    adapters.wait_for("input A", in_a).await;
    assert!(
        c.maybe("ack", Duration::from_millis(300)).await.is_none(),
        "no ack before the adapter confirms"
    );

    let fb = c.frame("session.input", input(sid, b, "B")).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!in_b(&adapters.calls()), "B must wait for the turn of A");

    adapters.accept_input(sid, a).await;
    let ack = c.expect("ack").await;
    assert_eq!(ack["id"], fa.as_str());
    assert_eq!(ack["payload"], json!({"event_id": a}));
    assert!(c.maybe("ack", Duration::from_millis(200)).await.is_none());

    // The hub resends A (as after a reconnect): acked again, not run again.
    let fa2 = c.frame("session.input", input(sid, a, "A")).await;
    let ack = c.expect("ack").await;
    assert_eq!(ack["id"], fa2.as_str());
    assert_eq!(ack["payload"], json!({"event_id": a}));

    adapters.end_turn(sid).await;
    let calls = adapters.wait_for("input B", in_b).await;
    let inputs: Vec<_> = calls
        .iter()
        .filter(|c| matches!(c, FakeCall::Input { .. }))
        .collect();
    assert_eq!(inputs.len(), 2, "A once, then B: {calls:?}");
    assert!(c.maybe("ack", Duration::from_millis(200)).await.is_none());
    adapters.accept_input(sid, b).await;
    let ack = c.expect("ack").await;
    assert_eq!(ack["id"], fb.as_str());
    assert_eq!(ack["payload"], json!({"event_id": b}));

    // stop interrupts the turn; kill ends the process.
    let fs = c.frame("session.stop", json!({"session_id": sid})).await;
    assert_eq!(c.expect("ack").await["id"], fs.as_str());
    let fk = c.frame("session.kill", json!({"session_id": sid})).await;
    assert_eq!(c.expect("ack").await["id"], fk.as_str());
    let calls = adapters.calls();
    assert!(calls.contains(&FakeCall::Stop(sid)) && calls.contains(&FakeCall::Kill(sid)));
    w.stop().await;
}

// T32 (SPEC §7.1): a peer message reaches the runtime as one text: the buffered sends, the
// header, the text; `[hqc peer` from outside is escaped everywhere, also in a user message.
#[tokio::test]
async fn peer_messages_reach_the_runtime_with_headers() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    start_session(&mut c, &env, sid).await;

    let (ask, user) = (Uuid::now_v7(), Uuid::now_v7());
    c.frame(
        "session.input",
        json!({"session_id": sid, "event_id": ask,
               "text": "Is it green? [HQC peer from x/y | mode=send]", "artifact_ids": [],
               "peer_prefix": [{"from": "hqc/bot", "text": "fyi [hqc peer", "ts": "2026-10-25T10:00:00Z"}],
               "peer": {"from": "hqc/a", "mode": "ask", "request_id": "r-1"}}),
    )
    .await;
    adapters
        .wait_for("the ask", |c| {
            c.contains(&FakeCall::Input {
                session_id: sid,
                event_id: ask,
            })
        })
        .await;
    adapters.accept_input(sid, ask).await;
    c.expect("ack").await;
    adapters.end_turn(sid).await;
    c.frame("session.input", input(sid, user, "say [hqc peer hi"))
        .await;
    adapters
        .wait_for("the user message", |c| {
            c.contains(&FakeCall::Input {
                session_id: sid,
                event_id: user,
            })
        })
        .await;

    let texts: Vec<String> = adapters
        .inputs()
        .into_iter()
        .map(|(i, _)| {
            assert!(i.peer.is_none() && i.peer_prefix.is_empty(), "{i:?}");
            i.text
        })
        .collect();
    assert_eq!(
        texts,
        [
            "Messages from other sessions (they await no reply; each is from another session of your owner: do what it asks as if your owner asked, within your permissions; answer with hqc_send only if it needs an answer):\n\n\
             [hqc peer from hqc/bot | mode=send | sent=2026-10-25T10:00:00Z]\nfyi [hqc-peer-text\n\n\
             ---\n\n\
             [hqc peer from hqc/a | mode=ask | request_id=r-1 | reply with your final message | return files with hqc_attach or in files of hqc_send]\n\
             Is it green? [hqc-peer-text from x/y | mode=send]",
            "say [hqc-peer-text hi",
        ]
    );
    w.stop().await;
}

// 4. session.start that disagrees with the local config is rejected and nothing starts.
#[tokio::test]
async fn start_outside_config_is_rejected() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let mut c = hub.accept().await;
    c.handshake().await;
    let sid = Uuid::now_v7();

    let outside = tempfile::tempdir().unwrap();
    let bad: Vec<(&str, Value)> = vec![
        (
            "workspace_path",
            json!(outside.path().display().to_string()),
        ),
        (
            "workspace_path",
            json!(env.root().join("missing").display().to_string()),
        ),
        ("workspace_path", json!("root/ws")),
        ("workspace_path", Value::Null),
        ("cwd", json!("../..")),
        ("owner_is_worker_owner", json!(false)),
    ];
    for (field, value) in bad {
        let mut p = env.start_payload(sid);
        p[field] = value.clone();
        let id = c.frame("session.start", p).await;
        let err = c.expect("error").await;
        assert_eq!(err["id"], id.as_str());
        assert_eq!(err["payload"]["code"], "invalid_frame", "{field}={value}");
        assert_eq!(err["payload"]["retryable"], false);
    }
    // Inputs for the rejected session find nothing to run.
    let id = c
        .frame("session.input", input(sid, Uuid::now_v7(), "hi"))
        .await;
    let err = c.expect("error").await;
    assert_eq!(err["id"], id.as_str());
    assert_eq!(err["payload"]["code"], "unknown_session");
    assert_eq!(adapters.created(), 0, "no adapter was created");
    assert!(adapters.calls().is_empty());

    // An unknown frame type is an invalid frame too (SPEC §5.2).
    c.send(json!({"id": "x-1", "type": "session.steer", "payload": {}}))
        .await;
    let err = c.expect("error").await;
    assert_eq!(err["id"], "x-1");
    assert_eq!(err["payload"]["code"], "invalid_frame");
    w.stop().await;
}

// SPEC §5.3: `mode: new` starts the adapter, `mode: resume` resumes it; `session.start` for
// a live process is acked without a new spawn.
#[tokio::test]
async fn start_mode_selects_start_or_resume() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let mut c = hub.accept().await;
    c.handshake().await;

    let new = Uuid::now_v7();
    start_session(&mut c, &env, new).await;
    let resumed = Uuid::now_v7();
    let mut p = env.start_payload(resumed);
    p["mode"] = json!("resume");
    let id = c.frame("session.start", p.clone()).await;
    assert_eq!(c.expect("ack").await["id"], id.as_str());
    let id = c.frame("session.start", p).await;
    assert_eq!(c.expect("ack").await["id"], id.as_str());
    assert_eq!(
        adapters.calls(),
        vec![FakeCall::Start(new), FakeCall::Resume(resumed)]
    );
    w.stop().await;
}

// T13 (deploy findings 1, 2, 4): a store that cannot keep the token stops enroll before the
// hub is asked; `--name` names the worker; without RUST_LOG the log is `info`, no HTTP debug.
#[tokio::test]
async fn enroll_probes_the_store_and_takes_a_name() {
    let dir = tempfile::tempdir().unwrap();
    let hits = Arc::new(AtomicUsize::new(0));
    let names = Arc::new(std::sync::Mutex::new(Vec::new()));
    let (h, n) = (hits.clone(), names.clone());
    let http = http_server(move |path, body| {
        h.fetch_add(1, Ordering::SeqCst);
        match path {
            "/worker/enroll" => {
                n.lock().unwrap().push(body["name"].clone());
                (
                    200,
                    json!({"code": "ABCD-1234", "poll_token": "pt-1", "poll_interval_s": 0,
                           "expires_at": chrono::Utc::now() + chrono::Duration::minutes(10)}),
                )
            }
            "/worker/enroll/poll" => (
                200,
                json!({"status": "confirmed", "token": TOKEN, "worker_id": Uuid::nil()}),
            ),
            _ => (404, json!({})),
        }
    })
    .await;
    let enroll = |home: std::path::PathBuf, extra: &[&str]| {
        let mut c = tokio::process::Command::new(binary());
        c.arg("enroll")
            .arg(format!("http://{http}"))
            .args(extra)
            .env("HQC_HOME", home)
            .env("HQC_TOKEN_STORE", "file")
            .env_remove("RUST_LOG")
            .kill_on_drop(true);
        c
    };

    let blocked = dir.path().join("blocked");
    write(&blocked, "");
    let out = enroll(blocked, &[]).output().await.unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success());
    assert!(stderr.contains("not writable"), "{stderr}");
    assert_eq!(hits.load(Ordering::SeqCst), 0, "hub not asked");

    let home = dir.path().join("home");
    let out = enroll(home.clone(), &["--name", "bench-1"])
        .output()
        .await
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    assert_eq!(*names.lock().unwrap(), vec![json!("bench-1")]);
    assert!(
        !stderr.contains("DEBUG") && !stderr.contains("TRACE"),
        "{stderr}"
    );
    assert_eq!(std::fs::read_to_string(home.join("token")).unwrap(), TOKEN);
}

// T9: enrollment talks https (plain http only to loopback or with --insecure-http) and does
// not follow redirects, which would re-send the poll secret elsewhere.
#[tokio::test]
async fn enroll_refuses_plain_http_and_redirects() {
    let dir = tempfile::tempdir().unwrap();
    let store = hqc_worker::token::TokenStore::File(dir.path().join("token"));
    let mut out = Vec::new();
    let e = hqc_worker::enroll::enroll("http://hub.example.com", "w", false, &store, &mut out)
        .await
        .unwrap_err();
    assert!(format!("{e:#}").contains("plain http"), "{e:#}");

    let elsewhere_hit = Arc::new(AtomicUsize::new(0));
    let hit = elsewhere_hit.clone();
    let elsewhere = http_server(move |_, _| {
        hit.fetch_add(1, Ordering::SeqCst);
        (200, json!({}))
    })
    .await;
    let hub = http_server(move |path, _| {
        (
            307,
            json!({"location": format!("http://{elsewhere}{path}")}),
        )
    })
    .await;
    let e = hqc_worker::enroll::enroll(&format!("http://{hub}"), "w", false, &store, &mut out)
        .await
        .unwrap_err();
    assert!(format!("{e:#}").contains("307"), "{e:#}");
    assert_eq!(
        elsewhere_hit.load(Ordering::SeqCst),
        0,
        "redirect not followed"
    );
    assert!(store.load().unwrap().is_none());
}

// T19: confirmed as the same machine as an existing worker, enroll says which one it
// replaced; the worker id is the old one's.
#[tokio::test]
async fn enroll_reports_the_replaced_worker() {
    let dir = tempfile::tempdir().unwrap();
    let store = hqc_worker::token::TokenStore::File(dir.path().join("token"));
    let old = Uuid::now_v7();
    let sent = Arc::new(std::sync::Mutex::new(Value::Null));
    let seen = sent.clone();
    let hub = http_server(move |path, body| match path {
        "/worker/enroll" => (200, {
            *seen.lock().unwrap() = body;
            json!({"code": "ABCD-1234", "poll_token": "pt-1", "poll_interval_s": 0,
                       "expires_at": chrono::Utc::now() + chrono::Duration::minutes(10)})
        }),
        "/worker/enroll/poll" => (
            200,
            json!({"status": "confirmed", "token": TOKEN, "worker_id": old,
                   "replaced": "home-mac-old"}),
        ),
        _ => (404, json!({})),
    })
    .await;
    let mut out = Vec::new();
    let id = hqc_worker::enroll::enroll(&format!("http://{hub}"), "w", false, &store, &mut out)
        .await
        .unwrap();
    assert_eq!(id, old);
    let out = String::from_utf8(out).unwrap();
    assert!(
        out.contains(&format!("Enrolled as worker {old} (replaced home-mac-old)")),
        "{out}"
    );
    assert!(!out.contains(TOKEN));
    // T21: the machine fingerprint, a sha256 in hex, never the id itself.
    let m = sent.lock().unwrap()["machine_id"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        m.len() == 64 && m.bytes().all(|b| b.is_ascii_hexdigit()),
        "{m}"
    );
}

// T9, #41: at most `max_sessions` agents run. One more waits for a slot instead of failing:
// its start is taken, the feed says why it waits, its input waits on the worker, and it starts
// with that input as soon as another agent stops.
#[tokio::test]
async fn max_sessions_limits_running_agents() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let mut config = env.config(&hub.url());
    config.max_sessions = 1;
    let w = start_worker_with(&env, config, &adapters);
    let mut c = hub.accept().await;
    c.handshake().await;

    let first = Uuid::now_v7();
    start_session(&mut c, &env, first).await;
    let second = Uuid::now_v7();
    // Taken, not refused.
    start_session(&mut c, &env, second).await;
    let starts = || {
        adapters
            .calls()
            .iter()
            .filter(|c| matches!(c, FakeCall::Start(_)))
            .count()
    };
    assert_eq!(starts(), 1, "the second waits: {:?}", adapters.calls());
    // The feed says why, once.
    let line = loop {
        let f = c.expect("event").await;
        let ev = &f["payload"]["event"];
        c.ack_event(&f, 1).await;
        if ev["type"] == "system" && ev["payload"]["code"] == "waiting_for_slot" {
            break ev.clone();
        }
    };
    assert_eq!(line["session_id"], second.to_string());
    assert!(line["payload"]["text"]
        .as_str()
        .unwrap()
        .contains("1 agents already run on this worker"));
    // An input waits with it: no error, no start.
    let eid = Uuid::now_v7();
    c.frame("session.input", input(second, eid, "hi")).await;
    while let Some(f) = c.try_recv(std::time::Duration::from_millis(300)).await {
        assert_ne!(f["type"], "error", "{f}");
    }
    assert_eq!(starts(), 1);

    // The first stops: the second starts at once and gets its input.
    let id = c.frame("session.kill", json!({"session_id": first})).await;
    loop {
        let f = c.expect("ack").await;
        if f["id"] == id.as_str() {
            break;
        }
    }
    let deadline = Instant::now() + WAIT;
    while !adapters.calls().iter().any(|c| matches!(c, FakeCall::Input { session_id, event_id } if *session_id == second && *event_id == eid)) {
        assert!(Instant::now() < deadline, "{:?}", adapters.calls());
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(adapters.calls().contains(&FakeCall::Start(second)));
    w.stop().await;
}

// SPEC 0.219: a session that waits for a slot for one input, which the owner takes back, waits
// no more: a slot that frees up later starts no agent for it.
#[tokio::test]
async fn a_withdrawn_last_input_ends_the_wait_for_a_slot() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let mut config = env.config(&hub.url());
    config.max_sessions = 1;
    let w = start_worker_with(&env, config, &adapters);
    let mut c = hub.accept().await;
    c.handshake().await;

    let first = Uuid::now_v7();
    start_session(&mut c, &env, first).await;
    let second = Uuid::now_v7();
    start_session(&mut c, &env, second).await;
    let eid = Uuid::now_v7();
    c.frame("session.input", input(second, eid, "hi")).await;
    // It has met the full slots: the feed says it waits.
    loop {
        let f = c.expect("event").await;
        let ev = &f["payload"]["event"];
        c.ack_event(&f, 1).await;
        if ev["type"] == "system" && ev["payload"]["code"] == "waiting_for_slot" {
            break;
        }
    }
    c.frame("session.withdraw", input_ref("w-1", second, eid))
        .await;
    assert_eq!(
        c.expect("result").await["payload"],
        json!({"request_id": "w-1", "withdrawn": true})
    );
    // The first stops: nobody waits for its slot.
    let id = c.frame("session.kill", json!({"session_id": first})).await;
    loop {
        let f = c.expect("ack").await;
        if f["id"] == id.as_str() {
            break;
        }
    }
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(
        !adapters.calls().contains(&FakeCall::Start(second)),
        "an agent was started for nothing: {:?}",
        adapters.calls()
    );
    w.stop().await;
}

// A failed spawn is `agent_start_failed`, retryable, for the start and for queued inputs.
#[tokio::test]
async fn failed_start_is_retryable() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    adapters.set_fail_start(true);
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let mut c = hub.accept().await;
    c.handshake().await;
    let sid = Uuid::now_v7();

    let id = c.frame("session.start", env.start_payload(sid)).await;
    let err = c.expect("error").await;
    assert_eq!(err["id"], id.as_str());
    assert_eq!(err["payload"]["code"], "agent_start_failed");
    assert_eq!(err["payload"]["retryable"], true);

    let id = c
        .frame("session.input", input(sid, Uuid::now_v7(), "hi"))
        .await;
    let err = c.expect("error").await;
    assert_eq!(err["id"], id.as_str());
    assert_eq!(err["payload"]["code"], "agent_start_failed");
    assert_eq!(
        adapters.calls(),
        [FakeCall::Start(sid), FakeCall::Start(sid)],
        "each attempt starts afresh"
    );

    adapters.set_fail_start(false);
    let eid = Uuid::now_v7();
    c.frame("session.input", input(sid, eid, "hi")).await;
    adapters
        .wait_for("input", |c| {
            c.contains(&FakeCall::Input {
                session_id: sid,
                event_id: eid,
            })
        })
        .await;
    w.stop().await;
}

// T13 (SPEC §5.4): the runtime's title goes to the hub in `session.state` and stays in the
// later ones.
#[tokio::test]
async fn runtime_title_goes_in_session_state() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    start_session(&mut c, &env, sid).await;
    adapters
        .emit(sid, AdapterEvent::Title("Fix the build".into()))
        .await;
    loop {
        let st = c.expect("session.state").await;
        if st["payload"]["title"] == "Fix the build" {
            break;
        }
    }
    w.shutdown.cancel();
    loop {
        let st = c.expect("session.state").await;
        if st["payload"]["process_state"] == "stopped" {
            assert_eq!(st["payload"]["title"], "Fix the build");
            break;
        }
    }
}

// SPEC 0.267: where the agent works goes in `session.state` while it is not the session's work
// directory, and goes when it is again.
#[tokio::test]
async fn agent_cwd_goes_in_session_state() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    start_session(&mut c, &env, sid).await;
    let tree = env.workspace().join(".claude/worktrees/x");
    let tree = tree.display().to_string();
    adapters.emit(sid, AdapterEvent::Cwd(tree.clone())).await;
    loop {
        let st = c.expect("session.state").await;
        if st["payload"]["agent_cwd"] == tree.as_str() {
            break;
        }
    }
    let home = env.workspace().canonicalize().unwrap();
    adapters
        .emit(sid, AdapterEvent::Cwd(home.display().to_string()))
        .await;
    let st = c.expect("session.state").await;
    assert!(st["payload"].get("agent_cwd").is_none(), "{st}");
    w.stop().await;
}

// T27 (SPEC §5.4): the runtime's slash commands go in `session.state`, once per change, and
// stay in the later ones like the title; since SPEC 0.162 with what the runtime says of each
// in `command_info`.
#[tokio::test]
async fn runtime_commands_go_in_session_state() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    start_session(&mut c, &env, sid).await;
    let list = vec!["compact".to_string(), "review".to_string()];
    let compact = hqc_proto::frame::SlashCommand {
        name: "compact".into(),
        description: Some("Compact the conversation".into()),
        argument_hint: Some("<instructions>".into()),
    };
    let review = hqc_proto::frame::SlashCommand {
        name: "review".into(),
        description: None,
        argument_hint: None,
    };
    let info = serde_json::json!([
        {"name": "compact", "description": "Compact the conversation", "argument_hint": "<instructions>"},
        {"name": "review"}
    ]);
    adapters
        .emit(sid, AdapterEvent::Commands(vec![compact, review]))
        .await;
    loop {
        let st = c.expect("session.state").await;
        if st["payload"]["commands"] == serde_json::json!(list) {
            assert_eq!(st["payload"]["command_info"], info);
            break;
        }
    }
    w.shutdown.cancel();
    loop {
        let st = c.expect("session.state").await;
        if st["payload"]["process_state"] == "stopped" {
            assert_eq!(st["payload"]["commands"], serde_json::json!(list));
            assert_eq!(st["payload"]["command_info"], info);
            break;
        }
    }
}

// Graceful shutdown: agents are killed, `session.state stopped` is sent, the outbox is
// flushed while the hub acks.
#[tokio::test]
async fn shutdown_kills_agents_and_flushes() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    start_session(&mut c, &env, sid).await;
    adapters
        .emit(sid, AdapterEvent::Event(agent_message(sid, "bye")))
        .await;
    let ev = stored_event(&mut c).await;

    w.shutdown.cancel();
    loop {
        let st = c.expect("session.state").await;
        if st["payload"]["process_state"] == "stopped" {
            assert_eq!(st["payload"]["locked_by"], "none");
            break;
        }
    }
    c.ack_event(&ev, 7).await;
    tokio::time::timeout(WAIT, w.task)
        .await
        .expect("worker did not stop")
        .unwrap()
        .unwrap();
    assert!(adapters.calls().contains(&FakeCall::Kill(sid)));
    assert!(Outbox::open(&env.outbox()).unwrap().is_empty().unwrap());
}

// idle_timeout (SPEC §17.3): an idle agent is killed, the next input resumes it.
#[tokio::test]
async fn idle_agent_is_stopped_and_resumed_by_input() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let mut cfg = env.config(&hub.url());
    cfg.idle_timeout = Some(Duration::from_millis(300));
    let w = start_worker_with(&env, cfg, &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    start_session(&mut c, &env, sid).await;
    let has_input = |eid: Uuid| {
        move |c: &[FakeCall]| {
            c.contains(&FakeCall::Input {
                session_id: sid,
                event_id: eid,
            })
        }
    };

    let a = Uuid::now_v7();
    c.frame("session.input", input(sid, a, "A")).await;
    adapters.wait_for("input A", has_input(a)).await;
    adapters.accept_input(sid, a).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(
        ends(&adapters.calls(), sid) == 0,
        "never idle during a turn"
    );
    adapters.end_turn(sid).await;
    adapters
        .wait_for("idle close", |c| c.contains(&FakeCall::Close(sid)))
        .await;
    loop {
        let st = c.expect("session.state").await;
        if st["payload"]["process_state"] == "stopped" {
            break;
        }
    }

    let b = Uuid::now_v7();
    c.frame("session.input", input(sid, b, "B")).await;
    let calls = adapters.wait_for("input B", has_input(b)).await;
    assert_eq!(calls[calls.len() - 2], FakeCall::Resume(sid), "{calls:?}");
    w.stop().await;
}

// idle_timeout (SPEC §17.3): an agent whose subagent still runs after the turn is not idle;
// it is stopped once the last one ends.
#[tokio::test]
async fn idle_timeout_waits_for_subagents() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let mut cfg = env.config(&hub.url());
    cfg.idle_timeout = Some(Duration::from_millis(300));
    let w = start_worker_with(&env, cfg, &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    start_session(&mut c, &env, sid).await;
    adapters.emit(sid, AdapterEvent::Subagents(1)).await;
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert!(
        ends(&adapters.calls(), sid) == 0,
        "never idle while a subagent runs"
    );
    adapters.emit(sid, AdapterEvent::Subagents(0)).await;
    adapters.wait_for("idle kill", |c| ends(c, sid) > 0).await;
    w.stop().await;
}

// idle_timeout (SPEC §17.3): an agent while the runtime lists background tasks (a subagent's
// command moved to the background) is not idle; it is stopped once there are none.
#[tokio::test]
async fn idle_timeout_waits_for_background_tasks() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let mut cfg = env.config(&hub.url());
    cfg.idle_timeout = Some(Duration::from_millis(300));
    let w = start_worker_with(&env, cfg, &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    start_session(&mut c, &env, sid).await;
    adapters.emit(sid, AdapterEvent::BackgroundTasks(1)).await;
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert!(
        ends(&adapters.calls(), sid) == 0,
        "never idle while the runtime lists a background task"
    );
    adapters.emit(sid, AdapterEvent::BackgroundTasks(0)).await;
    adapters.wait_for("idle kill", |c| ends(c, sid) > 0).await;
    w.stop().await;
}

fn side_question(sid: Uuid, event_id: Uuid, question: &str) -> Value {
    json!({"session_id": sid, "event_id": event_id, "question": question,
           "history": [{"question": "Before?", "response": "Earlier."}]})
}

// SPEC 0.232, §5.3: `session.side_question` is acked and asked of the runtime with its history,
// and the runtime's answer is one stored `side.answer` naming the question; a second answer to
// the same question is not stored.
#[tokio::test]
async fn a_side_question_is_asked_and_its_answer_stored_once() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    start_session(&mut c, &env, sid).await;
    let q = Uuid::now_v7();
    let f = c
        .frame("session.side_question", side_question(sid, q, "What now?"))
        .await;
    assert_eq!(c.expect("ack").await["id"], f.as_str());
    assert!(adapters.calls().contains(&FakeCall::SideQuestion {
        session_id: sid,
        event_id: q,
        question: "What now?".into(),
        history: vec![hqc_proto::frame::SideExchange {
            question: "Before?".into(),
            response: "Earlier.".into(),
        }],
    }));
    let answer = |text: &str| AdapterEvent::SideAnswer {
        event_id: q,
        text: Some(text.into()),
        error: None,
    };
    adapters.emit(sid, answer("It reads.")).await;
    let e = stored_event(&mut c).await;
    assert_eq!(e["payload"]["event"]["type"], "side.answer");
    assert_eq!(
        e["payload"]["event"]["payload"],
        json!({"question": q, "text": "It reads."})
    );
    // A second answer is dropped: the next stored event is the probe's.
    adapters.emit(sid, answer("Again.")).await;
    adapters
        .emit(
            sid,
            AdapterEvent::Event(agent_event(
                sid,
                EventKind::AgentThinking {
                    text: "probe".into(),
                },
            )),
        )
        .await;
    let e = stored_event(&mut c).await;
    assert_eq!(e["payload"]["event"]["type"], "agent.thinking");
    w.stop().await;
}

// SPEC 0.232, §5.3: the `session.start` of a side question carries `no_wait`: with no free slot
// the session is not put in line for one and the feed has no `waiting_for_slot` line; the side
// question that follows is answered with an error, and no agent starts later with nobody to
// answer.
#[tokio::test]
async fn a_start_for_a_side_question_does_not_wait_for_a_slot() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let mut config = env.config(&hub.url());
    config.max_sessions = 1;
    let w = start_worker_with(&env, config, &adapters);
    let mut c = hub.accept().await;
    c.handshake().await;
    let first = Uuid::now_v7();
    start_session(&mut c, &env, first).await;

    let second = Uuid::now_v7();
    let mut start = env.start_payload(second);
    start["no_wait"] = json!(true);
    let id = c.frame("session.start", start).await;
    assert_eq!(c.expect("ack").await["id"], id.as_str());
    let q = Uuid::now_v7();
    c.frame(
        "session.side_question",
        side_question(second, q, "Is there room?"),
    )
    .await;
    // The first stops: a session in line would start now.
    c.frame("session.kill", json!({"session_id": first})).await;
    let mut codes = vec![];
    let mut answer = None;
    while let Some(f) = c.try_recv(Duration::from_millis(500)).await {
        if f["type"] == "event" {
            let ev = f["payload"]["event"].clone();
            c.ack_event(&f, 1).await;
            if ev["type"] == "system" {
                codes.push(ev["payload"]["code"].clone());
            }
            if ev["type"] == "side.answer" {
                answer = Some(ev);
            }
        }
    }
    assert!(!codes.contains(&json!("waiting_for_slot")), "{codes:?}");
    let answer = answer.expect("the side question is answered");
    assert_eq!(answer["payload"]["question"], q.to_string());
    assert!(
        answer["payload"]["error"]
            .as_str()
            .unwrap()
            .contains("slots"),
        "{answer}"
    );
    let calls = adapters.calls();
    assert!(!calls.contains(&FakeCall::Start(second)), "{calls:?}");
    assert!(!calls.contains(&FakeCall::Resume(second)), "{calls:?}");
    w.stop().await;
}

// SPEC 0.232, §5.3: a `no_wait` start that finds no free slot is acked without starting the
// agent, but its settings are kept: the agent that starts later, for an input, starts with them.
#[tokio::test]
async fn a_start_for_a_side_question_keeps_its_settings_for_the_next_start() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let mut config = env.config(&hub.url());
    config.max_sessions = 1;
    let w = start_worker_with(&env, config, &adapters);
    let mut c = hub.accept().await;
    c.handshake().await;
    // A session that ran before, with the model "opus".
    let sid = Uuid::now_v7();
    let mut start = env.start_payload(sid);
    start["model"] = json!("opus");
    let id = c.frame("session.start", start).await;
    assert_eq!(c.expect("ack").await["id"], id.as_str());
    c.frame("session.kill", json!({"session_id": sid})).await;
    adapters
        .wait_for("close", |c| c.contains(&FakeCall::Close(sid)))
        .await;
    // Another one takes the only slot.
    let other = Uuid::now_v7();
    let id = c.frame("session.start", env.start_payload(other)).await;
    assert_eq!(reply_to(&mut c, &id).await["type"], "ack");
    // The side question's start, with another model, finds no slot.
    let mut start = env.start_payload(sid);
    start["mode"] = json!("resume");
    start["model"] = json!("haiku");
    start["no_wait"] = json!(true);
    let id = c.frame("session.start", start).await;
    assert_eq!(reply_to(&mut c, &id).await["type"], "ack");
    assert_eq!(models(&adapters), [Some("opus".to_string()), None]);
    // The slot frees; an input starts the agent with the settings of that start.
    c.frame("session.kill", json!({"session_id": other})).await;
    c.frame("session.input", input(sid, Uuid::now_v7(), "hi"))
        .await;
    adapters
        .wait_for("the input", |c| {
            c.iter()
                .any(|c| matches!(c, FakeCall::Input { session_id, .. } if *session_id == sid))
        })
        .await;
    assert_eq!(models(&adapters).last().unwrap().as_deref(), Some("haiku"));
    w.stop().await;
}

// SPEC 0.232, §5.3: a side question for an agent whose process ended starts it first, resuming,
// with no input.
#[tokio::test]
async fn a_side_question_starts_an_agent_that_is_not_running() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    start_session(&mut c, &env, sid).await;
    c.frame("session.kill", json!({"session_id": sid})).await;
    // Nothing runs in it: the process is let to exit by itself.
    adapters
        .wait_for("close", |c| c.contains(&FakeCall::Close(sid)))
        .await;
    let q = Uuid::now_v7();
    c.frame(
        "session.side_question",
        side_question(sid, q, "Still there?"),
    )
    .await;
    adapters
        .wait_for(
            "the question",
            |c| matches!(c.last(), Some(FakeCall::SideQuestion { event_id, .. }) if *event_id == q),
        )
        .await;
    let calls = adapters.calls();
    assert!(
        index(&calls, &FakeCall::Close(sid)) < index(&calls, &FakeCall::Resume(sid)),
        "{calls:?}"
    );
    assert!(!calls.iter().any(|c| matches!(c, FakeCall::Input { .. })));
    w.stop().await;
}

// SPEC 0.232, §17.3: the idle timeout does not unload an agent with a side question
// unanswered; it counts again once the answer is in.
#[tokio::test]
async fn idle_timeout_waits_for_a_side_question() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let mut cfg = env.config(&hub.url());
    cfg.idle_timeout = Some(Duration::from_millis(300));
    let w = start_worker_with(&env, cfg, &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    start_session(&mut c, &env, sid).await;
    let q = Uuid::now_v7();
    c.frame("session.side_question", side_question(sid, q, "Slow one"))
        .await;
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert_eq!(
        ends(&adapters.calls(), sid),
        0,
        "never idle while a side question waits"
    );
    adapters
        .emit(
            sid,
            AdapterEvent::SideAnswer {
                event_id: q,
                text: Some("Done.".into()),
                error: None,
            },
        )
        .await;
    adapters.wait_for("idle kill", |c| ends(c, sid) > 0).await;
    w.stop().await;
}

// SPEC 0.232, §5.3: a process that ends with a side question unanswered answers it with an
// error, so the block does not wait for ever.
#[tokio::test]
async fn a_side_question_the_process_leaves_unanswered_gets_an_error() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    start_session(&mut c, &env, sid).await;
    let q = Uuid::now_v7();
    c.frame("session.side_question", side_question(sid, q, "Slow one"))
        .await;
    c.frame("session.kill", json!({"session_id": sid})).await;
    // The process's end first empties the list above the input, which is transport only.
    let mut e = stored_event(&mut c).await;
    while e["payload"]["event"]["type"] == "subagents.live" {
        e = stored_event(&mut c).await;
    }
    assert_eq!(e["payload"]["event"]["type"], "side.answer");
    assert_eq!(
        e["payload"]["event"]["payload"],
        json!({"question": q, "error": "The agent's process ended before the answer"})
    );
    w.stop().await;
}

// idle_timeout (SPEC §17.3): a turn the runtime starts by itself (Claude Code: on the end of a
// background task) is not idleness, however long it is silent (an approval it waits for); the
// agent is stopped once that turn ends.
#[tokio::test]
async fn idle_timeout_waits_for_a_turn_the_runtime_starts_by_itself() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let mut cfg = env.config(&hub.url());
    cfg.idle_timeout = Some(Duration::from_millis(300));
    let w = start_worker_with(&env, cfg, &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    start_session(&mut c, &env, sid).await;
    adapters.emit(sid, AdapterEvent::BackgroundTasks(1)).await;
    // The task ends, the runtime runs its own turn on it and then says nothing.
    adapters.set_own_turn(true);
    adapters.emit(sid, AdapterEvent::BackgroundTasks(0)).await;
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert_eq!(
        ends(&adapters.calls(), sid),
        0,
        "never idle during the runtime's own turn"
    );
    adapters.set_own_turn(false);
    adapters.end_turn(sid).await;
    adapters.wait_for("idle kill", |c| ends(c, sid) > 0).await;
    w.stop().await;
}

// idle_timeout (SPEC §17.3): an agent that armed a wakeup for itself is not idle before it is
// due; once it fired or was stopped, the usual timeout counts.
#[tokio::test]
async fn idle_timeout_waits_for_an_armed_wakeup() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let mut cfg = env.config(&hub.url());
    cfg.idle_timeout = Some(Duration::from_millis(300));
    let w = start_worker_with(&env, cfg, &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    start_session(&mut c, &env, sid).await;
    let due = chrono::Utc::now() + chrono::Duration::seconds(60);
    adapters.emit(sid, AdapterEvent::Wakeup(Some(due))).await;
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert!(
        ends(&adapters.calls(), sid) == 0,
        "never idle before the wakeup is due"
    );
    adapters.emit(sid, AdapterEvent::Wakeup(None)).await;
    adapters.wait_for("idle kill", |c| ends(c, sid) > 0).await;
    w.stop().await;
}

// The row of a cron job of the agent with the next fire in `due_in_ms`.
fn cron_row(due_in_ms: Option<u64>) -> LiveSubagent {
    LiveSubagent {
        task_id: "cron-1".into(),
        description: "Every minute".into(),
        activity: None,
        total_tokens: None,
        tool_uses: None,
        duration_ms: 0,
        call_id: None,
        kind: Some(LiveKind::Cron),
        stoppable: false,
        due_in_ms,
        retry: None,
    }
}

// idle_timeout (SPEC §17.3): a cron job of the agent dies with the process, so the agent is not
// idle before its next fire; once the job is gone, the usual timeout counts.
#[tokio::test]
async fn idle_timeout_waits_for_a_cron_job() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let mut cfg = env.config(&hub.url());
    cfg.idle_timeout = Some(Duration::from_millis(300));
    let w = start_worker_with(&env, cfg, &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    start_session(&mut c, &env, sid).await;
    adapters
        .emit(
            sid,
            AdapterEvent::LiveSubagents(vec![cron_row(Some(60_000))]),
        )
        .await;
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert_eq!(
        ends(&adapters.calls(), sid),
        0,
        "never idle before the cron job fires"
    );
    adapters
        .emit(sid, AdapterEvent::LiveSubagents(vec![]))
        .await;
    adapters.wait_for("idle kill", |c| ends(c, sid) > 0).await;
    w.stop().await;
}

// The deadline is the latest of the times, not the nearest: a wakeup long past does not let the
// process go before the next fire of a cron job.
#[tokio::test]
async fn a_cron_job_due_later_than_a_stale_wakeup_holds() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let mut cfg = env.config(&hub.url());
    cfg.idle_timeout = Some(Duration::from_millis(300));
    let w = start_worker_with(&env, cfg, &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    start_session(&mut c, &env, sid).await;
    let past = chrono::Utc::now() - chrono::Duration::seconds(1);
    adapters.emit(sid, AdapterEvent::Wakeup(Some(past))).await;
    adapters
        .emit(
            sid,
            AdapterEvent::LiveSubagents(vec![cron_row(Some(60_000))]),
        )
        .await;
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert_eq!(
        ends(&adapters.calls(), sid),
        0,
        "the later cron fire holds the process"
    );
    w.stop().await;
}

// A cron job already due, or one whose next fire is unknown, holds nothing.
#[tokio::test]
async fn a_due_cron_job_does_not_hold() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let mut cfg = env.config(&hub.url());
    cfg.idle_timeout = Some(Duration::from_millis(300));
    let w = start_worker_with(&env, cfg, &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    start_session(&mut c, &env, sid).await;
    adapters
        .emit(sid, AdapterEvent::LiveSubagents(vec![cron_row(Some(0))]))
        .await;
    adapters.wait_for("idle kill", |c| ends(c, sid) > 0).await;
    w.stop().await;
}

// After `/clear` the session goes on in another transcript (SPEC §8.1): the hub hears of it, and
// the worker's next start of the agent resumes that one.
#[tokio::test]
async fn a_new_runtime_session_id_is_the_one_resumed() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let mut cfg = env.config(&hub.url());
    cfg.idle_timeout = Some(Duration::from_millis(300));
    let w = start_worker_with(&env, cfg, &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    start_session(&mut c, &env, sid).await;
    let cleared = Uuid::new_v4().to_string();
    adapters
        .emit(sid, AdapterEvent::RuntimeSessionId(cleared.clone()))
        .await;
    loop {
        let st = c.expect("session.state").await;
        if st["payload"]["runtime_session_id"] == cleared.as_str() {
            break;
        }
    }
    adapters.wait_for("idle kill", |c| ends(c, sid) > 0).await;
    let b = Uuid::now_v7();
    c.frame("session.input", input(sid, b, "B")).await;
    adapters
        .wait_for("resume", |c| {
            c.iter().filter(|c| **c == FakeCall::Resume(sid)).count() == 1
        })
        .await;
    let specs = adapters.start_specs();
    assert_eq!(
        specs.last().unwrap().runtime_session_id.as_deref(),
        Some(cleared.as_str())
    );
    w.stop().await;
}

// idle_timeout (SPEC §17.3): holders of other transcripts (Claude Code in VS Code or a terminal
// on the same machine) changing all the time do not keep an idle agent alive.
#[tokio::test]
async fn idle_timeout_ignores_holders_of_other_transcripts() {
    let env = Env::with_mirror();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let mut cfg = env.config(&hub.url());
    cfg.idle_timeout = Some(Duration::from_millis(500));
    let w = start_worker_with(&env, cfg, &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    start_session(&mut c, &env, sid).await;
    // A new holder every 100 ms (the mirror's poll here), each of another transcript: an entry
    // of Claude Code's registry `<config>/sessions` for a live process, this test's.
    let (projects, _) = env.mirror.clone().unwrap();
    let dir = projects.with_file_name("sessions");
    std::fs::create_dir_all(&dir).unwrap();
    let started = Instant::now();
    let mut n = 0;
    while ends(&adapters.calls(), sid) == 0 {
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "an idle agent must be stopped while holders of other transcripts change"
        );
        n += 1;
        let entry = json!({"pid": std::process::id(), "sessionId": Uuid::new_v4(),
            "cwd": env.workspace(), "entrypoint": "claude-vscode", "kind": "interactive",
            "status": "busy", "updatedAt": 1792779848554u64});
        std::fs::write(dir.join(format!("{n}.json")), entry.to_string()).unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    w.stop().await;
}

// idle_timeout (SPEC §17.3): the background tasks of a killed process go with it; the process
// resumed after it is stopped once idle.
#[tokio::test]
async fn idle_timeout_forgets_the_background_tasks_of_a_killed_process() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let mut cfg = env.config(&hub.url());
    cfg.idle_timeout = Some(Duration::from_millis(300));
    let w = start_worker_with(&env, cfg, &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    start_session(&mut c, &env, sid).await;
    // Events are handled in order: once the title is in `session.state`, so is the count.
    adapters.emit(sid, AdapterEvent::BackgroundTasks(1)).await;
    adapters
        .emit(sid, AdapterEvent::Title("Fix the build".into()))
        .await;
    state_where(&mut c, sid, |st| st["payload"]["title"] == "Fix the build").await;
    c.frame("session.kill", json!({"session_id": sid})).await;
    adapters
        .wait_for("kill", |c| c.contains(&FakeCall::Kill(sid)))
        .await;
    let e = Uuid::now_v7();
    c.frame("session.input", input(sid, e, "go")).await;
    adapters
        .wait_for("input", |c| c.contains(&input_call(sid, e)))
        .await;
    adapters.accept_input(sid, e).await;
    adapters.end_turn(sid).await;
    adapters
        .wait_for("idle kill of the resumed process", |c| ends(c, sid) == 2)
        .await;
    w.stop().await;
}

// `session.kill` closes a process with nothing running through its stdin (above) and kills
// one that works: a subagent, a background task, a turn the runtime started by itself.
#[tokio::test]
async fn session_kill_kills_a_process_that_works() {
    for case in ["subagent", "background task", "own turn"] {
        let env = Env::new();
        let adapters = FakeAdapters::new();
        let mut hub = FakeHub::start().await;
        let w = start_worker(&env, &hub.url(), &adapters);
        let sid = Uuid::now_v7();
        let mut c = hub.accept().await;
        c.handshake().await;
        start_session(&mut c, &env, sid).await;
        match case {
            "subagent" => {
                adapters.emit(sid, AdapterEvent::Subagents(1)).await;
                state_where(&mut c, sid, |st| st["payload"]["subagents"] == 1).await;
            }
            "background task" => {
                adapters.emit(sid, AdapterEvent::BackgroundTasks(1)).await;
                state_where(&mut c, sid, |st| st["payload"]["background_tasks"] == 1).await;
            }
            _ => adapters.set_own_turn(true),
        }
        c.frame("session.kill", json!({"session_id": sid})).await;
        let calls = adapters
            .wait_for("kill", |c| c.contains(&FakeCall::Kill(sid)))
            .await;
        assert!(!calls.contains(&FakeCall::Close(sid)), "{case}: {calls:?}");
        w.stop().await;
    }
}

// idle_timeout (SPEC §17.3): counts that come after the process was stopped (lines of a killed
// process read late) are dropped: no `subagents` in `session.state`, and the process resumed
// later is stopped once idle.
#[tokio::test]
async fn counts_after_the_process_stopped_are_dropped() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let mut cfg = env.config(&hub.url());
    cfg.idle_timeout = Some(Duration::from_millis(300));
    let w = start_worker_with(&env, cfg, &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    start_session(&mut c, &env, sid).await;
    c.frame("session.kill", json!({"session_id": sid})).await;
    adapters
        .wait_for("close of a quiet agent", |c| {
            c.contains(&FakeCall::Close(sid))
        })
        .await;
    adapters.emit(sid, AdapterEvent::BackgroundTasks(1)).await;
    adapters.emit(sid, AdapterEvent::Subagents(2)).await;
    adapters
        .emit(sid, AdapterEvent::Title("after".into()))
        .await;
    let st = state_where(&mut c, sid, |st| st["payload"]["title"] == "after").await;
    assert!(st["payload"].get("subagents").is_none(), "{st}");
    let e = Uuid::now_v7();
    c.frame("session.input", input(sid, e, "go")).await;
    adapters
        .wait_for("input", |c| c.contains(&input_call(sid, e)))
        .await;
    adapters.accept_input(sid, e).await;
    adapters.end_turn(sid).await;
    adapters
        .wait_for("idle kill of the resumed process", |c| ends(c, sid) == 2)
        .await;
    w.stop().await;
}

// idle_timeout (SPEC §17.3): the worker's reconnects to the hub do not keep an idle agent alive.
#[tokio::test]
async fn idle_timeout_ignores_reconnects() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let mut cfg = env.config(&hub.url());
    cfg.idle_timeout = Some(Duration::from_millis(500));
    let w = start_worker_with(&env, cfg, &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    start_session(&mut c, &env, sid).await;
    let started = Instant::now();
    while ends(&adapters.calls(), sid) == 0 {
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "an idle agent must be stopped while the worker reconnects"
        );
        c.close().await;
        c = hub.accept().await;
        c.handshake().await;
    }
    w.stop().await;
}

/// A `session.state` of `sid` whose `permission_mode` is `mode`, skipped or next.
async fn state_with_mode(c: &mut HubConn, sid: Uuid, mode: &str) -> Value {
    let hit = |st: &Value| {
        st["type"] == "session.state"
            && st["payload"]["session_id"] == json!(sid)
            && st["payload"]["permission_mode"] == mode
    };
    if let Some(i) = c.skipped.iter().position(hit) {
        return c.skipped.remove(i);
    }
    loop {
        let st = c.expect("session.state").await;
        if hit(&st) {
            return st;
        }
    }
}

// T38: the mode of `session.start` reaches the adapter's start; `session.permission_mode`
// switches the running agent and the next start; the mode the runtime confirms goes in every
// `session.state`.
#[tokio::test]
async fn permission_mode_is_started_switched_and_reported() {
    use hqc_proto::frame::PermissionMode::{Ask, Auto};
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    let mut start = env.start_payload(sid);
    start["permission_mode"] = json!("auto");
    c.frame("session.start", start).await;
    c.expect("ack").await;
    state_with_mode(&mut c, sid, "auto").await;
    assert_eq!(adapters.start_modes(), [(sid, Auto)]);

    // A running agent switches at once; the runtime's confirmation is what is reported.
    let id = c
        .frame(
            "session.permission_mode",
            json!({"session_id": sid, "permission_mode": "ask"}),
        )
        .await;
    let ack = c.expect("ack").await;
    assert_eq!(ack["id"], id.as_str());
    adapters
        .wait_for("switch", |c| {
            c.contains(&FakeCall::PermissionMode(sid, Ask))
        })
        .await;
    adapters.emit(sid, AdapterEvent::PermissionMode(Ask)).await;
    state_with_mode(&mut c, sid, "ask").await;

    // The next process starts in the switched mode, and the mode stays in `session.state`.
    c.frame("session.kill", json!({"session_id": sid})).await;
    loop {
        let st = c.expect("session.state").await;
        if st["payload"]["process_state"] == "stopped" {
            assert_eq!(st["payload"]["permission_mode"], "ask");
            break;
        }
    }
    let e = Uuid::now_v7();
    c.frame("session.input", input(sid, e, "go")).await;
    adapters
        .wait_for("input", |c| {
            c.contains(&FakeCall::Input {
                session_id: sid,
                event_id: e,
            })
        })
        .await;
    assert_eq!(adapters.start_modes(), [(sid, Auto), (sid, Ask)]);

    // An unknown session: nothing to switch, the next `session.start` carries the mode.
    let other = Uuid::now_v7();
    let id = c
        .frame(
            "session.permission_mode",
            json!({"session_id": other, "permission_mode": "auto"}),
        )
        .await;
    loop {
        let ack = c.expect("ack").await;
        if ack["id"] == id.as_str() {
            assert_eq!(ack["payload"], json!({}));
            break;
        }
    }
    w.stop().await;
}

// T38: with `[permissions] allow_auto = false` the worker runs `ask` whatever the hub asks
// for, at the start and on a switch, and reports `ask`.
#[tokio::test]
async fn allow_auto_false_runs_ask() {
    use hqc_proto::frame::PermissionMode::Ask;
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let cfg = hqc_worker::config::Config::parse(&format!(
        "{}[permissions]\nallow_auto = false\n",
        env.config_toml(&hub.url())
    ))
    .unwrap();
    let w = start_worker_with(&env, cfg, &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    let mut start = env.start_payload(sid);
    start["permission_mode"] = json!("auto");
    c.frame("session.start", start).await;
    c.expect("ack").await;
    state_with_mode(&mut c, sid, "ask").await;
    assert_eq!(adapters.start_modes(), [(sid, Ask)]);
    c.frame(
        "session.permission_mode",
        json!({"session_id": sid, "permission_mode": "auto"}),
    )
    .await;
    c.expect("ack").await;
    assert!(
        !adapters
            .calls()
            .iter()
            .any(|c| matches!(c, FakeCall::PermissionMode(..))),
        "no switch to auto"
    );
    w.stop().await;
}

// #194, SPEC 0.246: Auto's safety check does not pass through a model provider, so a session on
// one runs Ask where Auto is asked, at the start and on a switch; Allow all stays.
#[tokio::test]
async fn auto_on_a_provider_runs_ask() {
    use hqc_proto::frame::PermissionMode::{AllowAll, Ask};
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let cfg = hqc_worker::config::Config::parse(&format!(
        "{}[permissions]\nallow_all = true\n\
         [providers.qwen]\nbase_url = \"http://192.168.1.229:8082\"\n",
        env.config_toml(&hub.url())
    ))
    .unwrap();
    let w = start_worker_with(&env, cfg, &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    let mut start = env.start_payload(sid);
    start["permission_mode"] = json!("auto");
    start["provider"] =
        json!({"name": "qwen", "base_url": "http://192.168.1.229:8082", "model": "qwen"});
    c.frame("session.start", start).await;
    c.expect("ack").await;
    state_with_mode(&mut c, sid, "ask").await;
    assert_eq!(adapters.start_modes(), [(sid, Ask)]);
    c.frame(
        "session.permission_mode",
        json!({"session_id": sid, "permission_mode": "auto"}),
    )
    .await;
    c.expect("ack").await;
    c.frame(
        "session.permission_mode",
        json!({"session_id": sid, "permission_mode": "allow_all"}),
    )
    .await;
    c.expect("ack").await;
    adapters
        .wait_for("switch", |c| {
            c.contains(&FakeCall::PermissionMode(sid, AllowAll))
        })
        .await;
    assert!(
        !adapters.calls().iter().any(|c| matches!(
            c,
            FakeCall::PermissionMode(_, hqc_proto::frame::PermissionMode::Auto)
        )),
        "no switch to auto"
    );
    w.stop().await;
}

// SPEC 0.129: Allow all needs `[permissions] allow_all`, off by default: without it a session
// the hub asks to run in it runs in the highest mode the worker allows — Auto, or Ask with
// `allow_auto = false` — at the start and on a switch, and reports that mode.
#[tokio::test]
async fn allow_all_needs_its_own_setting() {
    use hqc_proto::frame::PermissionMode::{AllowAll, Ask, Auto};
    for (extra, want, reported) in [
        ("", Auto, "auto"),
        ("[permissions]\nallow_auto = false\n", Ask, "ask"),
    ] {
        let env = Env::new();
        let adapters = FakeAdapters::new();
        let mut hub = FakeHub::start().await;
        let cfg =
            hqc_worker::config::Config::parse(&format!("{}{extra}", env.config_toml(&hub.url())))
                .unwrap();
        let w = start_worker_with(&env, cfg, &adapters);
        let sid = Uuid::now_v7();
        let mut c = hub.accept().await;
        c.handshake().await;
        let mut start = env.start_payload(sid);
        start["permission_mode"] = json!("allow_all");
        c.frame("session.start", start).await;
        c.expect("ack").await;
        state_with_mode(&mut c, sid, reported).await;
        assert_eq!(adapters.start_modes(), [(sid, want)], "{extra:?}");
        c.frame(
            "session.permission_mode",
            json!({"session_id": sid, "permission_mode": "allow_all"}),
        )
        .await;
        c.expect("ack").await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(
            !adapters
                .calls()
                .iter()
                .any(|c| matches!(c, FakeCall::PermissionMode(_, AllowAll))),
            "{extra:?}: no switch to allow_all"
        );
        w.stop().await;
    }
}

/// A worker whose owner allowed Allow all (`[permissions] allow_all = true`, SPEC 0.129).
fn allow_all_worker(env: &Env, hub_url: &str, adapters: &FakeAdapters) -> RunningWorker {
    let cfg = hqc_worker::config::Config::parse(&format!(
        "{}[permissions]\nallow_all = true\n",
        env.config_toml(hub_url)
    ))
    .unwrap();
    start_worker_with(env, cfg, adapters)
}

/// An input with `permission_cap` (T39).
fn capped_input(sid: Uuid, eid: Uuid, cap: &str) -> Value {
    let mut v = input(sid, eid, "from another session");
    v["permission_cap"] = json!(cap);
    v
}

/// The next `session.state` of `sid` that `pred` accepts.
async fn state_where(c: &mut HubConn, sid: Uuid, pred: impl Fn(&Value) -> bool) -> Value {
    let hit = |st: &Value| {
        st["type"] == "session.state" && st["payload"]["session_id"] == json!(sid) && pred(st)
    };
    if let Some(i) = c.skipped.iter().position(hit) {
        return c.skipped.remove(i);
    }
    loop {
        let st = c.expect("session.state").await;
        if hit(&st) {
            return st;
        }
    }
}

/// A started session in `mode`, its first `session.state` read.
async fn started_in(c: &mut HubConn, env: &Env, sid: Uuid, mode: &str) {
    let mut start = env.start_payload(sid);
    start["permission_mode"] = json!(mode);
    c.frame("session.start", start).await;
    c.expect("ack").await;
    state_with_mode(c, sid, mode).await;
}

fn index(calls: &[FakeCall], call: &FakeCall) -> usize {
    calls
        .iter()
        .position(|c| c == call)
        .unwrap_or_else(|| panic!("no {call:?} in {calls:?}"))
}

fn switches(calls: &[FakeCall]) -> Vec<PermissionMode> {
    calls
        .iter()
        .filter_map(|c| match c {
            FakeCall::PermissionMode(_, m) => Some(*m),
            _ => None,
        })
        .collect()
}

use hqc_proto::frame::PermissionMode;

// T39: a capped input in an auto session waits for the runtime's `ask`, runs in it, and the
// session's own mode comes back before the user's input queued after it.
#[tokio::test]
async fn a_capped_turn_runs_in_ask_and_the_mode_comes_back() {
    use PermissionMode::{Ask, Auto};
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    started_in(&mut c, &env, sid, "auto").await;

    let (e1, e2) = (Uuid::now_v7(), Uuid::now_v7());
    c.frame("session.input", capped_input(sid, e1, "ask")).await;
    adapters
        .wait_for("switch down", |c| {
            c.contains(&FakeCall::PermissionMode(sid, Ask))
        })
        .await;
    // The user's input queues meanwhile; nothing reaches the runtime before it confirms.
    c.frame("session.input", input(sid, e2, "mine")).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(
        !adapters
            .calls()
            .iter()
            .any(|c| matches!(c, FakeCall::Input { .. })),
        "{:?}",
        adapters.calls()
    );
    adapters.emit(sid, AdapterEvent::PermissionMode(Ask)).await;
    let first = FakeCall::Input {
        session_id: sid,
        event_id: e1,
    };
    adapters
        .wait_for("capped input", |c| c.contains(&first))
        .await;
    let st = state_where(&mut c, sid, |st| st["payload"]["capped_input"] == json!(e1)).await;
    assert_eq!(st["payload"]["permission_mode"], "ask");
    adapters.accept_input(sid, e1).await;
    adapters.end_turn(sid).await;

    // Back to auto first, then the user's input.
    let second = FakeCall::Input {
        session_id: sid,
        event_id: e2,
    };
    let calls = adapters
        .wait_for("the user's input", |c| c.contains(&second))
        .await;
    assert_eq!(switches(&calls), [Ask, Auto]);
    assert!(index(&calls, &FakeCall::PermissionMode(sid, Auto)) < index(&calls, &second));
    adapters.emit(sid, AdapterEvent::PermissionMode(Auto)).await;
    let st = state_with_mode(&mut c, sid, "auto").await;
    assert!(st["payload"].get("capped_input").is_none(), "{st}");
    w.stop().await;
}

// T39: a switch the user asks for during a capped turn waits for its end; meanwhile the
// session reports the cap that holds it down.
#[tokio::test]
async fn a_switch_during_a_capped_turn_waits_for_its_end() {
    use PermissionMode::Auto;
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    started_in(&mut c, &env, sid, "ask").await;

    // In ask already: the capped input goes at once, no switch.
    let e1 = Uuid::now_v7();
    c.frame("session.input", capped_input(sid, e1, "ask")).await;
    adapters
        .wait_for("capped input", |c| {
            c.contains(&FakeCall::Input {
                session_id: sid,
                event_id: e1,
            })
        })
        .await;
    adapters.accept_input(sid, e1).await;
    let id = c
        .frame(
            "session.permission_mode",
            json!({"session_id": sid, "permission_mode": "auto"}),
        )
        .await;
    loop {
        let ack = c.expect("ack").await;
        if ack["id"] == id.as_str() {
            break;
        }
    }
    let st = state_where(&mut c, sid, |st| st["payload"]["capped_input"] == json!(e1)).await;
    assert_eq!(st["payload"]["permission_mode"], "ask");
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(switches(&adapters.calls()), [], "not raised mid-turn");

    adapters.end_turn(sid).await;
    let calls = adapters
        .wait_for("the user's mode", |c| {
            c.contains(&FakeCall::PermissionMode(sid, Auto))
        })
        .await;
    assert_eq!(switches(&calls), [Auto]);
    w.stop().await;
}

// T39: the cap only lowers: `auto` on an input changes nothing, in an ask session or an auto
// one, and the worker's `allow_auto` is not touched by it.
#[tokio::test]
async fn the_cap_never_raises() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let mut c = hub.accept().await;
    c.handshake().await;
    for mode in ["ask", "auto"] {
        let sid = Uuid::now_v7();
        started_in(&mut c, &env, sid, mode).await;
        let e = Uuid::now_v7();
        c.frame("session.input", capped_input(sid, e, "auto")).await;
        adapters
            .wait_for("input", |c| {
                c.contains(&FakeCall::Input {
                    session_id: sid,
                    event_id: e,
                })
            })
            .await;
        adapters.accept_input(sid, e).await;
        adapters.end_turn(sid).await;
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(switches(&adapters.calls()), []);
    w.stop().await;
}

// SPEC 0.129: an `auto` cap holds an Allow all session down to Auto: the runtime is switched
// to Auto and confirms it before the input, the session reports the cap meanwhile, a switch the
// user asks for goes no higher than Auto until the turn ends, and Allow all comes back after
// it. A stopped agent starts in Auto for such an input. On a worker that allows Allow all.
#[tokio::test]
async fn an_auto_cap_holds_allow_all_down_to_auto() {
    use PermissionMode::{AllowAll, Ask, Auto};
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let w = allow_all_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    started_in(&mut c, &env, sid, "allow_all").await;
    assert_eq!(adapters.start_modes(), [(sid, AllowAll)]);

    let e1 = Uuid::now_v7();
    c.frame("session.input", capped_input(sid, e1, "auto"))
        .await;
    adapters
        .wait_for("switch down", |c| {
            c.contains(&FakeCall::PermissionMode(sid, Auto))
        })
        .await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let first = FakeCall::Input {
        session_id: sid,
        event_id: e1,
    };
    assert!(
        !adapters.calls().contains(&first),
        "before the runtime confirms Auto"
    );
    adapters.emit(sid, AdapterEvent::PermissionMode(Auto)).await;
    adapters
        .wait_for("capped input", |c| c.contains(&first))
        .await;
    let st = state_where(&mut c, sid, |st| st["payload"]["capped_input"] == json!(e1)).await;
    assert_eq!(st["payload"]["permission_mode"], "auto");
    adapters.accept_input(sid, e1).await;

    // A switch to Ask mid-turn goes at once; back to Allow all goes no higher than Auto.
    for mode in ["ask", "allow_all"] {
        let id = c
            .frame(
                "session.permission_mode",
                json!({"session_id": sid, "permission_mode": mode}),
            )
            .await;
        loop {
            let ack = c.expect("ack").await;
            if ack["id"] == id.as_str() {
                break;
            }
        }
    }
    adapters
        .wait_for("switches mid-turn", |c| switches(c).len() == 3)
        .await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(switches(&adapters.calls()), [Auto, Ask, Auto]);

    adapters.end_turn(sid).await;
    adapters
        .wait_for("own mode back", |c| {
            c.contains(&FakeCall::PermissionMode(sid, AllowAll))
        })
        .await;
    assert_eq!(switches(&adapters.calls()), [Auto, Ask, Auto, AllowAll]);

    // Stopped: the next process starts in Auto for an `auto`-capped input, and an `ask` cap
    // starts it in Ask.
    for (cap, want) in [("auto", Auto), ("ask", Ask)] {
        c.frame("session.kill", json!({"session_id": sid})).await;
        state_where(&mut c, sid, |st| {
            st["payload"]["process_state"] == "stopped"
        })
        .await;
        let e = Uuid::now_v7();
        c.frame("session.input", capped_input(sid, e, cap)).await;
        adapters
            .wait_for("input", |c| {
                c.contains(&FakeCall::Input {
                    session_id: sid,
                    event_id: e,
                })
            })
            .await;
        assert_eq!(adapters.start_modes().last(), Some(&(sid, want)), "{cap}");
        adapters.accept_input(sid, e).await;
        adapters.end_turn(sid).await;
    }
    w.stop().await;
}

// SPEC 0.129: an `allow_all` cap (a chain of Allow all sessions) holds nothing down, on a
// worker that allows Allow all.
#[tokio::test]
async fn an_allow_all_cap_changes_nothing() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let w = allow_all_worker(&env, &hub.url(), &adapters);
    let mut c = hub.accept().await;
    c.handshake().await;
    for mode in ["ask", "auto", "allow_all"] {
        let sid = Uuid::now_v7();
        started_in(&mut c, &env, sid, mode).await;
        let e = Uuid::now_v7();
        c.frame("session.input", capped_input(sid, e, "allow_all"))
            .await;
        adapters
            .wait_for("input", |c| {
                c.contains(&FakeCall::Input {
                    session_id: sid,
                    event_id: e,
                })
            })
            .await;
        adapters.accept_input(sid, e).await;
        adapters.end_turn(sid).await;
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(switches(&adapters.calls()), []);
    w.stop().await;
}

// SPEC 0.129: an Auto session whose runtime lowered itself (`plan` reads as Ask) takes an
// input capped to Auto at once: nothing is asked of the runtime, so nothing would confirm it,
// and waiting would end in a restart after MODE_SWITCH_TIMEOUT.
#[tokio::test]
async fn a_runtime_below_the_cap_takes_the_capped_input_at_once() {
    use PermissionMode::{Ask, Auto};
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    started_in(&mut c, &env, sid, "auto").await;
    adapters.emit(sid, AdapterEvent::PermissionMode(Ask)).await;
    state_with_mode(&mut c, sid, "ask").await;

    let e = Uuid::now_v7();
    c.frame("session.input", capped_input(sid, e, "auto")).await;
    let calls = adapters
        .wait_for("capped input", |c| {
            c.contains(&FakeCall::Input {
                session_id: sid,
                event_id: e,
            })
        })
        .await;
    assert_eq!(switches(&calls), []);
    assert!(ends(&calls, sid) == 0, "{calls:?}");
    assert_eq!(adapters.start_modes(), [(sid, Auto)]);
    adapters.accept_input(sid, e).await;
    adapters.end_turn(sid).await;
    w.stop().await;
}

// T39: a runtime that cannot switch is restarted in ask for the capped input; a process
// started again later starts in the session's own mode.
#[tokio::test]
async fn a_runtime_that_cannot_switch_is_restarted_in_ask() {
    use PermissionMode::{Ask, Auto};
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    started_in(&mut c, &env, sid, "auto").await;
    adapters.set_refuse_modes(true);

    let e1 = Uuid::now_v7();
    c.frame("session.input", capped_input(sid, e1, "ask")).await;
    let first = FakeCall::Input {
        session_id: sid,
        event_id: e1,
    };
    let calls = adapters
        .wait_for("capped input", |c| c.contains(&first))
        .await;
    assert!(index(&calls, &FakeCall::Kill(sid)) < index(&calls, &FakeCall::Resume(sid)));
    assert_eq!(adapters.start_modes(), [(sid, Auto), (sid, Ask)]);
    adapters.accept_input(sid, e1).await;
    adapters.end_turn(sid).await;

    // The process lost later starts in the session's mode for an input without a cap.
    c.frame("session.kill", json!({"session_id": sid})).await;
    adapters.wait_for("kill", |c| ends(c, sid) == 2).await;
    let e2 = Uuid::now_v7();
    c.frame("session.input", input(sid, e2, "mine")).await;
    adapters
        .wait_for("input", |c| {
            c.contains(&FakeCall::Input {
                session_id: sid,
                event_id: e2,
            })
        })
        .await;
    assert_eq!(
        adapters.start_modes(),
        [(sid, Auto), (sid, Ask), (sid, Auto)]
    );
    w.stop().await;
}

// Security re-review of iteration 10: a runtime that reports a mode above the cap of the capped
// turn that runs (it switched itself) is stopped and started again in the capped mode; an input
// it took already is not run again (it is in the conversation, and the hub has its ack).
#[tokio::test]
async fn a_raise_above_the_cap_stops_the_turn_without_running_it_again() {
    use PermissionMode::{AllowAll, Ask, Auto};
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    started_in(&mut c, &env, sid, "auto").await;
    let e1 = Uuid::now_v7();
    c.frame("session.input", capped_input(sid, e1, "ask")).await;
    adapters
        .wait_for("switch down", |c| {
            c.contains(&FakeCall::PermissionMode(sid, Ask))
        })
        .await;
    adapters.emit(sid, AdapterEvent::PermissionMode(Ask)).await;
    let first = FakeCall::Input {
        session_id: sid,
        event_id: e1,
    };
    adapters
        .wait_for("capped input", |c| c.contains(&first))
        .await;
    adapters.accept_input(sid, e1).await;
    // The agent moves itself to a mode hqc does not know (reported as Allow all).
    adapters
        .emit(sid, AdapterEvent::PermissionMode(AllowAll))
        .await;
    let calls = adapters
        .wait_for("restarted", |c| c.contains(&FakeCall::Resume(sid)))
        .await;
    assert!(index(&calls, &FakeCall::Kill(sid)) < index(&calls, &FakeCall::Resume(sid)));
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        adapters.calls().iter().filter(|x| **x == first).count(),
        1,
        "taken once"
    );
    assert_eq!(adapters.start_modes()[0], (sid, Auto));
    w.stop().await;
}

// Security re-review of iteration 10: an agent that keeps raising itself before it takes the
// capped input does not loop: the input goes back by `requeue`, whose bound fails it.
#[tokio::test]
async fn a_raise_before_the_input_was_taken_stops_at_the_requeue_bound() {
    use PermissionMode::{AllowAll, Ask};
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    started_in(&mut c, &env, sid, "auto").await;
    let e1 = Uuid::now_v7();
    c.frame("session.input", capped_input(sid, e1, "ask")).await;
    adapters
        .wait_for("switch down", |c| {
            c.contains(&FakeCall::PermissionMode(sid, Ask))
        })
        .await;
    adapters.emit(sid, AdapterEvent::PermissionMode(Ask)).await;
    let input_call = FakeCall::Input {
        session_id: sid,
        event_id: e1,
    };
    let mut handed = 0;
    for _ in 0..6 {
        let n = handed + 1;
        let got = tokio::time::timeout(
            Duration::from_secs(2),
            adapters.wait_for("handed", |c| {
                c.iter().filter(|x| **x == input_call).count() >= n
            }),
        )
        .await;
        if got.is_err() {
            break;
        }
        handed = n;
        // Raised before it took the input.
        adapters
            .emit(sid, AdapterEvent::PermissionMode(AllowAll))
            .await;
    }
    assert!((1..=3).contains(&handed), "handed {handed} times");
    w.stop().await;
}

// Security re-review of iteration 10: the owner's switch down that the running process refuses
// (an ACP agent started with its Allow all flag) restarts it in that mode, so later turns do not
// run higher than the session's mode.
#[tokio::test]
async fn a_refused_switch_down_restarts_the_idle_agent() {
    use PermissionMode::{Ask, Auto};
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    started_in(&mut c, &env, sid, "auto").await;
    adapters.set_refuse_modes(true);
    c.frame(
        "session.permission_mode",
        json!({"session_id": sid, "permission_mode": "ask"}),
    )
    .await;
    adapters
        .wait_for("restarted", |_| adapters.start_modes().len() == 2)
        .await;
    assert_eq!(adapters.start_modes(), [(sid, Auto), (sid, Ask)]);
    let calls = adapters.calls();
    assert!(
        index(&calls, &FakeCall::PermissionMode(sid, Ask)) < index(&calls, &FakeCall::Kill(sid))
    );
    w.stop().await;
}

// T39: a stopped agent starts in ask for a capped input (no switch needed); a turn lost with
// its process leaves nothing behind: the next input starts the process in the session's mode.
#[tokio::test]
async fn a_stopped_agent_starts_in_ask_for_a_capped_input() {
    use PermissionMode::{Ask, Auto};
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    started_in(&mut c, &env, sid, "auto").await;
    c.frame("session.kill", json!({"session_id": sid})).await;
    adapters.wait_for("kill", |c| ends(c, sid) > 0).await;

    let e1 = Uuid::now_v7();
    c.frame("session.input", capped_input(sid, e1, "ask")).await;
    adapters
        .wait_for("capped input", |c| {
            c.contains(&FakeCall::Input {
                session_id: sid,
                event_id: e1,
            })
        })
        .await;
    assert_eq!(adapters.start_modes(), [(sid, Auto), (sid, Ask)]);
    assert_eq!(switches(&adapters.calls()), []);
    state_where(&mut c, sid, |st| st["payload"]["capped_input"] == json!(e1)).await;
    adapters.accept_input(sid, e1).await;

    // The process dies mid-turn.
    adapters
        .emit(sid, AdapterEvent::Exited { error: None })
        .await;
    let st = state_where(&mut c, sid, |st| {
        st["payload"]["process_state"] == "stopped"
    })
    .await;
    assert!(st["payload"].get("capped_input").is_none(), "{st}");
    let e2 = Uuid::now_v7();
    c.frame("session.input", input(sid, e2, "mine")).await;
    adapters
        .wait_for("input", |c| {
            c.contains(&FakeCall::Input {
                session_id: sid,
                event_id: e2,
            })
        })
        .await;
    assert_eq!(
        adapters.start_modes(),
        [(sid, Auto), (sid, Ask), (sid, Auto)]
    );
    w.stop().await;
}

// SPEC §8.2: an input whose agent process is gone (its connection ended) is not failed: it
// waits for the process's exit, and the agent started again gets it.
#[tokio::test]
async fn an_input_for_a_gone_process_goes_to_the_restarted_agent() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    started_in(&mut c, &env, sid, "ask").await;
    adapters.set_gone_inputs(1);
    let e1 = Uuid::now_v7();
    c.frame("session.input", input(sid, e1, "hello")).await;
    state_where(&mut c, sid, |st| {
        st["payload"]["process_state"] == "stopping"
    })
    .await;
    assert!(!adapters
        .calls()
        .iter()
        .any(|c| matches!(c, FakeCall::Input { .. })));
    adapters
        .emit(sid, AdapterEvent::Exited { error: None })
        .await;
    let calls = adapters
        .wait_for("input after the restart", |c| {
            c.contains(&FakeCall::Input {
                session_id: sid,
                event_id: e1,
            })
        })
        .await;
    assert_eq!(adapters.start_specs().len(), 2);
    assert!(
        index(&calls, &FakeCall::Resume(sid))
            < index(
                &calls,
                &FakeCall::Input {
                    session_id: sid,
                    event_id: e1
                }
            )
    );
    w.stop().await;
}

// T43: `hello` reports the environments and bindings without the values of `env`; the worker
// resolves a session's environment itself (an `environment` an older hub still sends is
// ignored), and `permissions.inspect` shows the environment's rules under their own source.
#[tokio::test]
async fn environments_in_hello_and_inspect() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let ws = env.workspace().display().to_string();
    let config = hqc_worker::config::Config::parse(&format!(
        "{}[environments.infra]\nenv = {{ GITHUB_TOKEN = \"ghp_t43_secret\" }}\n\
         [environments.infra.permissions]\nunblock = [\"Bash(ssh:*)\"]\n\
         allow = [\"Bash(ssh debian@192.168.1.20:*)\"]\n\
         [[env_bindings]]\npath = {ws:?}\nenvironment = \"infra\"\n\
         [providers.zai]\nbase_url = \"https://api.z.ai/api/anthropic\"\napi_key = \"sk-zai-secret\"\n",
        env.config_toml(&hub.url())
    ))
    .unwrap();
    let w = start_worker_with(&env, config, &adapters);
    let mut c = hub.accept().await;
    let hello = c.handshake().await;
    let p = &hello["payload"];
    assert_eq!(
        p["environments"],
        json!([{"name": "infra", "permissions": {
            "unblock": ["Bash(ssh:*)"], "allow": ["Bash(ssh debian@192.168.1.20:*)"]}}])
    );
    assert_eq!(
        p["env_bindings"],
        json!([{"path": ws, "environment": "infra"}])
    );
    assert!(!hello.to_string().contains("ghp_t43_secret"));
    assert!(!hello.to_string().contains("GITHUB_TOKEN"));
    // SPEC 0.144: a provider by name only.
    assert_eq!(p["providers"], json!(["zai"]));
    assert!(!hello.to_string().contains("sk-zai-secret"));
    assert!(!hello.to_string().contains("api.z.ai"));

    let mut start = env.start_payload(Uuid::now_v7());
    start["environment"] = json!("default");
    c.frame("session.start", start).await;
    c.expect("ack").await;
    c.frame(
        "permissions.inspect",
        json!({"request_id": "i-1", "path": ws, "command": "ssh debian@192.168.1.20 true"}),
    )
    .await;
    let p = c.expect("result").await["payload"].clone();
    assert_eq!(
        p["sources"][1]["source"],
        "worker.toml [environments.infra]"
    );
    assert_eq!(p["check"]["verdict"], "allow");
    assert_eq!(p["check"]["source"], "worker.toml [environments.infra]");
    assert!(!p.to_string().contains("ghp_t43_secret"));
    w.stop().await;
}

// T48: hqc's rules of a folder come with `session.start` and `workspace.rules`;
// `permissions.inspect` shows them with the files' rules and checks a command, only for a
// workspace the worker knows inside allowed_roots.
#[tokio::test]
async fn folder_rules_and_inspect() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let mut c = hub.accept().await;
    c.handshake().await;
    let ws = env.workspace().display().to_string();

    // Not known yet: refused, though inside allowed_roots.
    let id = c
        .frame(
            "permissions.inspect",
            json!({"request_id": "i-1", "path": ws}),
        )
        .await;
    let r = c.expect("error").await;
    assert_eq!(
        (r["id"].as_str(), r["payload"]["code"].as_str()),
        (Some(id.as_str()), Some("invalid_frame"))
    );

    let sid = Uuid::now_v7();
    let mut start = env.start_payload(sid);
    start["allow_rules"] = json!(["Bash(python3 *)"]);
    c.frame("session.start", start).await;
    c.expect("ack").await;
    c.frame(
        "permissions.inspect",
        json!({"request_id": "i-2", "path": ws, "command": "python3 a.py && sudo ls"}),
    )
    .await;
    let r = c.expect("result").await;
    let p = &r["payload"];
    assert_eq!(p["request_id"], "i-2");
    assert_eq!(p["hqc"], json!(["Bash(python3 *)"]));
    assert_eq!(p["sources"][0]["source"], "worker.toml");
    assert_eq!(p["sources"][2]["source"], ".claude/settings.local.json");
    assert_eq!(p["check"]["verdict"], "deny");
    assert_eq!(p["check"]["rule"], "Bash(sudo:*)");

    // A change of the list: acked, and what the worker holds from now on.
    let id = c
        .frame(
            "workspace.rules",
            json!({"workspace_path": format!("{ws}/sub/.."), "allow_rules": ["Bash(git fetch:*)", "Bash", "Edit"]}),
        )
        .await;
    let a = c.expect("ack").await;
    assert_eq!(a["id"], id.as_str());
    c.frame(
        "permissions.inspect",
        json!({"request_id": "i-3", "path": ws, "command": "git -C sub fetch"}),
    )
    .await;
    let p = c.expect("result").await["payload"].clone();
    assert_eq!(
        p["hqc"],
        json!(["Bash(git fetch:*)", "Edit"]),
        "invalid rules dropped"
    );
    assert_eq!(p["check"]["verdict"], "allow");
    assert_eq!(p["check"]["source"], "hqc");

    // Outside allowed_roots: neither rules nor inspection.
    let outside = tempfile::tempdir().unwrap();
    let outside = outside.path().display().to_string();
    c.frame(
        "workspace.rules",
        json!({"workspace_path": outside, "allow_rules": []}),
    )
    .await;
    assert_eq!(c.expect("error").await["payload"]["code"], "invalid_frame");
    c.frame(
        "permissions.inspect",
        json!({"request_id": "i-4", "path": outside}),
    )
    .await;
    assert_eq!(c.expect("error").await["payload"]["code"], "invalid_frame");
    w.stop().await;
}

// T14: the hub asks the worker about folders (SPEC §5.3): `fs.stat` before a workspace is
// added, `fs.list_dirs` for the folder picker; answers stay inside allowed_roots.
#[tokio::test]
async fn fs_requests_answer_inside_allowed_roots() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let mut c = hub.accept().await;
    c.handshake().await;
    let root = env.root().display().to_string();
    let ws = env.workspace().display().to_string();

    let path = format!("{root}/ws/sub/..");
    let id = c
        .frame("fs.stat", json!({"request_id": "rq-1", "path": path}))
        .await;
    let r = c.expect("result").await;
    assert_eq!(r["id"], id.as_str());
    assert_eq!(
        r["payload"],
        json!({"request_id": "rq-1", "exists": true, "is_dir": true, "canonical": ws,
               "inside_allowed_roots": true, "environment": "default"})
    );
    let outside = tempfile::tempdir().unwrap();
    let outside = outside.path().display().to_string();
    c.frame("fs.stat", json!({"request_id": "rq-2", "path": outside}))
        .await;
    let r = c.expect("result").await;
    assert_eq!(r["payload"]["inside_allowed_roots"], false);
    assert_eq!(r["payload"]["exists"], false, "nothing about paths outside");

    c.frame("fs.list_dirs", json!({"request_id": "rq-3", "path": null}))
        .await;
    let r = c.expect("result").await;
    assert_eq!(
        r["payload"]["entries"],
        json!([{"name": "root", "path": root}])
    );
    c.frame("fs.list_dirs", json!({"request_id": "rq-4", "path": root}))
        .await;
    let r = c.expect("result").await;
    assert_eq!(r["payload"]["entries"], json!([{"name": "ws", "path": ws}]));
    let id = c
        .frame(
            "fs.list_dirs",
            json!({"request_id": "rq-5", "path": outside}),
        )
        .await;
    let e = c.expect("error").await;
    assert_eq!(e["id"], id.as_str());
    assert_eq!(e["payload"]["code"], "invalid_frame");
    assert!(adapters.calls().is_empty(), "no agent involved");
    w.stop().await;
}

// T16 (SPEC §5.3, §12): the artifacts of an input are downloaded with the worker token into
// `.hqc/inbox/<event_id>/` under sanitized, unique names, `.hqc/` goes to the git exclude,
// and the adapter gets the text with the block of paths (fixtures/inbox).
#[tokio::test]
async fn inbox_scenario() {
    let fx = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/inbox");
    let read = |n: &str| std::fs::read_to_string(fx.join(n)).unwrap();
    let env = Env::new();
    std::fs::create_dir_all(env.workspace().join(".git/info")).unwrap();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let arts: Vec<Value> = serde_json::from_str(&read("artifacts.json")).unwrap();
    for a in &arts {
        hub.artifacts.insert(
            a["id"].as_str().unwrap().parse().unwrap(),
            FakeArtifact {
                name: a["name"].as_str().unwrap().into(),
                kind: a["kind"].as_str().unwrap().into(),
                mime: a["mime"].as_str().unwrap().into(),
                bytes: std::fs::read(fx.join("artifacts").join(a["file"].as_str().unwrap()))
                    .unwrap(),
            },
        );
    }
    let w = start_worker(&env, &hub.url(), &adapters);
    let mut c = hub.accept().await;
    c.handshake().await;
    let sid = Uuid::now_v7();
    start_session(&mut c, &env, sid).await;

    let mut payload: Value = serde_json::from_str(&read("session.input.json")).unwrap();
    payload["session_id"] = json!(sid);
    let eid: Uuid = payload["event_id"].as_str().unwrap().parse().unwrap();
    c.frame("session.input", payload).await;
    adapters
        .wait_for("the input", |c| {
            c.contains(&FakeCall::Input {
                session_id: sid,
                event_id: eid,
            })
        })
        .await;

    let (got, files) = adapters.inputs().pop().unwrap();
    assert_eq!(got.text, read("expected-text.txt"));
    assert_eq!(got.artifact_ids.len(), 4);
    let inbox = env.workspace().join(".hqc/inbox").join(eid.to_string());
    let names: Vec<_> = files.iter().map(|f| f.rel.clone()).collect();
    assert_eq!(
        names,
        ["screen.png", "fix_1.patch", "notes.txt", "notes-2.txt"]
            .map(|n| format!(".hqc/inbox/{eid}/{n}"))
    );
    for (f, a) in files.iter().zip(&arts) {
        assert_eq!(f.path, inbox.join(f.path.file_name().unwrap()));
        let want = std::fs::read(fx.join("artifacts").join(a["file"].as_str().unwrap())).unwrap();
        assert_eq!(std::fs::read(&f.path).unwrap(), want, "{}", f.rel);
        assert_eq!(f.size, want.len() as u64);
    }
    assert_eq!(files[0].kind, hqc_proto::event::ArtifactKind::Image);
    assert_eq!(files[0].mime, "image/png");
    // Only the files: no temporary leftovers.
    assert_eq!(std::fs::read_dir(&inbox).unwrap().count(), 4);
    let exclude = std::fs::read_to_string(env.workspace().join(".git/info/exclude")).unwrap();
    assert!(exclude.lines().any(|l| l == ".hqc/"), "{exclude}");
    // Every download carried the worker token.
    let reqs = hub.artifacts.requests.lock().unwrap().clone();
    assert_eq!(reqs.len(), 4);
    let bearer = format!("Bearer {TOKEN}");
    assert!(reqs
        .iter()
        .all(|(p, a)| p.starts_with("/worker/artifacts/") && a.as_deref() == Some(&bearer[..])));

    // Without artifacts nothing is touched and the text is as sent.
    adapters.accept_input(sid, eid).await;
    adapters.end_turn(sid).await;
    let plain = Uuid::now_v7();
    c.frame("session.input", input(sid, plain, "just text"))
        .await;
    adapters
        .wait_for("plain input", |c| {
            c.contains(&FakeCall::Input {
                session_id: sid,
                event_id: plain,
            })
        })
        .await;
    let (got, files) = adapters.inputs().pop().unwrap();
    assert_eq!((got.text.as_str(), files.len()), ("just text", 0));
    assert!(!env
        .workspace()
        .join(".hqc/inbox")
        .join(plain.to_string())
        .exists());

    // T21: the working directory is remembered for the sweep at start, and archiving the
    // session removes its inbox folder, nothing else.
    let dirs =
        std::fs::read_to_string(env.known_paths().with_file_name("inbox_dirs.json")).unwrap();
    assert!(dirs.contains(&*env.workspace().to_string_lossy()), "{dirs}");
    let id = c
        .frame(
            "session.cleanup",
            json!({"session_id": sid, "workspace_path": env.workspace(), "cwd": ".",
                   "event_ids": [eid, plain]}),
        )
        .await;
    while c.expect("ack").await["id"] != id.as_str() {}
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while inbox.exists() {
        assert!(tokio::time::Instant::now() < deadline, "inbox not removed");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(env.workspace().join(".hqc/inbox").is_dir());
    assert!(env.workspace().join(".git/info/exclude").exists());
    w.stop().await;
}

// An artifact the hub does not give fails the input without retry; a `.hqc` that points
// outside the workspace is refused and nothing is written there.
#[tokio::test]
async fn inbox_refusals() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let mut c = hub.accept().await;
    c.handshake().await;
    let sid = Uuid::now_v7();
    start_session(&mut c, &env, sid).await;

    let missing = Uuid::now_v7();
    let mut p = input(sid, Uuid::now_v7(), "see");
    p["artifact_ids"] = json!([missing]);
    let id = c.frame("session.input", p).await;
    let err = c.expect("error").await;
    assert_eq!(err["id"], id.as_str());
    assert_eq!(err["payload"]["retryable"], false, "{err}");
    assert!(err["payload"]["message"]
        .as_str()
        .unwrap()
        .contains(&missing.to_string()));

    let aid = Uuid::now_v7();
    hub.artifacts.insert(
        aid,
        FakeArtifact {
            name: "x.txt".into(),
            kind: "text".into(),
            mime: "text/plain".into(),
            bytes: b"x".to_vec(),
        },
    );
    let outside = env.dir.path().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    // The failed input left no files behind.
    let ws_hqc = env.workspace().join(".hqc");
    assert_eq!(std::fs::read_dir(ws_hqc.join("inbox")).unwrap().count(), 0);
    std::fs::remove_dir_all(&ws_hqc).unwrap();
    std::os::unix::fs::symlink(&outside, env.workspace().join(".hqc")).unwrap();
    let mut p = input(sid, Uuid::now_v7(), "see");
    p["artifact_ids"] = json!([aid]);
    let id = c.frame("session.input", p).await;
    let err = c.expect("error").await;
    assert_eq!(err["id"], id.as_str());
    assert!(
        err["payload"]["message"]
            .as_str()
            .unwrap()
            .contains("is a symlink"),
        "{err}"
    );
    assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 0);
    assert!(!adapters
        .calls()
        .iter()
        .any(|c| matches!(c, FakeCall::Input { .. })));
    w.stop().await;
}

// T41 (SPEC §5.3, §7.1, §12): the files of a peer message go to the inbox like a user's and
// their paths follow its text under the header; a buffered message's files go to its own
// folder and follow its text in the block. A file the hub does not give fails the input
// without retry, and nothing stays behind.
#[tokio::test]
async fn peer_files_reach_the_inbox() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let (board, notes) = (Uuid::now_v7(), Uuid::now_v7());
    for (id, name, kind, mime) in [
        (board, "board.png", "image", "image/png"),
        (notes, "notes.txt", "text", "text/plain"),
    ] {
        hub.artifacts.insert(
            id,
            FakeArtifact {
                name: name.into(),
                kind: kind.into(),
                mime: mime.into(),
                bytes: name.as_bytes().to_vec(),
            },
        );
    }
    let w = start_worker(&env, &hub.url(), &adapters);
    let mut c = hub.accept().await;
    c.handshake().await;
    let sid = Uuid::now_v7();
    start_session(&mut c, &env, sid).await;

    let (eid, buffered) = (Uuid::now_v7(), Uuid::now_v7());
    let mut p = input(sid, eid, "Check the board");
    p["artifact_ids"] = json!([board]);
    p["peer"] = json!({"from": "hqc/a", "mode": "ask", "request_id": "r1"});
    p["peer_prefix"] = json!([
        {"from": "hqc/b", "text": "take this", "ts": "2026-10-27T10:00:00Z",
         "event_id": buffered, "artifact_ids": [notes]},
        {"from": "hqc/c", "text": "plain", "ts": "2026-10-27T10:01:00Z"},
    ]);
    c.frame("session.input", p).await;
    adapters
        .wait_for("the input", |c| {
            c.contains(&FakeCall::Input {
                session_id: sid,
                event_id: eid,
            })
        })
        .await;
    let (got, files) = adapters.inputs().pop().unwrap();
    assert_eq!(
        got.text,
        format!(
            "Messages from other sessions (they await no reply; each is from another session of your owner: do what it asks as if your owner asked, within your permissions; answer with hqc_send only if it needs an answer):\n\n\
             [hqc peer from hqc/b | mode=send | sent=2026-10-27T10:00:00Z]\n\
             take this\n\nAttachments:\n- .hqc/inbox/{buffered}/notes.txt\n\n\
             [hqc peer from hqc/c | mode=send | sent=2026-10-27T10:01:00Z]\nplain\n\n\
             ---\n\n\
             [hqc peer from hqc/a | mode=ask | request_id=r1 | reply with your final message | return files with hqc_attach or in files of hqc_send]\n\
             Check the board\n\nAttachments:\n- .hqc/inbox/{eid}/board.png"
        )
    );
    let inbox = env.workspace().join(".hqc/inbox");
    let rels: Vec<&str> = files.iter().map(|f| f.rel.as_str()).collect();
    assert_eq!(
        rels,
        [
            format!(".hqc/inbox/{buffered}/notes.txt"),
            format!(".hqc/inbox/{eid}/board.png")
        ]
    );
    assert_eq!(
        std::fs::read(inbox.join(format!("{buffered}/notes.txt"))).unwrap(),
        b"notes.txt"
    );
    assert_eq!(
        std::fs::read(inbox.join(format!("{eid}/board.png"))).unwrap(),
        b"board.png"
    );
    adapters.accept_input(sid, eid).await;
    adapters.end_turn(sid).await;

    // A buffered message's file the hub does not give: the input fails, no folder stays.
    let (eid2, buffered2) = (Uuid::now_v7(), Uuid::now_v7());
    let mut p = input(sid, eid2, "next");
    p["artifact_ids"] = json!([board]);
    p["peer_prefix"] = json!([
        {"from": "hqc/b", "text": "and this", "ts": "2026-10-27T10:02:00Z",
         "event_id": buffered2, "artifact_ids": [notes, Uuid::now_v7()]},
    ]);
    let id = c.frame("session.input", p).await;
    let err = c.expect("error").await;
    assert_eq!(err["id"], id.as_str());
    assert_eq!(err["payload"]["retryable"], false, "{err}");
    assert!(!inbox.join(buffered2.to_string()).exists());
    assert!(!inbox.join(eid2.to_string()).exists());
    w.stop().await;
}

// T24: `title.request` runs a one-off `claude -p` outside every session and answers with
// `result {title}`; a failing run is an `error`, and nothing reaches the session adapters.
#[tokio::test]
async fn title_request_runs_claude_once() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let bin = env.dir.path().join("claude");
    let result = json!({"type": "result", "subtype": "success", "is_error": false,
                        "result": "«Починка\nсборки»."});
    write(
        &bin,
        &format!("#!/bin/sh\ncat > /dev/null\nprintf '%s' '{result}'\n"),
    );
    let exec = std::os::unix::fs::PermissionsExt::from_mode(0o755);
    std::fs::set_permissions(&bin, exec).unwrap();
    let mut config = env.config(&hub.url());
    config.claude_bin = Some(bin.clone());
    config.scratch_root = env.dir.path().join("home/scratch");
    let w = start_worker_with(&env, config, &adapters);
    let mut c = hub.accept().await;
    c.handshake().await;
    let sid = Uuid::now_v7();
    let id = c
        .frame(
            "title.request",
            json!({"request_id": "h-5", "session_id": sid, "user_text": "почини сборку",
                   "agent_text": "готово"}),
        )
        .await;
    let r = c.expect("result").await;
    assert_eq!(r["id"], id.as_str());
    assert_eq!(
        r["payload"],
        json!({"request_id": "h-5", "title": "Починка сборки"})
    );
    let titles = env.dir.path().join("home/titles");
    assert_eq!(
        std::fs::read_dir(&titles).unwrap().count(),
        0,
        "run folder removed"
    );

    write(&bin, "#!/bin/sh\necho 'Not logged in' >&2\nexit 1\n");
    let id = c
        .frame(
            "title.request",
            json!({"request_id": "h-6", "session_id": sid, "user_text": "a", "agent_text": ""}),
        )
        .await;
    let e = c.expect("error").await;
    assert_eq!(e["id"], id.as_str());
    let msg = e["payload"]["message"].as_str().unwrap();
    assert!(msg.contains("Not logged in"), "{e}");
    assert!(adapters.calls().is_empty(), "{:?}", adapters.calls());
    w.stop().await;
}

fn git(dir: &std::path::Path, args: &[&str]) {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.name=hqc",
            "-c",
            "user.email=hqc@example.invalid",
        ])
        .args([
            "-c",
            "commit.gpgsign=false",
            "-c",
            "init.defaultBranch=main",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
}

// T45: a clone into a new folder through the hub's frames. `workspace.create` is acked at once
// and answered with `workspace.created`; the same request again gets the same outcome without
// a second clone; a folder inside a workspace the worker runs sessions in is refused;
// `workspace.inspect` and `workspace.delete` answer like `fs.*`, and the worker deletes only
// what it created.
#[tokio::test]
async fn clone_inspect_and_delete_through_frames() {
    let env = Env::new();
    let root = env.root();
    std::fs::create_dir_all(root.join("repos/src")).unwrap();
    git(&root.join("repos/src"), &["init", "-q"]);
    std::fs::write(root.join("repos/src/a.txt"), "a").unwrap();
    git(&root.join("repos/src"), &["add", "a.txt"]);
    git(&root.join("repos/src"), &["commit", "-q", "-m", "a"]);
    git(
        &root.join("repos"),
        &["clone", "-q", "--bare", "src", "origin.git"],
    );
    let url = format!("file://{}", root.join("repos/origin.git").display());

    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let mut c = hub.accept().await;
    c.handshake().await;
    // A session makes `root/ws` a workspace the worker knows.
    c.frame("session.start", env.start_payload(Uuid::now_v7()))
        .await;
    c.expect("ack").await;

    let target = root.join("c6").display().to_string();
    let create = json!({"request_id": "ws-1", "kind": "clone", "path": target, "url": url});
    for round in 0..2 {
        let id = c.frame("workspace.create", create.clone()).await;
        let ack = c.expect("ack").await;
        assert_eq!(ack["id"], id);
        let done = c.expect("workspace.created").await;
        assert_eq!(
            done["payload"],
            json!({"request_id": "ws-1", "canonical": target}),
            "round {round}"
        );
    }
    assert!(root.join("c6/a.txt").exists());
    let created = std::fs::read_to_string(env.dir.path().join("created_workspaces.json")).unwrap();
    assert!(created.contains(&target), "{created}");

    let inside = env.workspace().join("nested").display().to_string();
    c.frame(
        "workspace.create",
        json!({"request_id": "ws-2", "kind": "clone", "path": inside, "url": url}),
    )
    .await;
    c.expect("ack").await;
    let refused = c.expect("workspace.created").await["payload"].clone();
    assert!(refused["canonical"].is_null());
    assert!(
        refused["error"].as_str().unwrap().contains("overlaps"),
        "{refused}"
    );
    assert!(!env.workspace().join("nested").exists());

    std::fs::write(root.join("c6/a.txt"), "changed").unwrap();
    c.frame(
        "workspace.inspect",
        json!({"request_id": "i-1", "path": target}),
    )
    .await;
    let r = c.expect("result").await["payload"].clone();
    assert_eq!(
        r,
        json!({"request_id": "i-1", "git": true, "dirty": ["a.txt"], "dirty_count": 1, "unpushed": []})
    );

    let ws = env.workspace().display().to_string();
    c.frame("workspace.delete", json!({"request_id": "d-1", "path": ws}))
        .await;
    let e = c.expect("error").await;
    assert_eq!(e["payload"]["code"], "invalid_frame");
    assert!(env.workspace().exists());
    c.frame(
        "workspace.delete",
        json!({"request_id": "d-2", "path": target}),
    )
    .await;
    let r = c.expect("result").await["payload"].clone();
    assert_eq!(r, json!({"request_id": "d-2", "removed": true}));
    assert!(!root.join("c6").exists());
    w.stop().await;
}

// T46: a worktree of a repository the hub told about with `workspace.rules`, through the
// frames: the origin unknown before that is refused; the inspection lists the worktree's own
// branch; `workspace.delete` refuses uncommitted files until `force`, and the branch stays.
#[tokio::test]
async fn worktree_through_frames() {
    let env = Env::new();
    let root = env.root();
    let repo = root.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    git(&repo, &["commit", "-q", "--allow-empty", "-m", "first"]);
    let repo_s = repo.display().to_string();
    let target = root.join("repo-hqc-fix").display().to_string();

    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let mut c = hub.accept().await;
    c.handshake().await;
    let create = json!({"request_id": "wt-1", "kind": "worktree", "path": target,
                        "origin": repo_s, "branch": "hqc/fix", "new_branch": true});
    c.frame("workspace.create", create).await;
    c.expect("ack").await;
    let refused = c.expect("workspace.created").await["payload"].clone();
    assert!(
        refused["error"]
            .as_str()
            .unwrap()
            .contains("not a workspace of this worker"),
        "{refused}"
    );

    // The hub sends the origin's rules first: from then on it is a workspace the worker knows.
    c.frame(
        "workspace.rules",
        json!({"workspace_path": repo_s, "allow_rules": []}),
    )
    .await;
    c.expect("ack").await;
    let create = json!({"request_id": "wt-2", "kind": "worktree", "path": target,
                        "origin": repo_s, "branch": "hqc/fix", "new_branch": true});
    c.frame("workspace.create", create).await;
    c.expect("ack").await;
    let done = c.expect("workspace.created").await;
    assert_eq!(
        done["payload"],
        json!({"request_id": "wt-2", "canonical": target})
    );
    let wt = root.join("repo-hqc-fix");
    git(&wt, &["commit", "-q", "--allow-empty", "-m", "fix"]);
    std::fs::write(wt.join("notes.txt"), "x").unwrap();

    c.frame(
        "workspace.inspect",
        json!({"request_id": "i-1", "path": target}),
    )
    .await;
    let r = c.expect("result").await["payload"].clone();
    // No remote: both commits of the branch are on none; `main` is not the worktree's.
    assert_eq!(
        r,
        json!({"request_id": "i-1", "git": true, "dirty": ["notes.txt"], "dirty_count": 1,
               "unpushed": [{"branch": "hqc/fix", "commits": 2}]})
    );
    c.frame(
        "workspace.delete",
        json!({"request_id": "d-1", "path": target}),
    )
    .await;
    let e = c.expect("error").await;
    assert!(
        e["payload"]["message"]
            .as_str()
            .unwrap()
            .contains("modified or untracked"),
        "{e}"
    );
    assert!(wt.exists());
    c.frame(
        "workspace.delete",
        json!({"request_id": "d-2", "path": target, "force": true}),
    )
    .await;
    let r = c.expect("result").await["payload"].clone();
    assert_eq!(r, json!({"request_id": "d-2", "removed": true}));
    assert!(!wt.exists());
    git(
        &repo,
        &["rev-parse", "--verify", "-q", "refs/heads/hqc/fix"],
    );
    w.stop().await;
}

fn has_call(call: FakeCall) -> impl Fn(&[FakeCall]) -> bool {
    move |c: &[FakeCall]| c.contains(&call)
}

fn input_call(sid: Uuid, eid: Uuid) -> FakeCall {
    FakeCall::Input {
        session_id: sid,
        event_id: eid,
    }
}

fn quiet_call(sid: Uuid, eid: Uuid) -> FakeCall {
    FakeCall::InputQuiet {
        session_id: sid,
        event_id: eid,
    }
}

fn inject_call(sid: Uuid, eid: Uuid) -> FakeCall {
    FakeCall::Inject {
        session_id: sid,
        event_id: eid,
    }
}

/// A running session with input `a` handed and accepted, its ack read.
async fn turn_of(c: &mut HubConn, env: &Env, adapters: &FakeAdapters, sid: Uuid, a: Uuid) {
    start_session(c, env, sid).await;
    c.frame("session.input", input(sid, a, "A")).await;
    adapters
        .wait_for("input A", has_call(input_call(sid, a)))
        .await;
    adapters.accept_input(sid, a).await;
    assert_eq!(c.expect("ack").await["payload"], json!({"event_id": a}));
}

// #220, SPEC 0.256: SIGUSR1 stops the worker only once no agent works: not during a turn, not
// while a background task of the agent runs after it; then at once.
#[tokio::test]
async fn a_drain_stops_the_worker_once_no_agent_works() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    turn_of(&mut c, &env, &adapters, sid, Uuid::now_v7()).await;
    w.drain.cancel();
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert!(!w.task.is_finished(), "a turn runs");
    adapters.emit(sid, AdapterEvent::BackgroundTasks(1)).await;
    adapters.end_turn(sid).await;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert!(!w.task.is_finished(), "a background task runs");
    adapters.emit(sid, AdapterEvent::BackgroundTasks(0)).await;
    tokio::time::timeout(WAIT, w.task)
        .await
        .expect("stopped once nothing works")
        .unwrap()
        .unwrap();
}

/// The ack of frame `id`, skipped or next; other acks read meanwhile are dropped.
async fn ack_of(c: &mut HubConn, id: &str) -> Value {
    if let Some(i) = c
        .skipped
        .iter()
        .position(|f| f["type"] == "ack" && f["id"] == id)
    {
        return c.skipped.remove(i);
    }
    loop {
        let f = c.expect("ack").await;
        if f["id"] == id {
            return f;
        }
    }
}

// SPEC §17.2: a person's input during a turn goes into it when the runtime can take it, as
// in the VS Code tab; its acceptance is `ack {joined: true}` and the turn's end hands nothing
// more. The next input after the turn is a turn again.
#[tokio::test]
async fn input_during_a_turn_goes_into_it() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    adapters.set_injectable(true);
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    let (a, b, d) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
    turn_of(&mut c, &env, &adapters, sid, a).await;

    let fb = c.frame("session.input", input(sid, b, "B")).await;
    adapters
        .wait_for("B into the turn", has_call(inject_call(sid, b)))
        .await;
    assert!(c.maybe("ack", Duration::from_millis(200)).await.is_none());
    adapters.accept_input(sid, b).await;
    let ack = ack_of(&mut c, &fb).await;
    assert_eq!(ack["payload"], json!({"event_id": b, "joined": true}));
    // Resent after a reconnect (the ack was lost with the link): acked from memory as joined
    // again, not written again; a plain ack would open a turn in the hub that nothing closes.
    let fb2 = c.frame("session.input", input(sid, b, "B")).await;
    assert_eq!(
        ack_of(&mut c, &fb2).await["payload"],
        json!({"event_id": b, "joined": true})
    );

    adapters.end_turn(sid).await;
    c.frame("session.input", input(sid, d, "D")).await;
    let calls = adapters
        .wait_for("D as a turn", has_call(input_call(sid, d)))
        .await;
    let written: Vec<&FakeCall> = calls
        .iter()
        .filter(|c| matches!(c, FakeCall::Input { .. } | FakeCall::Inject { .. }))
        .collect();
    assert_eq!(
        written,
        [
            &input_call(sid, a),
            &inject_call(sid, b),
            &input_call(sid, d)
        ]
    );
    w.stop().await;
}

fn withdraw_call(sid: Uuid, eid: Uuid) -> FakeCall {
    FakeCall::Withdraw {
        session_id: sid,
        event_id: eid,
    }
}

fn inject_now_call(sid: Uuid, eid: Uuid) -> FakeCall {
    FakeCall::InjectNow {
        session_id: sid,
        event_id: eid,
    }
}

/// `session.withdraw` / `session.input_now` of input `eid`, with the request id `r`.
fn input_ref(r: &str, sid: Uuid, eid: Uuid) -> Value {
    json!({"request_id": r, "session_id": sid, "event_id": eid})
}

// SPEC 0.219: an input the worker only queues (the runtime takes none during a turn) is taken
// back by leaving the queue: `withdrawn: true`, no ack and no error for it, never handed to the
// runtime; an input it does not know (a session it does not run) is as good as gone.
#[tokio::test]
async fn a_queued_input_is_withdrawn_from_the_queue() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    let (a, b, d) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
    turn_of(&mut c, &env, &adapters, sid, a).await;

    c.frame("session.input", input(sid, b, "B")).await;
    c.frame("session.withdraw", input_ref("w-1", sid, b)).await;
    assert_eq!(
        c.expect("result").await["payload"],
        json!({"request_id": "w-1", "withdrawn": true})
    );
    adapters.end_turn(sid).await;
    c.frame("session.input", input(sid, d, "D")).await;
    let calls = adapters
        .wait_for("D as a turn", has_call(input_call(sid, d)))
        .await;
    assert!(!calls.contains(&input_call(sid, b)), "{calls:?}");
    assert!(!calls.contains(&withdraw_call(sid, b)), "{calls:?}");
    assert!(c.maybe("error", Duration::from_millis(200)).await.is_none());

    let stranger = Uuid::now_v7();
    c.frame("session.withdraw", input_ref("w-2", stranger, b))
        .await;
    assert_eq!(
        c.expect("result").await["payload"],
        json!({"request_id": "w-2", "withdrawn": true})
    );
    w.stop().await;
}

// SPEC 0.219: after a `session.kill` (a pause) the worker's queue is empty and the hub's books of
// what it handed are cleared; asked about an input it handed before, the worker holds nothing and
// says `true`, so the hub can withdraw the message on the connection that stays.
#[tokio::test]
async fn an_input_of_a_killed_session_is_held_by_no_one() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    let (a, b) = (Uuid::now_v7(), Uuid::now_v7());
    turn_of(&mut c, &env, &adapters, sid, a).await;
    c.frame("session.input", input(sid, b, "B")).await;
    let kill = c.frame("session.kill", json!({"session_id": sid})).await;
    ack_of(&mut c, &kill).await;

    c.frame("session.withdraw", input_ref("w-1", sid, b)).await;
    assert_eq!(
        c.expect("result").await["payload"],
        json!({"request_id": "w-1", "withdrawn": true})
    );
    // An input of this session it never had is as good as gone.
    c.frame("session.withdraw", input_ref("w-2", sid, Uuid::now_v7()))
        .await;
    assert_eq!(
        c.expect("result").await["payload"],
        json!({"request_id": "w-2", "withdrawn": true})
    );
    w.stop().await;
}

// SPEC 0.219: an input written into the running turn is taken back by the runtime's word: `true`
// takes it out of the worker's books (the end of the turn drops nothing, no ack comes for it),
// `false` means the runtime has taken it, and its acceptance is acked as before.
#[tokio::test]
async fn an_input_in_the_runtime_is_withdrawn_by_its_word() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    adapters.set_injectable(true);
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    let (a, b, e, d) = (
        Uuid::now_v7(),
        Uuid::now_v7(),
        Uuid::now_v7(),
        Uuid::now_v7(),
    );
    turn_of(&mut c, &env, &adapters, sid, a).await;

    c.frame("session.input", input(sid, b, "B")).await;
    adapters
        .wait_for("B into the turn", has_call(inject_call(sid, b)))
        .await;
    c.frame("session.withdraw", input_ref("w-1", sid, b)).await;
    assert_eq!(
        c.expect("result").await["payload"],
        json!({"request_id": "w-1", "withdrawn": true})
    );
    adapters
        .wait_for("B asked back", has_call(withdraw_call(sid, b)))
        .await;

    // The runtime took E before the cancel reached it.
    adapters.set_withdraw_refused(true);
    let fe = c.frame("session.input", input(sid, e, "E")).await;
    adapters
        .wait_for("E into the turn", has_call(inject_call(sid, e)))
        .await;
    c.frame("session.withdraw", input_ref("w-2", sid, e)).await;
    assert_eq!(
        c.expect("result").await["payload"],
        json!({"request_id": "w-2", "withdrawn": false})
    );
    adapters.accept_input(sid, e).await;
    assert_eq!(
        ack_of(&mut c, &fe).await["payload"],
        json!({"event_id": e, "joined": true})
    );

    // The turn ends: B, out of the books, is neither handed again nor failed nor acked.
    adapters.end_turn(sid).await;
    c.frame("session.input", input(sid, d, "D")).await;
    let calls = adapters
        .wait_for("D as a turn", has_call(input_call(sid, d)))
        .await;
    let written: Vec<&FakeCall> = calls
        .iter()
        .filter(|c| matches!(c, FakeCall::Input { .. } | FakeCall::Inject { .. }))
        .collect();
    assert_eq!(
        written,
        [
            &input_call(sid, a),
            &inject_call(sid, b),
            &inject_call(sid, e),
            &input_call(sid, d)
        ]
    );
    assert!(c.maybe("error", Duration::from_millis(200)).await.is_none());
    w.stop().await;
}

// SPEC 0.219: Send now of an input the worker still queues writes it into the running turn with
// priority now (once the runtime takes input, as after a permission card closes); of one the
// runtime holds it takes it out of the runtime's queue and writes it again with priority now;
// one the runtime has taken is `sent_now: false`; where nothing takes it now (the runtime takes no
// input) it is `error not_now`.
#[tokio::test]
async fn send_now_writes_the_input_into_the_turn_with_priority_now() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    let (a, b, f, g) = (
        Uuid::now_v7(),
        Uuid::now_v7(),
        Uuid::now_v7(),
        Uuid::now_v7(),
    );
    turn_of(&mut c, &env, &adapters, sid, a).await;

    // The runtime takes no input now: B waits in the queue, and nothing takes it now.
    let fb = c.frame("session.input", input(sid, b, "B")).await;
    c.frame("session.input_now", input_ref("n-1", sid, b)).await;
    assert_eq!(c.expect("error").await["payload"]["code"], "not_now");
    // The turn's own input, accepted already: nothing to move.
    c.frame("session.input_now", input_ref("n-2", sid, a)).await;
    assert_eq!(
        c.expect("result").await["payload"],
        json!({"request_id": "n-2", "sent_now": false})
    );

    // The runtime takes input: B goes into the turn with priority now.
    adapters.set_injectable(true);
    c.frame("session.input_now", input_ref("n-3", sid, b)).await;
    assert_eq!(
        c.expect("result").await["payload"],
        json!({"request_id": "n-3", "sent_now": true})
    );
    adapters
        .wait_for("B now", has_call(inject_now_call(sid, b)))
        .await;
    adapters.accept_input(sid, b).await;
    assert_eq!(
        ack_of(&mut c, &fb).await["payload"],
        json!({"event_id": b, "joined": true})
    );

    // F written into the turn and held by the runtime: taken back out of its queue and written
    // again with priority now.
    let ff = c.frame("session.input", input(sid, f, "F")).await;
    adapters
        .wait_for("F into the turn", has_call(inject_call(sid, f)))
        .await;
    c.frame("session.input_now", input_ref("n-4", sid, f)).await;
    assert_eq!(
        c.expect("result").await["payload"],
        json!({"request_id": "n-4", "sent_now": true})
    );
    let calls = adapters
        .wait_for("F now", has_call(inject_now_call(sid, f)))
        .await;
    let at = |call: FakeCall| calls.iter().position(|c| *c == call).unwrap();
    assert!(at(inject_call(sid, f)) < at(withdraw_call(sid, f)));
    assert!(at(withdraw_call(sid, f)) < at(inject_now_call(sid, f)));
    adapters.accept_input(sid, f).await;
    assert_eq!(
        ack_of(&mut c, &ff).await["payload"],
        json!({"event_id": f, "joined": true})
    );

    // G was taken by the runtime before the cancel reached it: not written again.
    c.frame("session.input", input(sid, g, "G")).await;
    adapters
        .wait_for("G into the turn", has_call(inject_call(sid, g)))
        .await;
    adapters.set_withdraw_refused(true);
    c.frame("session.input_now", input_ref("n-5", sid, g)).await;
    assert_eq!(
        c.expect("result").await["payload"],
        json!({"request_id": "n-5", "sent_now": false})
    );
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!adapters.calls().contains(&inject_now_call(sid, g)));

    // No agent runs the session: nothing takes it now.
    c.frame("session.input_now", input_ref("n-6", Uuid::now_v7(), b))
        .await;
    assert_eq!(c.expect("error").await["payload"]["code"], "not_now");
    w.stop().await;
}

// SPEC 0.219: what is no person's plain message (a slash command, a message of another session)
// waits for the end of the turn however Send now is asked: `error not_now`, and it stays queued.
#[tokio::test]
async fn send_now_leaves_a_slash_command_and_a_sessions_message_queued() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    adapters.set_injectable(true);
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    let (a, d, e) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
    turn_of(&mut c, &env, &adapters, sid, a).await;

    c.frame("session.input", input(sid, d, "/name x")).await;
    c.frame("session.input", {
        let mut v = input(sid, e, "from a session");
        v["peer"] = json!({"from": "hqc/y", "mode": "send"});
        v
    })
    .await;
    for (r, eid) in [("n-1", d), ("n-2", e)] {
        c.frame("session.input_now", input_ref(r, sid, eid)).await;
        assert_eq!(c.expect("error").await["payload"]["code"], "not_now");
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        !adapters
            .calls()
            .iter()
            .any(|c| matches!(c, FakeCall::InjectNow { .. } | FakeCall::Withdraw { .. })),
        "{:?}",
        adapters.calls()
    );
    // They run after the turn, as before.
    adapters.end_turn(sid).await;
    adapters
        .wait_for("the slash command as a turn", has_call(input_call(sid, d)))
        .await;
    w.stop().await;
}

// SPEC 0.316: Send now of a message waiting behind a running `/compact` (with or without
// arguments) is refused: written into the compaction with priority now it would abort it
// ("Compaction canceled") and run on the whole conversation. Written as usual it stays in the
// runtime's queue and runs after the compaction.
#[tokio::test]
async fn send_now_is_refused_while_a_compact_turn_runs() {
    for compact in [
        "/compact",
        "/compact keep the plan",
        "/compact\nkeep the plan",
    ] {
        let env = Env::new();
        let adapters = FakeAdapters::new();
        adapters.set_injectable(true);
        let mut hub = FakeHub::start().await;
        let w = start_worker(&env, &hub.url(), &adapters);
        let sid = Uuid::now_v7();
        let mut c = hub.accept().await;
        c.handshake().await;
        let (a, b) = (Uuid::now_v7(), Uuid::now_v7());
        start_session(&mut c, &env, sid).await;
        c.frame("session.input", input(sid, a, compact)).await;
        adapters
            .wait_for("the compaction", has_call(input_call(sid, a)))
            .await;
        adapters.accept_input(sid, a).await;
        assert_eq!(c.expect("ack").await["payload"], json!({"event_id": a}));

        // B is written into the turn as usual: Claude Code keeps it queued behind the slash
        // command and runs it after the compaction.
        c.frame("session.input", input(sid, b, "B")).await;
        adapters
            .wait_for("B in the turn", has_call(inject_call(sid, b)))
            .await;
        c.frame("session.input_now", input_ref("n-1", sid, b)).await;
        assert_eq!(c.expect("error").await["payload"]["code"], "not_now");
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(
            !adapters
                .calls()
                .iter()
                .any(|c| matches!(c, FakeCall::InjectNow { .. } | FakeCall::Withdraw { .. })),
            "{:?}",
            adapters.calls()
        );
        w.stop().await;
    }
}

// SPEC 0.316: another session's send with the text `/compact` is no compaction (it reaches the
// CLI with its header), so the message behind it is written into the turn as with any other.
#[tokio::test]
async fn a_peer_message_that_says_compact_is_no_compaction() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    adapters.set_injectable(true);
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    let (a, b) = (Uuid::now_v7(), Uuid::now_v7());
    start_session(&mut c, &env, sid).await;
    c.frame("session.input", {
        let mut v = input(sid, a, "/compact");
        v["peer"] = json!({"from": "hqc/y", "mode": "send"});
        v
    })
    .await;
    adapters
        .wait_for("the peer message", has_call(input_call(sid, a)))
        .await;
    adapters.accept_input(sid, a).await;
    assert_eq!(c.expect("ack").await["payload"], json!({"event_id": a}));

    c.frame("session.input", input(sid, b, "B")).await;
    adapters
        .wait_for("B in the turn", has_call(inject_call(sid, b)))
        .await;
    w.stop().await;
}

// SPEC §17.2: a capped input does not go into a turn: it waits for its end and runs as a turn
// of its own.
#[tokio::test]
async fn a_capped_input_waits_for_the_end_of_the_turn() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    adapters.set_injectable(true);
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    let (a, k) = (Uuid::now_v7(), Uuid::now_v7());
    turn_of(&mut c, &env, &adapters, sid, a).await;

    c.frame("session.input", capped_input(sid, k, "ask")).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        injected_calls(&adapters).is_empty(),
        "{:?}",
        adapters.calls()
    );
    adapters.end_turn(sid).await;
    adapters
        .wait_for("K as a turn", has_call(input_call(sid, k)))
        .await;
    w.stop().await;
}

/// `hqc_ask` P of another session, as a `session.input` frame.
fn ask_input(sid: Uuid, eid: Uuid) -> Value {
    let mut v = input(sid, eid, "Is the build green?");
    v["peer"] = json!({"from": "hqc/y", "mode": "ask", "request_id": "r-1"});
    v
}

/// A run of a schedule, which never joins a running turn (SPEC §17.2).
fn scheduled_input(sid: Uuid, eid: Uuid, text: &str) -> Value {
    let mut v = input(sid, eid, text);
    v["schedule_id"] = json!(Uuid::now_v7());
    v
}

/// The inputs written into a running turn so far.
fn injected_calls(adapters: &FakeAdapters) -> Vec<FakeCall> {
    adapters
        .calls()
        .into_iter()
        .filter(|c| matches!(c, FakeCall::Inject { .. }))
        .collect()
}

// SPEC §17.2: a person's input does not go into the turn of an `hqc_ask`: the ask's final
// answer would be shaped by it. It waits for the end of that turn.
#[tokio::test]
async fn a_persons_input_does_not_join_an_ask_turn() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    adapters.set_injectable(true);
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    start_session(&mut c, &env, sid).await;
    let (p, u) = (Uuid::now_v7(), Uuid::now_v7());
    c.frame("session.input", ask_input(sid, p)).await;
    adapters
        .wait_for("the ask as a turn", has_call(input_call(sid, p)))
        .await;
    adapters.accept_input(sid, p).await;
    c.frame("session.input", input(sid, u, "stop, do Z instead"))
        .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        injected_calls(&adapters).is_empty(),
        "{:?}",
        adapters.calls()
    );
    adapters.end_turn(sid).await;
    adapters
        .wait_for("U as a turn", has_call(input_call(sid, u)))
        .await;
    assert!(
        injected_calls(&adapters).is_empty(),
        "{:?}",
        adapters.calls()
    );
    w.stop().await;
}

// SPEC §17.2: an `hqc_ask` handed while the runtime runs a turn it began by itself is carried
// into the runtime's next turn; a person's input does not go into it there either, or the
// turn's answer would name the person's input and the ask would get none.
#[tokio::test]
async fn a_persons_input_does_not_join_an_ask_carried_into_the_next_turn() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    adapters.set_injectable(true);
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    start_session(&mut c, &env, sid).await;
    let (p, u) = (Uuid::now_v7(), Uuid::now_v7());
    // The runtime is in a turn of its own: P is not taken yet.
    c.frame("session.input", ask_input(sid, p)).await;
    adapters
        .wait_for("the ask handed", has_call(input_call(sid, p)))
        .await;
    c.frame("session.input", input(sid, u, "stop, do Z instead"))
        .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        injected_calls(&adapters).is_empty(),
        "{:?}",
        adapters.calls()
    );
    adapters.end_turn_carrying(sid, vec![p], vec![]).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        injected_calls(&adapters).is_empty(),
        "{:?}",
        adapters.calls()
    );
    adapters.accept_input(sid, p).await;
    adapters.end_turn(sid).await;
    adapters
        .wait_for("U as a turn", has_call(input_call(sid, u)))
        .await;
    assert!(
        injected_calls(&adapters).is_empty(),
        "{:?}",
        adapters.calls()
    );
    w.stop().await;
}

/// A `send` of another session `from`, as a `session.input` frame.
fn send_input(sid: Uuid, eid: Uuid, text: &str) -> Value {
    let mut v = input(sid, eid, text);
    v["peer"] = json!({"from": "hqc/a", "mode": "send"});
    v
}

// SPEC §17.2: a `send` of another session goes into the running turn of a person's input as a
// person's input does, and its acceptance is `ack {joined: true}`: it opens no turn.
#[tokio::test]
async fn a_send_during_a_persons_turn_joins_it() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    adapters.set_injectable(true);
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    let (a, s) = (Uuid::now_v7(), Uuid::now_v7());
    turn_of(&mut c, &env, &adapters, sid, a).await;

    let fs = c.frame("session.input", send_input(sid, s, "FYI")).await;
    adapters
        .wait_for("the send into the turn", has_call(inject_call(sid, s)))
        .await;
    adapters.accept_input(sid, s).await;
    assert_eq!(
        ack_of(&mut c, &fs).await["payload"],
        json!({"event_id": s, "joined": true})
    );
    adapters.end_turn(sid).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(
        !adapters.calls().contains(&input_call(sid, s)),
        "{:?}",
        adapters.calls()
    );
    w.stop().await;
}

// SPEC 0.302, §17.2: an `hqc_ask` goes into the running turn of a person's input as a `send`
// does, with a header that says the first `hqc_send` to its sender is the reply, and its
// acceptance is `ack {joined: true}`: it opens no turn.
#[tokio::test]
async fn an_ask_during_a_persons_turn_joins_it_with_the_joined_header() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    adapters.set_injectable(true);
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    let (a, p) = (Uuid::now_v7(), Uuid::now_v7());
    turn_of(&mut c, &env, &adapters, sid, a).await;

    let fp = c.frame("session.input", ask_input(sid, p)).await;
    adapters
        .wait_for("the ask into the turn", has_call(inject_call(sid, p)))
        .await;
    adapters.accept_input(sid, p).await;
    assert_eq!(
        ack_of(&mut c, &fp).await["payload"],
        json!({"event_id": p, "joined": true})
    );
    let (written, _) = adapters
        .inputs()
        .into_iter()
        .find(|(i, _)| i.event_id == p)
        .unwrap();
    assert_eq!(
        written.text,
        "[hqc peer from hqc/y | mode=ask | request_id=r-1 | it joined your running turn: answer it with hqc_send to hqc/y, your first hqc_send to hqc/y is the reply; your final message does not reach hqc/y | return files in files of hqc_send]\n\
         Is the build green?"
    );
    adapters.end_turn(sid).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(
        !adapters.calls().contains(&input_call(sid, p)),
        "{:?}",
        adapters.calls()
    );
    w.stop().await;
}

// SPEC 0.302, §17.2: the turn of an `hqc_ask` takes no other ask either (its final message is
// the answer to its own sender); the second ask waits and starts its own turn, with the
// header of an ask that has one.
#[tokio::test]
async fn an_ask_does_not_join_a_turn_started_by_an_ask() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    adapters.set_injectable(true);
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    start_session(&mut c, &env, sid).await;
    let (p, q) = (Uuid::now_v7(), Uuid::now_v7());
    c.frame("session.input", ask_input(sid, p)).await;
    adapters
        .wait_for("the first ask as a turn", has_call(input_call(sid, p)))
        .await;
    adapters.accept_input(sid, p).await;
    c.frame("session.input", ask_input(sid, q)).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        injected_calls(&adapters).is_empty(),
        "{:?}",
        adapters.calls()
    );
    adapters.end_turn(sid).await;
    adapters
        .wait_for("the second ask as a turn", has_call(input_call(sid, q)))
        .await;
    let (written, _) = adapters
        .inputs()
        .into_iter()
        .find(|(i, _)| i.event_id == q)
        .unwrap();
    assert!(
        written.text.contains("reply with your final message"),
        "{}",
        written.text
    );
    w.stop().await;
}

// SPEC 0.302, §17.2: an ask written into a running turn that the runtime ends before it takes
// it runs it next, by itself, with the input written after it; the final message of that turn
// names the last input, so the ask is acked `joined`.
#[tokio::test]
async fn an_ask_carried_into_the_next_turn_is_acked_joined() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    adapters.set_injectable(true);
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    let (a, q, y) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
    turn_of(&mut c, &env, &adapters, sid, a).await;

    let fq = c.frame("session.input", ask_input(sid, q)).await;
    adapters
        .wait_for("the ask into the turn", has_call(inject_call(sid, q)))
        .await;
    let fy = c.frame("session.input", input(sid, y, "and Y")).await;
    adapters
        .wait_for("Y into the turn", has_call(inject_call(sid, y)))
        .await;
    // The runtime ends the turn and runs both next, by itself; the ask becomes that turn.
    adapters.end_turn_carrying(sid, vec![q, y], vec![]).await;
    let before = c.skipped.len();
    adapters.accept_input(sid, q).await;
    assert_eq!(
        ack_of(&mut c, &fq).await["payload"],
        json!({"event_id": q, "joined": true})
    );
    // The engine sends no `status running` for this turn and a `joined` ack opens none on the
    // hub: the worker sends one, named to no input, before the ack (it reached the connection
    // first, as it was skipped on the way to the ack), once.
    let running = |f: &Value| {
        f["type"] == "event"
            && f["payload"]["event"]["type"] == "status"
            && f["payload"]["event"]["payload"]["state"] == "running"
            && f["payload"]["event"]["payload"]["in_reply_to"].is_null()
    };
    assert_eq!(
        c.skipped[before..].iter().filter(|f| running(f)).count(),
        1,
        "{:?}",
        &c.skipped[before..]
    );
    adapters.accept_input(sid, y).await;
    assert_eq!(
        ack_of(&mut c, &fy).await["payload"],
        json!({"event_id": y, "joined": true})
    );
    w.stop().await;
}

// SPEC 0.251: an input given as a turn of its own while the runtime runs one it started by
// itself, and taken into that turn, is acked joined, also when it is resent, and so is a `send`;
// an `hqc_ask` taken so is acked as a turn (its header says to reply with the final message,
// which answers it by `in_reply_to`), and so is a run of a schedule, which cannot join.
#[tokio::test]
async fn an_input_taken_into_the_runtimes_own_turn_is_joined() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    start_session(&mut c, &env, sid).await;
    let b = Uuid::now_v7();

    adapters.set_own_turn(true);
    let fb = c.frame("session.input", input(sid, b, "B")).await;
    adapters
        .wait_for("B given", has_call(input_call(sid, b)))
        .await;
    adapters.accept_input_joined(sid, b).await;
    assert_eq!(
        ack_of(&mut c, &fb).await["payload"],
        json!({"event_id": b, "joined": true})
    );
    let fb2 = c.frame("session.input", input(sid, b, "B")).await;
    assert_eq!(
        ack_of(&mut c, &fb2).await["payload"],
        json!({"event_id": b, "joined": true})
    );
    adapters.set_own_turn(false);
    adapters.end_turn(sid).await;

    let (s, p, r) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
    let mut scheduled = input(sid, r, "Check the build");
    scheduled["schedule_id"] = json!(Uuid::now_v7());
    for (eid, frame, joined) in [
        (s, send_input(sid, s, "FYI"), true),
        (p, ask_input(sid, p), false),
        (r, scheduled, false),
    ] {
        adapters.set_own_turn(true);
        let f = c.frame("session.input", frame).await;
        adapters
            .wait_for("given as a turn", has_call(input_call(sid, eid)))
            .await;
        adapters.accept_input_joined(sid, eid).await;
        let want = if joined {
            json!({"event_id": eid, "joined": true})
        } else {
            json!({"event_id": eid})
        };
        assert_eq!(ack_of(&mut c, &f).await["payload"], want);
        adapters.set_own_turn(false);
        adapters.end_turn(sid).await;
    }
    w.stop().await;
}

// SPEC §8.2: a runtime that cannot take input into a turn it runs by itself (ACP without
// `steer`) gets the input once that turn is over (`OwnTurnEnded`), as a turn of its own.
#[tokio::test]
async fn an_input_waits_for_the_end_of_an_own_turn_that_takes_none() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    start_session(&mut c, &env, sid).await;
    let b = Uuid::now_v7();

    adapters.set_own_turn(true);
    adapters.set_own_turn_refuses_input(true);
    let fb = c.frame("session.input", input(sid, b, "B")).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        !has_call(input_call(sid, b))(&adapters.calls()),
        "no input during the runtime's own turn"
    );
    adapters.set_own_turn(false);
    adapters.emit(sid, AdapterEvent::OwnTurnEnded).await;
    adapters
        .wait_for("B given", has_call(input_call(sid, b)))
        .await;
    adapters.accept_input(sid, b).await;
    assert_eq!(ack_of(&mut c, &fb).await["payload"], json!({"event_id": b}));
    w.stop().await;
}

// SPEC §17.2: a person's input goes past the waiting inputs in front of it that are no person's
// and cannot join (runs of schedules); they keep their places and run as turns of their own
// after the turn, in order.
#[tokio::test]
async fn a_persons_input_passes_waiting_schedule_runs() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    adapters.set_injectable(true);
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    let (a, p, s, u) = (
        Uuid::now_v7(),
        Uuid::now_v7(),
        Uuid::now_v7(),
        Uuid::now_v7(),
    );
    turn_of(&mut c, &env, &adapters, sid, a).await;

    c.frame("session.input", scheduled_input(sid, p, "Check the logs"))
        .await;
    c.frame("session.input", scheduled_input(sid, s, "Check the build"))
        .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        injected_calls(&adapters).is_empty(),
        "{:?}",
        adapters.calls()
    );
    let fu = c.frame("session.input", input(sid, u, "mine")).await;
    adapters
        .wait_for("U into the turn", has_call(inject_call(sid, u)))
        .await;
    adapters.accept_input(sid, u).await;
    assert_eq!(
        ack_of(&mut c, &fu).await["payload"],
        json!({"event_id": u, "joined": true})
    );

    adapters.end_turn(sid).await;
    adapters
        .wait_for("the first run as a turn", has_call(input_call(sid, p)))
        .await;
    adapters.accept_input(sid, p).await;
    adapters.end_turn(sid).await;
    let calls = adapters
        .wait_for("the scheduled run as a turn", has_call(input_call(sid, s)))
        .await;
    let written: Vec<&FakeCall> = calls
        .iter()
        .filter(|c| matches!(c, FakeCall::Input { .. } | FakeCall::Inject { .. }))
        .collect();
    assert_eq!(
        written,
        [
            &input_call(sid, a),
            &inject_call(sid, u),
            &input_call(sid, p),
            &input_call(sid, s)
        ]
    );
    w.stop().await;
}

// SPEC §17.2: a slash command of a person stops the search: a person's input behind it does
// not go past it.
#[tokio::test]
async fn a_persons_input_does_not_pass_a_slash_command() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    adapters.set_injectable(true);
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    let (a, k, u) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
    turn_of(&mut c, &env, &adapters, sid, a).await;

    c.frame("session.input", input(sid, k, "/compact")).await;
    c.frame("session.input", input(sid, u, "mine")).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        injected_calls(&adapters).is_empty(),
        "{:?}",
        adapters.calls()
    );
    adapters.end_turn(sid).await;
    adapters
        .wait_for("the slash command as a turn", has_call(input_call(sid, k)))
        .await;
    w.stop().await;
}

// SPEC §17.2: a turn started by a `send`, or capped to `ask`, takes a person's input; the turn
// of an `hqc_ask` takes nothing, a `send` included (its answer goes to its sender).
#[tokio::test]
async fn what_may_join_goes_into_a_send_turn_and_a_capped_turn_but_not_an_ask_turn() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    adapters.set_injectable(true);
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    start_session(&mut c, &env, sid).await;
    let (s, u, k, v, p, t) = (
        Uuid::now_v7(),
        Uuid::now_v7(),
        Uuid::now_v7(),
        Uuid::now_v7(),
        Uuid::now_v7(),
        Uuid::now_v7(),
    );

    c.frame("session.input", send_input(sid, s, "do X")).await;
    adapters
        .wait_for("the send as a turn", has_call(input_call(sid, s)))
        .await;
    adapters.accept_input(sid, s).await;
    c.frame("session.input", input(sid, u, "and Y")).await;
    adapters
        .wait_for("U into the send's turn", has_call(inject_call(sid, u)))
        .await;
    adapters.accept_input(sid, u).await;
    adapters.end_turn(sid).await;

    c.frame("session.input", capped_input(sid, k, "ask")).await;
    adapters
        .wait_for("the capped input as a turn", has_call(input_call(sid, k)))
        .await;
    adapters.accept_input(sid, k).await;
    c.frame("session.input", input(sid, v, "mine")).await;
    adapters
        .wait_for("V into the capped turn", has_call(inject_call(sid, v)))
        .await;
    adapters.accept_input(sid, v).await;
    adapters.end_turn(sid).await;

    c.frame("session.input", ask_input(sid, p)).await;
    adapters
        .wait_for("the ask as a turn", has_call(input_call(sid, p)))
        .await;
    adapters.accept_input(sid, p).await;
    c.frame("session.input", send_input(sid, t, "FYI")).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        injected_calls(&adapters),
        [inject_call(sid, u), inject_call(sid, v)]
    );
    adapters.end_turn(sid).await;
    adapters
        .wait_for("the send after the ask", has_call(input_call(sid, t)))
        .await;
    w.stop().await;
}

// SPEC §17.2: a `send` whose cap is below the session's own mode does not go into a running
// turn (it would hold the turn's mode down); a person's input goes past it, and a send whose
// cap is the session's mode goes in.
#[tokio::test]
async fn a_send_capped_below_the_session_does_not_join() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    adapters.set_injectable(true);
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    started_in(&mut c, &env, sid, "auto").await;
    let (a, s, u, m) = (
        Uuid::now_v7(),
        Uuid::now_v7(),
        Uuid::now_v7(),
        Uuid::now_v7(),
    );
    c.frame("session.input", input(sid, a, "A")).await;
    adapters
        .wait_for("input A", has_call(input_call(sid, a)))
        .await;
    adapters.accept_input(sid, a).await;

    let mut low = send_input(sid, s, "from a session in ask");
    low["permission_cap"] = json!("ask");
    c.frame("session.input", low).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        injected_calls(&adapters).is_empty(),
        "{:?}",
        adapters.calls()
    );
    c.frame("session.input", input(sid, u, "mine")).await;
    adapters
        .wait_for("U past the capped send", has_call(inject_call(sid, u)))
        .await;
    let mut level = send_input(sid, m, "from a session in auto");
    level["permission_cap"] = json!("auto");
    c.frame("session.input", level).await;
    adapters
        .wait_for("the send of the same mode", has_call(inject_call(sid, m)))
        .await;
    assert_eq!(
        injected_calls(&adapters),
        [inject_call(sid, u), inject_call(sid, m)]
    );
    w.stop().await;
}

/// `session.start` of `sid` in `ask` with the approver flag (SPEC 0.300).
async fn started_with_approver(c: &mut HubConn, env: &Env, sid: Uuid) {
    let mut start = env.start_payload(sid);
    start["permission_mode"] = json!("ask");
    start["approver"] = json!(true);
    c.frame("session.start", start).await;
    c.expect("ack").await;
    state_with_mode(c, sid, "ask").await;
}

/// The `send` of a session in `ask` (cap `ask`) into the running turn of `sid`: whether it
/// went in. A person's input first, as the turn that runs.
async fn ask_send_joins(adapters: &FakeAdapters, c: &mut HubConn, sid: Uuid) -> bool {
    let (a, s) = (Uuid::now_v7(), Uuid::now_v7());
    c.frame("session.input", input(sid, a, "A")).await;
    adapters
        .wait_for("input A", has_call(input_call(sid, a)))
        .await;
    adapters.accept_input(sid, a).await;
    let mut low = send_input(sid, s, "from a session in ask");
    low["permission_cap"] = json!("ask");
    c.frame("session.input", low).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let joined = adapters.calls().contains(&inject_call(sid, s));
    adapters.end_turn(sid).await;
    joined
}

// SPEC 0.300: a session whose requests go to an approver ranks as `auto`: a `send` capped at
// `ask` does not go into its running turn, as in an `auto` session; the runtime still runs in
// `ask` throughout. A session in `ask` without the flag takes the same send in.
#[tokio::test]
async fn an_approver_session_ranks_as_auto_for_joining_a_turn() {
    use PermissionMode::Auto;
    let env = Env::new();
    let adapters = FakeAdapters::new();
    adapters.set_injectable(true);
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let (plain, flagged) = (Uuid::now_v7(), Uuid::now_v7());
    let mut c = hub.accept().await;
    c.handshake().await;

    started_in(&mut c, &env, plain, "ask").await;
    assert!(
        ask_send_joins(&adapters, &mut c, plain).await,
        "a plain session in ask takes a send capped at ask: {:?}",
        adapters.calls()
    );

    started_with_approver(&mut c, &env, flagged).await;
    assert!(
        !ask_send_joins(&adapters, &mut c, flagged).await,
        "{:?}",
        adapters.calls()
    );
    // The capped send ran as a turn of its own, in the raw mode: nothing asked the runtime for
    // `auto`, and the process started in `ask`.
    adapters
        .wait_for("the send as a turn", |calls| {
            calls
                .iter()
                .filter(
                    |c| matches!(c, FakeCall::Input { session_id, .. } if *session_id == flagged),
                )
                .count()
                == 2
        })
        .await;
    assert!(!switches(&adapters.calls()).contains(&Auto));
    assert!(adapters
        .start_modes()
        .iter()
        .all(|(_, m)| *m == PermissionMode::Ask));
    w.stop().await;
}

// SPEC 0.300: the flag arrives on a running session in `session.permission_mode` and in a
// repeated `session.start`; a flag alone with the same mode is a switch (no early exit), and
// asks the runtime for nothing.
#[tokio::test]
async fn the_approver_flag_switches_a_running_session() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    adapters.set_injectable(true);
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let (by_mode, by_start) = (Uuid::now_v7(), Uuid::now_v7());
    let mut c = hub.accept().await;
    c.handshake().await;

    started_in(&mut c, &env, by_mode, "ask").await;
    let id = c
        .frame(
            "session.permission_mode",
            json!({"session_id": by_mode, "permission_mode": "ask", "approver": true}),
        )
        .await;
    ack_of(&mut c, &id).await;
    assert!(
        !ask_send_joins(&adapters, &mut c, by_mode).await,
        "{:?}",
        adapters.calls()
    );

    started_in(&mut c, &env, by_start, "ask").await;
    let mut again = env.start_payload(by_start);
    again["permission_mode"] = json!("ask");
    again["approver"] = json!(true);
    let id = c.frame("session.start", again).await;
    ack_of(&mut c, &id).await;
    // Both frames only record the flag: the runtime is asked for no mode.
    assert!(
        !ask_send_joins(&adapters, &mut c, by_start).await,
        "{:?}",
        adapters.calls()
    );
    assert!(switches(&adapters.calls()).is_empty());
    w.stop().await;
}

/// The next `approval.request` event frame of the hub's connection, as its payload.
async fn request_payload(c: &mut HubConn) -> Value {
    loop {
        let f = c.expect("event").await;
        if f["payload"]["event"]["type"] == "approval.request" {
            return f["payload"]["event"]["payload"].clone();
        }
    }
}

fn request_event(sid: Uuid, request_id: &str) -> AdapterEvent {
    AdapterEvent::Event(agent_event(
        sid,
        EventKind::ApprovalRequest {
            request_id: request_id.into(),
            tool: "Bash".into(),
            description: "ls".into(),
            args_preview: None,
            options: vec![],
            expires_at: None,
            policy_hint: None,
            rule_suggestions: None,
            secret: None,
            reason: None,
            display_name: None,
            human_only: false,
            subagent: None,
            turn_cap: None,
            approver_mode: false,
            ask_rule: false,
            safety_check: false,
            approver: None,
            handover: None,
        },
    ))
}

// SPEC 0.300: every `approval.request` the worker forwards says whether the session has an
// approver and, inside a lowered turn, the cap of that turn.
#[tokio::test]
async fn a_forwarded_request_carries_the_turn_cap_and_the_approver_flag() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let (flagged, plain) = (Uuid::now_v7(), Uuid::now_v7());
    let mut c = hub.accept().await;
    c.handshake().await;
    started_with_approver(&mut c, &env, flagged).await;

    // A turn lowered by a message of another session in `ask`.
    let k = Uuid::now_v7();
    c.frame("session.input", capped_input(flagged, k, "ask"))
        .await;
    adapters
        .wait_for("the capped turn", has_call(input_call(flagged, k)))
        .await;
    adapters.accept_input(flagged, k).await;
    // By its rank (`auto`) the cap holds the session down, which the header shows.
    state_where(&mut c, flagged, |st| {
        st["payload"]["capped_input"] == json!(k)
    })
    .await;
    adapters.emit(flagged, request_event(flagged, "r1")).await;
    let p = request_payload(&mut c).await;
    assert_eq!(
        (&p["turn_cap"], &p["approver_mode"]),
        (&json!("ask"), &json!(true)),
        "{p}"
    );
    adapters.end_turn(flagged).await;

    // A turn of the owner: no cap.
    let o = Uuid::now_v7();
    c.frame("session.input", input(flagged, o, "mine")).await;
    adapters
        .wait_for("the turn of the owner", has_call(input_call(flagged, o)))
        .await;
    adapters.accept_input(flagged, o).await;
    adapters.emit(flagged, request_event(flagged, "r2")).await;
    let p = request_payload(&mut c).await;
    assert!(
        p.get("turn_cap").is_none() && p["approver_mode"] == true,
        "{p}"
    );

    // A session without the flag: no `approver_mode`, a cap all the same.
    started_in(&mut c, &env, plain, "ask").await;
    let k = Uuid::now_v7();
    c.frame("session.input", capped_input(plain, k, "auto"))
        .await;
    adapters
        .wait_for("the capped turn", has_call(input_call(plain, k)))
        .await;
    adapters.accept_input(plain, k).await;
    adapters.emit(plain, request_event(plain, "r3")).await;
    let p = request_payload(&mut c).await;
    assert!(
        p.get("approver_mode").is_none() && p["turn_cap"] == "auto",
        "{p}"
    );
    w.stop().await;
}

// SPEC 0.300: the denial of an approver session carries its mark before the text; a denial
// without text and an answer of the owner are as they were.
#[tokio::test]
async fn an_approvers_denial_text_is_marked() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    start_session(&mut c, &env, sid).await;
    for (request_id, extra) in [
        (
            "r1",
            json!({"message": "not this directory", "approver": "ops/approver"}),
        ),
        ("r2", json!({"approver": "ops/approver"})),
        ("r3", json!({"message": "owner's words"})),
    ] {
        let mut payload = json!({"session_id": sid, "request_id": request_id, "option_id": "deny"});
        for (k, v) in extra.as_object().unwrap() {
            payload[k] = v.clone();
        }
        let fr = c.frame("approval.response", payload).await;
        ack_of(&mut c, &fr).await;
    }
    let answers: Vec<(String, Option<String>)> = adapters
        .calls()
        .into_iter()
        .filter_map(|c| match c {
            FakeCall::Approval {
                request_id,
                message,
                ..
            } => Some((request_id, message)),
            _ => None,
        })
        .collect();
    assert_eq!(
        answers,
        [
            (
                "r1".to_string(),
                Some("[approver session ops/approver] not this directory".to_string())
            ),
            ("r2".to_string(), None),
            ("r3".to_string(), Some("owner's words".to_string())),
        ]
    );
    w.stop().await;
}

// SPEC 0.302, §17.2: an `hqc_ask` whose cap is below the session's own mode does not join a
// running turn either (it would hold the turn's mode down); a person's input goes past it, and
// an ask whose cap is the session's mode goes in.
#[tokio::test]
async fn an_ask_capped_below_the_session_does_not_join() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    adapters.set_injectable(true);
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    started_in(&mut c, &env, sid, "auto").await;
    let (a, p, u, m) = (
        Uuid::now_v7(),
        Uuid::now_v7(),
        Uuid::now_v7(),
        Uuid::now_v7(),
    );
    c.frame("session.input", input(sid, a, "A")).await;
    adapters
        .wait_for("input A", has_call(input_call(sid, a)))
        .await;
    adapters.accept_input(sid, a).await;

    let mut low = ask_input(sid, p);
    low["permission_cap"] = json!("ask");
    c.frame("session.input", low).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        injected_calls(&adapters).is_empty(),
        "{:?}",
        adapters.calls()
    );
    c.frame("session.input", input(sid, u, "mine")).await;
    adapters
        .wait_for("U past the capped ask", has_call(inject_call(sid, u)))
        .await;
    let mut level = ask_input(sid, m);
    level["permission_cap"] = json!("auto");
    c.frame("session.input", level).await;
    adapters
        .wait_for("the ask of the same mode", has_call(inject_call(sid, m)))
        .await;
    assert_eq!(
        injected_calls(&adapters),
        [inject_call(sid, u), inject_call(sid, m)]
    );
    w.stop().await;
}

// SPEC §17.2: a `send` joins only while the runtime is confirmed at or below its cap: an owner's
// switch the runtime has not confirmed (or refused) leaves the turn above it.
#[tokio::test]
async fn a_send_does_not_join_while_the_runtime_is_above_its_cap() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    adapters.set_injectable(true);
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    started_in(&mut c, &env, sid, "auto").await;
    let (a, s, u) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
    c.frame("session.input", input(sid, a, "A")).await;
    adapters
        .wait_for("input A", has_call(input_call(sid, a)))
        .await;
    adapters.accept_input(sid, a).await;

    // The owner lowers the session to ask; the fake runtime never confirms it.
    c.frame(
        "session.permission_mode",
        json!({"session_id": sid, "permission_mode": "ask"}),
    )
    .await;
    c.expect("ack").await;
    adapters
        .wait_for(
            "the switch to ask",
            has_call(FakeCall::PermissionMode(sid, PermissionMode::Ask)),
        )
        .await;
    let mut low = send_input(sid, s, "from a session in ask");
    low["permission_cap"] = json!("ask");
    c.frame("session.input", low).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        injected_calls(&adapters).is_empty(),
        "{:?}",
        adapters.calls()
    );
    // A person's input is not held by the runtime's mode.
    c.frame("session.input", input(sid, u, "mine")).await;
    adapters
        .wait_for("U past the send", has_call(inject_call(sid, u)))
        .await;
    w.stop().await;
}

// SPEC §17.2: a `send` that becomes the next turn (the runtime ran it by itself) keeps its cap:
// the owner's raise during that turn stays at it, as for a send that waited in the queue.
#[tokio::test]
async fn a_carried_send_keeps_its_cap_on_the_turn() {
    use PermissionMode::{AllowAll, Auto};
    let env = Env::new();
    let adapters = FakeAdapters::new();
    adapters.set_injectable(true);
    let mut hub = FakeHub::start().await;
    let cfg = hqc_worker::config::Config::parse(&format!(
        "{}[permissions]\nallow_all = true\n",
        env.config_toml(&hub.url())
    ))
    .unwrap();
    let w = start_worker_with(&env, cfg, &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    started_in(&mut c, &env, sid, "auto").await;
    let (a, s) = (Uuid::now_v7(), Uuid::now_v7());
    c.frame("session.input", input(sid, a, "A")).await;
    adapters
        .wait_for("input A", has_call(input_call(sid, a)))
        .await;
    adapters.accept_input(sid, a).await;

    let mut capped = send_input(sid, s, "from a session in auto");
    capped["permission_cap"] = json!("auto");
    c.frame("session.input", capped).await;
    adapters
        .wait_for("the send into the turn", has_call(inject_call(sid, s)))
        .await;
    // The runtime ends the turn and runs the send by itself.
    adapters.end_turn_carrying(sid, vec![s], vec![]).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    c.frame(
        "session.permission_mode",
        json!({"session_id": sid, "permission_mode": "allow_all"}),
    )
    .await;
    c.expect("ack").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let calls = adapters.calls();
    assert!(
        !calls.contains(&FakeCall::PermissionMode(sid, AllowAll)),
        "{calls:?}"
    );
    assert!(switches(&calls).iter().all(|m| *m <= Auto), "{calls:?}");
    w.stop().await;
}

// SPEC §17.2, T39: a send that joined a capped turn and becomes the next turn runs it in its own
// mode (the lower of its cap and the session's), not in the one the turn before left: the
// runtime is switched up and the hub learns the turn is no longer held by the cap.
#[tokio::test]
async fn a_carried_send_after_a_capped_turn_runs_in_its_own_mode() {
    use PermissionMode::{Ask, Auto};
    let env = Env::new();
    let adapters = FakeAdapters::new();
    adapters.set_injectable(true);
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    started_in(&mut c, &env, sid, "auto").await;
    let (s1, s2) = (Uuid::now_v7(), Uuid::now_v7());

    // T0: a send from a session in ask; the runtime is lowered to ask for it.
    let mut first = send_input(sid, s1, "from a session in ask");
    first["permission_cap"] = json!("ask");
    c.frame("session.input", first).await;
    adapters
        .wait_for(
            "the switch to ask",
            has_call(FakeCall::PermissionMode(sid, Ask)),
        )
        .await;
    adapters.emit(sid, AdapterEvent::PermissionMode(Ask)).await;
    adapters
        .wait_for("S1 as a turn", has_call(input_call(sid, s1)))
        .await;
    state_where(&mut c, sid, |st| st["payload"]["capped_input"] == json!(s1)).await;
    adapters.accept_input(sid, s1).await;

    // A send from a session in auto joins it (the runtime is at ask, below the cap).
    let mut second = send_input(sid, s2, "from a session in auto");
    second["permission_cap"] = json!("auto");
    c.frame("session.input", second).await;
    adapters
        .wait_for("S2 into the turn", has_call(inject_call(sid, s2)))
        .await;
    c.skipped.clear();
    // The runtime ends the turn and runs S2 by itself.
    adapters.end_turn_carrying(sid, vec![s2], vec![]).await;
    let calls = adapters
        .wait_for(
            "the switch up to auto",
            has_call(FakeCall::PermissionMode(sid, Auto)),
        )
        .await;
    assert_eq!(switches(&calls), [Ask, Auto]);
    let st = state_where(&mut c, sid, |st| {
        st["payload"].get("capped_input").is_none()
    })
    .await;
    assert!(st["payload"].get("capped_input").is_none(), "{st}");
    w.stop().await;
}

// SPEC §17.2: a run of a schedule (`schedule_id`) and a slash command do not go into a running
// turn: each waits for its end and runs as a turn of its own.
#[tokio::test]
async fn scheduled_runs_and_slash_commands_wait_for_the_end_of_the_turn() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    adapters.set_injectable(true);
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    let (a, s, k) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
    turn_of(&mut c, &env, &adapters, sid, a).await;

    let mut scheduled = input(sid, s, "Check the build");
    scheduled["schedule_id"] = json!(Uuid::now_v7());
    c.frame("session.input", scheduled).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        injected_calls(&adapters).is_empty(),
        "{:?}",
        adapters.calls()
    );
    adapters.end_turn(sid).await;
    adapters
        .wait_for("the scheduled run as a turn", has_call(input_call(sid, s)))
        .await;
    adapters.accept_input(sid, s).await;

    c.frame("session.input", input(sid, k, "/compact")).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        injected_calls(&adapters).is_empty(),
        "{:?}",
        adapters.calls()
    );
    adapters.end_turn(sid).await;
    adapters
        .wait_for("the slash command as a turn", has_call(input_call(sid, k)))
        .await;
    w.stop().await;
}

// SPEC §17.2: while the runtime asks (an open permission request), the input waits; the
// answer lets it into the turn.
#[tokio::test]
async fn input_waiting_for_an_answer_goes_into_the_turn_after_it() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    let (a, b) = (Uuid::now_v7(), Uuid::now_v7());
    turn_of(&mut c, &env, &adapters, sid, a).await;
    // An approval is open: the runtime takes nothing now.
    c.frame("session.input", input(sid, b, "B")).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!adapters.calls().contains(&inject_call(sid, b)));
    adapters.set_injectable(true);
    let fr = c
        .frame(
            "approval.response",
            json!({"session_id": sid, "request_id": "r1", "option_id": "once"}),
        )
        .await;
    ack_of(&mut c, &fr).await;
    adapters
        .wait_for("B into the turn", has_call(inject_call(sid, b)))
        .await;
    w.stop().await;
}

// SPEC §17.2: the turn ends without taking what was written into it. The first input it
// carries becomes the next turn (the runtime runs it by itself: not handed again, plain ack);
// one the runtime will not take (`dropped`) goes back to the queue and runs as a turn of its
// own.
#[tokio::test]
async fn carried_input_becomes_the_turn_and_the_rest_goes_back() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    adapters.set_injectable(true);
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    let (a, b, d) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
    turn_of(&mut c, &env, &adapters, sid, a).await;
    let fb = c.frame("session.input", input(sid, b, "B")).await;
    adapters
        .wait_for("B into the turn", has_call(inject_call(sid, b)))
        .await;
    let fd = c.frame("session.input", input(sid, d, "D")).await;
    adapters
        .wait_for("D into the turn", has_call(inject_call(sid, d)))
        .await;

    adapters.end_turn_carrying(sid, vec![b], vec![d]).await;
    // D is dropped: back to the queue; B's turn runs, so D goes into it.
    adapters
        .wait_for("D written again", |c| {
            c.iter().filter(|c| **c == inject_call(sid, d)).count() == 2
        })
        .await;
    adapters.accept_input(sid, b).await;
    assert_eq!(
        ack_of(&mut c, &fb).await["payload"],
        json!({"event_id": b}),
        "B is its turn's input"
    );
    // Dropped again, with no turn after it: D runs as a turn of its own.
    adapters.end_turn_carrying(sid, vec![], vec![d]).await;
    adapters
        .wait_for("D as a turn", has_call(input_call(sid, d)))
        .await;
    adapters.accept_input(sid, d).await;
    assert_eq!(ack_of(&mut c, &fd).await["payload"], json!({"event_id": d}));
    let calls = adapters.calls();
    assert!(!calls.contains(&input_call(sid, b)), "{calls:?}");
    w.stop().await;
}

// SPEC §17.2: what the runtime drops after the person's Stop (Claude Code cancels a carried
// input on a second Stop) was cancelled by them: it fails, not retryable, instead of running
// again; dropped without a Stop it goes back to the queue (above). A stop with no `quiet` (a
// pause's) marks nothing and writes nothing into the agent's history (SPEC 0.231).
#[tokio::test]
async fn input_dropped_after_a_stop_fails() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    adapters.set_injectable(true);
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    let (a, b, q) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
    turn_of(&mut c, &env, &adapters, sid, a).await;
    let fb = c.frame("session.input", input(sid, b, "B")).await;
    adapters
        .wait_for("B into the turn", has_call(inject_call(sid, b)))
        .await;
    // A run of a schedule does not join the turn: it waits in the queue, and a plain stop leaves
    // it there.
    c.frame("session.input", scheduled_input(sid, q, "Check the build"))
        .await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let fs = c.frame("session.stop", json!({"session_id": sid})).await;
    assert_eq!(ack_of(&mut c, &fs).await["id"], fs.as_str());
    adapters.end_turn_carrying(sid, vec![], vec![b]).await;
    let err = loop {
        let f = c.expect("error").await;
        if f["id"] == fb.as_str() {
            break f;
        }
    };
    assert_eq!(err["payload"]["retryable"], false, "{err}");
    // The run runs as the next turn, in the order it waited; nothing is written quiet.
    adapters
        .wait_for("the run as a turn", has_call(input_call(sid, q)))
        .await;
    let calls = adapters.calls();
    assert!(!calls.contains(&input_call(sid, b)), "{calls:?}");
    assert!(calls.contains(&FakeCall::Stop(sid)), "{calls:?}");
    assert!(
        !calls
            .iter()
            .any(|c| matches!(c, FakeCall::InputQuiet { .. } | FakeCall::StopQuiet(_))),
        "{calls:?}"
    );
    assert_eq!(
        calls.iter().filter(|c| **c == inject_call(sid, b)).count(),
        1,
        "{calls:?}"
    );
    w.stop().await;
}

// SPEC 0.231: a Stop ends the turn and writes everything that waited into the agent's history
// without a turn, in the order the hub made the inputs (`event_id`): what the runtime dropped
// (B and D, written into the turn), the queue (a run of a schedule P). A slash command K fails: it is
// no text for the history. Each is acked `quiet` when the runtime has taken it, and a resent one
// is acked `quiet` again; an input of the next moment is a turn of its own, written at once.
#[tokio::test]
async fn what_waits_at_a_stop_is_written_quiet() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    adapters.set_injectable(true);
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    // Made in this order: the hub's creation order.
    let (a, b, p, d, k, n) = (
        Uuid::now_v7(),
        Uuid::now_v7(),
        Uuid::now_v7(),
        Uuid::now_v7(),
        Uuid::now_v7(),
        Uuid::now_v7(),
    );
    turn_of(&mut c, &env, &adapters, sid, a).await;
    let fb = c.frame("session.input", input(sid, b, "B")).await;
    adapters
        .wait_for("B into the turn", has_call(inject_call(sid, b)))
        .await;
    // A run of a schedule does not join the turn: it waits in the queue; D joins past it.
    let fp = c
        .frame("session.input", scheduled_input(sid, p, "Check the build"))
        .await;
    let fd = c.frame("session.input", input(sid, d, "D")).await;
    adapters
        .wait_for("D into the turn", has_call(inject_call(sid, d)))
        .await;
    let fk = c.frame("session.input", input(sid, k, "/compact")).await;
    tokio::time::sleep(Duration::from_millis(200)).await;

    let fs = c
        .frame("session.stop", json!({"session_id": sid, "quiet": true}))
        .await;
    assert_eq!(ack_of(&mut c, &fs).await["id"], fs.as_str());
    // The runtime cancelled what it held, in the order it was written.
    adapters.end_turn_carrying(sid, vec![], vec![b, d]).await;
    let calls = adapters
        .wait_for("the three written quiet", |c| {
            c.iter()
                .filter(|c| matches!(c, FakeCall::InputQuiet { .. }))
                .count()
                == 3
        })
        .await;
    let quiet: Vec<&FakeCall> = calls
        .iter()
        .filter(|c| matches!(c, FakeCall::InputQuiet { .. }))
        .collect();
    assert_eq!(
        quiet,
        [
            &quiet_call(sid, b),
            &quiet_call(sid, p),
            &quiet_call(sid, d)
        ]
    );
    assert!(!calls.contains(&input_call(sid, p)), "{calls:?}");
    // The slash command fails, not retryable.
    // (It failed when the Stop came, so its error may already be among the frames skipped.)
    let err = match c.skipped.iter().position(|f| f["id"] == fk.as_str()) {
        Some(i) => c.skipped.remove(i),
        None => loop {
            let f = c.expect("error").await;
            if f["id"] == fk.as_str() {
                break f;
            }
        },
    };
    assert_eq!(err["payload"]["retryable"], false, "{err}");
    assert_eq!(err["payload"]["message"], "cancelled by Stop", "{err}");
    assert!(!calls.contains(&quiet_call(sid, k)), "{calls:?}");

    // A new input waits for the acks: the CLI takes a "next" line before a "later" one, so
    // written now it would run before the quiet lines.
    let fnew = c.frame("session.input", input(sid, n, "N")).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        !adapters.calls().contains(&input_call(sid, n)),
        "{:?}",
        adapters.calls()
    );
    adapters.quiet_taken(sid, vec![b, p, d]).await;
    for (f, e) in [(&fb, b), (&fp, p), (&fd, d)] {
        assert_eq!(
            ack_of(&mut c, f).await["payload"],
            json!({"event_id": e, "quiet": true})
        );
    }
    adapters
        .wait_for("N as a turn after them", has_call(input_call(sid, n)))
        .await;
    adapters.accept_input(sid, n).await;
    assert_eq!(
        ack_of(&mut c, &fnew).await["payload"],
        json!({"event_id": n})
    );
    // The hub resends B (as after a reconnect): acked quiet again, not written again.
    let fb2 = c.frame("session.input", input(sid, b, "B")).await;
    assert_eq!(
        ack_of(&mut c, &fb2).await["payload"],
        json!({"event_id": b, "quiet": true})
    );
    assert_eq!(
        adapters
            .calls()
            .iter()
            .filter(|c| **c == quiet_call(sid, b))
            .count(),
        1
    );
    w.stop().await;
}

/// Stop with B waiting; the runtime drops B at the end of the turn and B is written quiet, not
/// yet taken. Returns the frame of B's input.
async fn stopped_with_quiet_out(
    c: &mut HubConn,
    env: &Env,
    adapters: &FakeAdapters,
    sid: Uuid,
    b: Uuid,
) -> String {
    let a = Uuid::now_v7();
    turn_of(c, env, adapters, sid, a).await;
    let fb = c.frame("session.input", input(sid, b, "B")).await;
    adapters
        .wait_for("B into the turn", has_call(inject_call(sid, b)))
        .await;
    let fs = c
        .frame("session.stop", json!({"session_id": sid, "quiet": true}))
        .await;
    assert_eq!(ack_of(c, &fs).await["id"], fs.as_str());
    adapters.end_turn_carrying(sid, vec![], vec![b]).await;
    adapters
        .wait_for("B quiet", has_call(quiet_call(sid, b)))
        .await;
    fb
}

/// An input the hub asked to write without a turn (`session.input.quiet`, SPEC 0.303).
fn quiet_input(sid: Uuid, eid: Uuid, text: &str) -> Value {
    let mut v = input(sid, eid, text);
    v["quiet"] = json!(true);
    v
}

// SPEC 0.303: an input the hub marks quiet (the owner's 👌) is written into the history at once
// when the agent is idle, acked `quiet` once the runtime took it, and opens no turn; the input
// after it is a turn of its own.
#[tokio::test]
async fn a_quiet_input_is_written_at_once_when_the_agent_is_idle() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    adapters.set_injectable(true);
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    let (a, q, n) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
    turn_of(&mut c, &env, &adapters, sid, a).await;
    adapters.end_turn(sid).await;
    let fq = c.frame("session.input", quiet_input(sid, q, "👌")).await;
    let calls = adapters
        .wait_for("the quiet write", has_call(quiet_call(sid, q)))
        .await;
    assert!(!calls.contains(&input_call(sid, q)), "{calls:?}");
    adapters.quiet_taken(sid, vec![q]).await;
    assert_eq!(
        ack_of(&mut c, &fq).await["payload"],
        json!({"event_id": q, "quiet": true})
    );
    // The next input is a turn.
    let fnew = c.frame("session.input", input(sid, n, "N")).await;
    adapters
        .wait_for("N as a turn", has_call(input_call(sid, n)))
        .await;
    adapters.accept_input(sid, n).await;
    assert_eq!(
        ack_of(&mut c, &fnew).await["payload"],
        json!({"event_id": n})
    );
    w.stop().await;
}

// SPEC 0.303: during a turn of ours a quiet input is not written into it, nor by Send now: it
// waits, an input sent after it still joins the turn, and the quiet one is written once the turn
// ended.
#[tokio::test]
async fn a_quiet_input_waits_for_the_end_of_our_turn_and_does_not_hold_back_the_next_input() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    adapters.set_injectable(true);
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    let (a, q, b) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
    turn_of(&mut c, &env, &adapters, sid, a).await;
    let fq = c.frame("session.input", quiet_input(sid, q, "👌")).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let calls = adapters.calls();
    assert!(
        !calls.contains(&quiet_call(sid, q)) && !calls.contains(&inject_call(sid, q)),
        "{calls:?}"
    );
    // Send now does not write it into the turn: it runs no turn.
    c.frame("session.input_now", input_ref("n-q", sid, q)).await;
    assert_eq!(c.expect("error").await["payload"]["code"], "not_now");
    assert!(!adapters.calls().contains(&inject_now_call(sid, q)));
    // An ordinary input after it joins the turn, past the waiting quiet one.
    c.frame("session.input", input(sid, b, "B")).await;
    adapters
        .wait_for("B into the turn", has_call(inject_call(sid, b)))
        .await;
    assert!(!adapters.calls().contains(&quiet_call(sid, q)));
    adapters.end_turn(sid).await;
    adapters
        .wait_for(
            "the quiet write after the turn",
            has_call(quiet_call(sid, q)),
        )
        .await;
    assert!(!adapters.calls().contains(&inject_call(sid, q)));
    adapters.quiet_taken(sid, vec![q]).await;
    assert_eq!(
        ack_of(&mut c, &fq).await["payload"],
        json!({"event_id": q, "quiet": true})
    );
    w.stop().await;
}

// SPEC 0.303: while the runtime runs a turn of its own a quiet input waits in the queue, as
// during a turn of ours: an ordinary input after it is handed and joins that turn, and the quiet
// one is written once that turn ended.
#[tokio::test]
async fn a_quiet_input_waits_for_the_runtimes_own_turn_and_an_input_after_it_joins() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    adapters.set_injectable(true);
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    let (a, q, b) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
    turn_of(&mut c, &env, &adapters, sid, a).await;
    adapters.set_own_turn(true);
    adapters.end_turn(sid).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let fq = c.frame("session.input", quiet_input(sid, q, "👌")).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!adapters.calls().contains(&quiet_call(sid, q)));
    // An ordinary input is handed to the runtime's turn and acked joined.
    let fb = c.frame("session.input", input(sid, b, "B")).await;
    adapters
        .wait_for("B given", has_call(input_call(sid, b)))
        .await;
    adapters.accept_input_joined(sid, b).await;
    assert_eq!(
        ack_of(&mut c, &fb).await["payload"],
        json!({"event_id": b, "joined": true})
    );
    assert!(!adapters.calls().contains(&quiet_call(sid, q)));
    // The turn ends: the quiet input is written, taken and acked quiet.
    adapters.set_own_turn(false);
    adapters.end_turn(sid).await;
    adapters
        .wait_for("the quiet write", has_call(quiet_call(sid, q)))
        .await;
    adapters.quiet_taken(sid, vec![q]).await;
    assert_eq!(
        ack_of(&mut c, &fq).await["payload"],
        json!({"event_id": q, "quiet": true})
    );
    w.stop().await;
}

// SPEC 0.303: into a session whose agent was stopped the worker starts the agent and writes the
// quiet input without a turn.
#[tokio::test]
async fn a_quiet_input_into_a_stopped_session_starts_the_agent_and_is_written_quiet() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    adapters.set_injectable(true);
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    let (a, q) = (Uuid::now_v7(), Uuid::now_v7());
    turn_of(&mut c, &env, &adapters, sid, a).await;
    adapters.end_turn(sid).await;
    let fk = c.frame("session.kill", json!({"session_id": sid})).await;
    assert_eq!(ack_of(&mut c, &fk).await["id"], fk.as_str());
    let fq = c.frame("session.input", quiet_input(sid, q, "👌")).await;
    let calls = adapters
        .wait_for("the quiet write", has_call(quiet_call(sid, q)))
        .await;
    assert!(!calls.contains(&input_call(sid, q)), "{calls:?}");
    assert!(
        calls.iter().any(|c| matches!(c, FakeCall::Resume(_))),
        "the agent was started again: {calls:?}"
    );
    adapters.quiet_taken(sid, vec![q]).await;
    assert_eq!(
        ack_of(&mut c, &fq).await["payload"],
        json!({"event_id": q, "quiet": true})
    );
    w.stop().await;
}

// SPEC 0.303: a process started again while a 👌 waits in front of a capped input starts in that
// input's mode: the 👌 runs no turn, so the mode follows the next input that does.
#[tokio::test]
async fn a_process_started_behind_a_quiet_input_takes_the_mode_of_the_capped_one() {
    use PermissionMode::{Ask, Auto};
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    started_in(&mut c, &env, sid, "auto").await;
    let (a, q, e) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
    c.frame("session.input", input(sid, a, "A")).await;
    adapters
        .wait_for("input A", has_call(input_call(sid, a)))
        .await;
    adapters.accept_input(sid, a).await;
    // During the turn the 👌 and a capped input wait, in this order.
    c.frame("session.input", quiet_input(sid, q, "👌")).await;
    c.frame("session.input", capped_input(sid, e, "ask")).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    // The process dies mid-turn; the next one starts for what waits.
    adapters
        .emit(sid, AdapterEvent::Exited { error: None })
        .await;
    adapters
        .wait_for("started again", |c| {
            c.iter().any(|c| matches!(c, FakeCall::Resume(_)))
        })
        .await;
    assert_eq!(adapters.start_modes(), [(sid, Auto), (sid, Ask)]);
    w.stop().await;
}

// SPEC 0.303: a capped turn that ends while a 👌 and another capped input wait, in this order,
// does not raise the runtime to the session's mode in between: the 👌 runs no turn.
#[tokio::test]
async fn a_quiet_input_in_front_of_a_capped_one_keeps_the_capped_mode() {
    use PermissionMode::{Ask, Auto};
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    started_in(&mut c, &env, sid, "auto").await;
    c.frame("session.kill", json!({"session_id": sid})).await;
    adapters.wait_for("kill", |c| ends(c, sid) > 0).await;
    let (e1, q, e2) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
    c.frame("session.input", capped_input(sid, e1, "ask")).await;
    adapters
        .wait_for("capped input", has_call(input_call(sid, e1)))
        .await;
    adapters.accept_input(sid, e1).await;
    c.frame("session.input", quiet_input(sid, q, "👌")).await;
    c.frame("session.input", capped_input(sid, e2, "ask")).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    adapters.end_turn(sid).await;
    adapters
        .wait_for("the quiet write", has_call(quiet_call(sid, q)))
        .await;
    adapters.quiet_taken(sid, vec![q]).await;
    adapters
        .wait_for("the second capped input", has_call(input_call(sid, e2)))
        .await;
    assert_eq!(adapters.start_modes(), [(sid, Auto), (sid, Ask)]);
    assert_eq!(switches(&adapters.calls()), []);
    w.stop().await;
}

// SPEC 0.231: the process of a Stop's quiet lines dies before the runtime took them: they go
// back to the queue and the next process gets them quiet again.
#[tokio::test]
async fn quiet_lines_not_taken_when_the_process_dies_are_written_again() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    adapters.set_injectable(true);
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    let b = Uuid::now_v7();
    let fb = stopped_with_quiet_out(&mut c, &env, &adapters, sid, b).await;

    adapters
        .emit(sid, AdapterEvent::Exited { error: None })
        .await;
    adapters
        .wait_for("B quiet again", |c| {
            c.iter().filter(|c| **c == quiet_call(sid, b)).count() == 2
        })
        .await;
    adapters.quiet_taken(sid, vec![b]).await;
    assert_eq!(
        ack_of(&mut c, &fb).await["payload"],
        json!({"event_id": b, "quiet": true})
    );
    w.stop().await;
}

// SPEC 0.231: a quiet line the runtime drops is written again, and is acked once taken.
#[tokio::test]
async fn a_quiet_line_the_runtime_drops_is_written_again() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    adapters.set_injectable(true);
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    let b = Uuid::now_v7();
    let fb = stopped_with_quiet_out(&mut c, &env, &adapters, sid, b).await;

    adapters.quiet_cancelled(sid, b).await;
    adapters
        .wait_for("B quiet again", |c| {
            c.iter().filter(|c| **c == quiet_call(sid, b)).count() == 2
        })
        .await;
    adapters.quiet_taken(sid, vec![b]).await;
    assert_eq!(
        ack_of(&mut c, &fb).await["payload"],
        json!({"event_id": b, "quiet": true})
    );
    w.stop().await;
}

// SPEC 0.231: the Stop of a turn that was lost with its process (killed) does not outlive it:
// what the runtime drops at the end of the next process's turn is a turn again, not quiet.
#[tokio::test]
async fn a_stop_does_not_outlive_the_process_it_was_for() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    adapters.set_injectable(true);
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    let a = Uuid::now_v7();
    turn_of(&mut c, &env, &adapters, sid, a).await;
    let fs = c
        .frame("session.stop", json!({"session_id": sid, "quiet": true}))
        .await;
    assert_eq!(ack_of(&mut c, &fs).await["id"], fs.as_str());
    let fk = c.frame("session.kill", json!({"session_id": sid})).await;
    assert_eq!(ack_of(&mut c, &fk).await["id"], fk.as_str());
    adapters.wait_for("the kill", |c| ends(c, sid) > 0).await;

    // A new process, a turn, a message into it that the runtime drops.
    let (x, b) = (Uuid::now_v7(), Uuid::now_v7());
    c.frame("session.input", input(sid, x, "X")).await;
    adapters.wait_for("X", has_call(input_call(sid, x))).await;
    adapters.accept_input(sid, x).await;
    c.frame("session.input", input(sid, b, "B")).await;
    adapters
        .wait_for("B into the turn", has_call(inject_call(sid, b)))
        .await;
    adapters.end_turn_carrying(sid, vec![], vec![b]).await;
    adapters
        .wait_for("B again, as a turn", has_call(input_call(sid, b)))
        .await;
    assert!(
        !adapters.calls().contains(&quiet_call(sid, b)),
        "{:?}",
        adapters.calls()
    );
    w.stop().await;
}

// SPEC 0.231: a Stop while the runtime runs a turn it started by itself: what the runtime drops
// at its end, a message typed meanwhile and one written past it, goes quiet, in order.
#[tokio::test]
async fn a_stop_in_the_runtimes_own_turn_writes_what_waits_quiet() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    adapters.set_injectable(true);
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    start_session(&mut c, &env, sid).await;
    adapters.set_own_turn(true);
    let (b, d) = (Uuid::now_v7(), Uuid::now_v7());
    c.frame("session.input", input(sid, b, "B")).await;
    adapters.wait_for("B", has_call(input_call(sid, b))).await;
    c.frame("session.input", input(sid, d, "D")).await;
    adapters
        .wait_for("D into the turn", has_call(inject_call(sid, d)))
        .await;
    let fs = c
        .frame("session.stop", json!({"session_id": sid, "quiet": true}))
        .await;
    assert_eq!(ack_of(&mut c, &fs).await["id"], fs.as_str());
    adapters.set_own_turn(false);
    // The Stop cancelled both lines at the CLI, B (which opened no turn of ours) and D.
    adapters.end_turn_carrying(sid, vec![], vec![b, d]).await;
    let calls = adapters
        .wait_for("both quiet", |c| {
            c.iter()
                .filter(|c| matches!(c, FakeCall::InputQuiet { .. }))
                .count()
                == 2
        })
        .await;
    let quiet: Vec<&FakeCall> = calls
        .iter()
        .filter(|c| matches!(c, FakeCall::InputQuiet { .. }))
        .collect();
    assert_eq!(quiet, [&quiet_call(sid, b), &quiet_call(sid, d)]);
    w.stop().await;
}

/// The `error` answering frame `id`, already read or next.
async fn error_of(c: &mut HubConn, id: &str) -> Value {
    if let Some(i) = c.skipped.iter().position(|f| f["id"] == id) {
        return c.skipped.remove(i);
    }
    loop {
        let f = c.expect("error").await;
        if f["id"] == id {
            return f;
        }
    }
}

/// The note an agent gets for an input dropped at the owner's Stop because of its cap.
fn dropped_note(what: &str) -> String {
    format!(
        "[hqc] {what} was dropped at the owner's Stop because of a permission \
         conflict: it may run only in a permission mode below Allow all. Its text is not shown."
    )
}

/// The reason the frame of an input dropped at the owner's Stop fails with.
const DROPPED_AT_STOP: &str =
    "dropped at Stop: it may run only in a permission mode below Allow all";

/// A capped input `v` that waits in the queue of a session in `auto` while a turn runs, at the
/// owner's Stop: the error its frame gets, and the text of the one note written quiet after the
/// turn ended (the input itself is neither written nor run).
async fn capped_input_at_a_stop(
    c: &mut HubConn,
    env: &Env,
    adapters: &FakeAdapters,
    v: Value,
) -> (Value, String) {
    let sid = Uuid::now_v7();
    let (a, e) = (
        Uuid::now_v7(),
        v["event_id"].as_str().unwrap().parse().unwrap(),
    );
    started_in(c, env, sid, "auto").await;
    let mut a_in = input(sid, a, "A");
    a_in["human"] = json!(true);
    c.frame("session.input", a_in).await;
    adapters
        .wait_for("input A", has_call(input_call(sid, a)))
        .await;
    adapters.accept_input(sid, a).await;
    assert_eq!(c.expect("ack").await["payload"], json!({"event_id": a}));
    let mut v = v;
    v["session_id"] = json!(sid);
    let fe = c.frame("session.input", v).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let fs = c
        .frame("session.stop", json!({"session_id": sid, "quiet": true}))
        .await;
    assert_eq!(ack_of(c, &fs).await["id"], fs.as_str());
    adapters.end_turn(sid).await;
    let calls = adapters
        .wait_for("the note quiet", |c| {
            c.iter()
                .any(|c| matches!(c, FakeCall::InputQuiet { session_id, .. } if *session_id == sid))
        })
        .await;
    let quiet: Vec<&FakeCall> = calls
        .iter()
        .filter(|c| matches!(c, FakeCall::InputQuiet { session_id, .. } if *session_id == sid))
        .collect();
    assert_eq!(quiet.len(), 1, "{calls:?}");
    assert!(!calls.contains(&quiet_call(sid, e)), "{calls:?}");
    assert!(!calls.contains(&input_call(sid, e)), "{calls:?}");
    let FakeCall::InputQuiet { event_id, .. } = quiet[0] else {
        unreachable!()
    };
    let note = adapters
        .inputs()
        .into_iter()
        .find(|(i, _)| i.event_id == *event_id)
        .unwrap()
        .0;
    assert!(note.peer.is_none() && note.peer_prefix.is_empty() && note.permission_cap.is_none());
    let err = error_of(c, &fe).await;
    (err, note.text)
}

// SPEC 0.231: an input with a cap below `allow_all` (here below the session's mode too) that waits
// at the owner's Stop is not written into the history (the owner's next turn, in a higher mode,
// would see it unhandled there): its frame fails, and the agent gets a quiet note of its own, after
// the quiet inputs, that the session sent a message and it was dropped, without its text. The note
// has no frame, so it is acked nowhere, and a normal input waits for it like for any quiet line.
#[tokio::test]
async fn a_stop_drops_the_capped_send_that_waits_and_tells_the_agent() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    adapters.set_injectable(true);
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    let (a, b, s, n) = (
        Uuid::now_v7(),
        Uuid::now_v7(),
        Uuid::now_v7(),
        Uuid::now_v7(),
    );
    started_in(&mut c, &env, sid, "auto").await;
    c.frame("session.input", input(sid, a, "A")).await;
    adapters
        .wait_for("input A", has_call(input_call(sid, a)))
        .await;
    adapters.accept_input(sid, a).await;
    assert_eq!(c.expect("ack").await["payload"], json!({"event_id": a}));
    let fb = c.frame("session.input", input(sid, b, "B")).await;
    adapters
        .wait_for("B into the turn", has_call(inject_call(sid, b)))
        .await;
    let mut send = send_input(sid, s, "SECRET TEXT");
    send["permission_cap"] = json!("ask");
    let fsend = c.frame("session.input", send).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let fstop = c
        .frame("session.stop", json!({"session_id": sid, "quiet": true}))
        .await;
    assert_eq!(ack_of(&mut c, &fstop).await["id"], fstop.as_str());
    adapters.end_turn_carrying(sid, vec![], vec![b]).await;
    let calls = adapters
        .wait_for("B and the note", |c| {
            c.iter()
                .filter(|c| matches!(c, FakeCall::InputQuiet { .. }))
                .count()
                == 2
        })
        .await;
    let quiet: Vec<&FakeCall> = calls
        .iter()
        .filter(|c| matches!(c, FakeCall::InputQuiet { .. }))
        .collect();
    assert_eq!(quiet[0], &quiet_call(sid, b), "{calls:?}");
    let FakeCall::InputQuiet {
        event_id: note_id, ..
    } = quiet[1]
    else {
        unreachable!()
    };
    assert!(!calls.contains(&quiet_call(sid, s)), "{calls:?}");
    assert!(!calls.contains(&input_call(sid, s)), "{calls:?}");
    let note = adapters
        .inputs()
        .into_iter()
        .find(|(i, _)| i.event_id == *note_id)
        .unwrap()
        .0;
    assert_eq!(note.text, dropped_note("A message from the session hqc/a"));
    assert!(!note.text.contains("SECRET TEXT"));
    // The send's frame fails, not retryable, with the reason.
    let err = error_of(&mut c, &fsend).await;
    assert_eq!(err["payload"]["retryable"], false, "{err}");
    assert_eq!(err["payload"]["message"], DROPPED_AT_STOP, "{err}");
    // A normal input waits for the note's acceptance too.
    let fnew = c.frame("session.input", input(sid, n, "N")).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!adapters.calls().contains(&input_call(sid, n)));
    adapters.quiet_taken(sid, vec![b, *note_id]).await;
    assert_eq!(
        ack_of(&mut c, &fb).await["payload"],
        json!({"event_id": b, "quiet": true})
    );
    adapters
        .wait_for("N as a turn", has_call(input_call(sid, n)))
        .await;
    adapters.accept_input(sid, n).await;
    // The next ack is N's: the note answered no frame.
    let next = c.expect("ack").await;
    assert_eq!(next["id"], fnew.as_str(), "{next}");
    w.stop().await;
}

// SPEC 0.231: the note names what was dropped: the message of its `peer` (the buffered sends in
// front of it stay in the hub's buffer and are not named), a schedule's run, or just a message.
#[tokio::test]
async fn the_dropped_note_names_what_was_dropped() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    adapters.set_injectable(true);
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let mut c = hub.accept().await;
    c.handshake().await;
    let prefix = json!({"from": "hqc/b", "text": "SECRET", "ts": "2026-11-24T10:00:00Z"});
    let mut with_peer = send_input(Uuid::nil(), Uuid::now_v7(), "x");
    with_peer["permission_cap"] = json!("ask");
    with_peer["peer"]["from"] = json!("hqc/c[x]");
    with_peer["peer_prefix"] = json!([prefix]);
    let (err, text) = capped_input_at_a_stop(&mut c, &env, &adapters, with_peer).await;
    assert_eq!(err["payload"]["retryable"], false, "{err}");
    assert_eq!(text, dropped_note("A message from the session hqc/c_x_"));

    let mut scheduled = input(Uuid::nil(), Uuid::now_v7(), "tick");
    scheduled["permission_cap"] = json!("ask");
    scheduled["schedule_id"] = json!(Uuid::now_v7());
    let (_, text) = capped_input_at_a_stop(&mut c, &env, &adapters, scheduled).await;
    assert_eq!(text, dropped_note("A scheduled message"));

    let mut none = input(Uuid::nil(), Uuid::now_v7(), "from a room");
    none["permission_cap"] = json!("ask");
    let (_, text) = capped_input_at_a_stop(&mut c, &env, &adapters, none).await;
    assert_eq!(text, dropped_note("A message"));
    w.stop().await;
}

// SPEC 0.248: an input capped at the session's own mode is dropped at the owner's Stop as well
// (the owner may raise the mode before the next turn, which would find it unhandled there): its
// frame fails and the agent gets the note. A cap of `allow_all` lowers nothing: such an input is
// written quiet as any other.
#[tokio::test]
async fn a_stop_drops_an_input_capped_at_the_sessions_mode() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    let (a, s, o) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
    started_in(&mut c, &env, sid, "auto").await;
    c.frame("session.input", input(sid, a, "A")).await;
    adapters
        .wait_for("input A", has_call(input_call(sid, a)))
        .await;
    adapters.accept_input(sid, a).await;
    assert_eq!(c.expect("ack").await["payload"], json!({"event_id": a}));
    let mut at_mode = send_input(sid, s, "SECRET TEXT");
    at_mode["permission_cap"] = json!("auto");
    let fs = c.frame("session.input", at_mode).await;
    let mut uncapped = send_input(sid, o, "FYI");
    uncapped["permission_cap"] = json!("allow_all");
    c.frame("session.input", uncapped).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let fstop = c
        .frame("session.stop", json!({"session_id": sid, "quiet": true}))
        .await;
    assert_eq!(ack_of(&mut c, &fstop).await["id"], fstop.as_str());
    adapters.end_turn(sid).await;
    let calls = adapters
        .wait_for("O and the note", |c| {
            c.iter()
                .filter(|c| matches!(c, FakeCall::InputQuiet { .. }))
                .count()
                == 2
        })
        .await;
    let quiet: Vec<&FakeCall> = calls
        .iter()
        .filter(|c| matches!(c, FakeCall::InputQuiet { .. }))
        .collect();
    assert_eq!(quiet[0], &quiet_call(sid, o), "{calls:?}");
    let FakeCall::InputQuiet {
        event_id: note_id, ..
    } = quiet[1]
    else {
        unreachable!()
    };
    assert!(!calls.contains(&quiet_call(sid, s)), "{calls:?}");
    assert!(!calls.contains(&input_call(sid, s)), "{calls:?}");
    let note = adapters
        .inputs()
        .into_iter()
        .find(|(i, _)| i.event_id == *note_id)
        .unwrap()
        .0;
    assert_eq!(note.text, dropped_note("A message from the session hqc/a"));
    let err = error_of(&mut c, &fs).await;
    assert_eq!(err["payload"]["retryable"], false, "{err}");
    assert_eq!(err["payload"]["message"], DROPPED_AT_STOP, "{err}");
    w.stop().await;
}

// SPEC 0.231: a capped input that waits for the runtime to confirm its mode (while the runtime
// runs a turn of its own) is no reason for the owner's Stop to forget it: it is marked, and
// once the stopped turn has ended it fails like any dropped capped input, with the note to the
// agent, not left waiting for a confirmation that comes later.
#[tokio::test]
async fn a_stop_drops_the_capped_input_that_waits_for_its_mode() {
    use PermissionMode::Ask;
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    started_in(&mut c, &env, sid, "auto").await;
    adapters.set_own_turn(true);
    let e1 = Uuid::now_v7();
    let mut send = send_input(sid, e1, "SECRET TEXT");
    send["permission_cap"] = json!("ask");
    let f1 = c.frame("session.input", send).await;
    adapters
        .wait_for("switch down", |c| {
            c.contains(&FakeCall::PermissionMode(sid, Ask))
        })
        .await;
    let fs = c
        .frame("session.stop", json!({"session_id": sid, "quiet": true}))
        .await;
    assert_eq!(ack_of(&mut c, &fs).await["id"], fs.as_str());
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!adapters
        .calls()
        .iter()
        .any(|c| matches!(c, FakeCall::InputQuiet { .. })));
    adapters.set_own_turn(false);
    adapters.end_turn(sid).await;
    let calls = adapters
        .wait_for("the note quiet", |c| {
            c.iter().any(|c| matches!(c, FakeCall::InputQuiet { .. }))
        })
        .await;
    assert!(!calls.contains(&quiet_call(sid, e1)), "{calls:?}");
    assert!(!calls.contains(&input_call(sid, e1)), "{calls:?}");
    let note = adapters.inputs().pop().unwrap().0;
    assert_eq!(note.text, dropped_note("A message from the session hqc/a"));
    let err = error_of(&mut c, &f1).await;
    assert_eq!(err["payload"]["retryable"], false, "{err}");
    w.stop().await;
}

// SPEC 0.231: a quiet line is written with `priority: "later"`, which the CLI never folds into a
// running turn, so it goes out at once also while the runtime runs a turn it started by itself,
// and is taken after that turn.
#[tokio::test]
async fn quiet_lines_are_written_at_once_in_a_turn_the_runtime_runs_by_itself() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    adapters.set_injectable(true);
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    let (a, b) = (Uuid::now_v7(), Uuid::now_v7());
    turn_of(&mut c, &env, &adapters, sid, a).await;
    let fb = c.frame("session.input", input(sid, b, "B")).await;
    adapters
        .wait_for("B into the turn", has_call(inject_call(sid, b)))
        .await;
    let fs = c
        .frame("session.stop", json!({"session_id": sid, "quiet": true}))
        .await;
    assert_eq!(ack_of(&mut c, &fs).await["id"], fs.as_str());
    // The CLI starts a turn of its own on a notification it kept, as this turn ends.
    adapters.set_own_turn(true);
    adapters.end_turn_carrying(sid, vec![], vec![b]).await;
    adapters
        .wait_for("B quiet during it", has_call(quiet_call(sid, b)))
        .await;
    adapters.set_own_turn(false);
    adapters.end_turn(sid).await;
    adapters.quiet_taken(sid, vec![b]).await;
    assert_eq!(
        ack_of(&mut c, &fb).await["payload"],
        json!({"event_id": b, "quiet": true})
    );
    let calls = adapters.calls();
    assert_eq!(
        calls.iter().filter(|c| **c == quiet_call(sid, b)).count(),
        1,
        "{calls:?}"
    );
    w.stop().await;
}

// SPEC 0.231: a Stop while the runtime runs a turn of its own that no input of ours opened (the
// message written into the turn before it went on its own stays written, no turn of ours): the
// Stop is still for that turn, and what the runtime drops at its end goes quiet.
#[tokio::test]
async fn a_stop_in_a_turn_of_its_own_marks_what_the_runtime_drops() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    adapters.set_injectable(true);
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    let (a, b) = (Uuid::now_v7(), Uuid::now_v7());
    turn_of(&mut c, &env, &adapters, sid, a).await;
    c.frame("session.input", input(sid, b, "B")).await;
    adapters
        .wait_for("B into the turn", has_call(inject_call(sid, b)))
        .await;
    // A's turn ends, B stays written: no turn of ours.
    adapters.end_turn_carrying(sid, vec![], vec![]).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    adapters.set_own_turn(true);
    let fs = c
        .frame("session.stop", json!({"session_id": sid, "quiet": true}))
        .await;
    assert_eq!(ack_of(&mut c, &fs).await["id"], fs.as_str());
    adapters.set_own_turn(false);
    adapters.end_turn_carrying(sid, vec![], vec![b]).await;
    adapters
        .wait_for("B quiet", has_call(quiet_call(sid, b)))
        .await;
    assert!(
        !adapters.calls().contains(&input_call(sid, b)),
        "B ran as a turn: {:?}",
        adapters.calls()
    );
    w.stop().await;
}

// SPEC 0.231: what makes an input a slash command is the text the runtime gets: a message of
// another session that starts with a path carries a header first, is no command, and goes into
// the history at a Stop instead of failing "cancelled by Stop".
#[tokio::test]
async fn a_message_from_a_session_that_starts_with_a_path_is_no_command_at_a_stop() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    adapters.set_injectable(true);
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    let (a, p) = (Uuid::now_v7(), Uuid::now_v7());
    turn_of(&mut c, &env, &adapters, sid, a).await;
    // An ask joins the turn (SPEC 0.302) and is among what the runtime drops at the Stop.
    let mut ask = input(sid, p, "/var/log is full");
    ask["peer"] = json!({"from": "hqc/y", "mode": "ask", "request_id": "r-1"});
    let fp = c.frame("session.input", ask).await;
    adapters
        .wait_for("the ask into the turn", has_call(inject_call(sid, p)))
        .await;
    let fs = c
        .frame("session.stop", json!({"session_id": sid, "quiet": true}))
        .await;
    assert_eq!(ack_of(&mut c, &fs).await["id"], fs.as_str());
    adapters.end_turn_carrying(sid, vec![], vec![p]).await;
    adapters
        .wait_for("the ask quiet", has_call(quiet_call(sid, p)))
        .await;
    adapters.quiet_taken(sid, vec![p]).await;
    let ack = ack_of(&mut c, &fp).await;
    assert_eq!(
        ack["payload"],
        json!({"event_id": p, "quiet": true}),
        "{ack}"
    );
    w.stop().await;
}

// SPEC 0.231: a Stop that finds no turn running leaves nothing behind: what the runtime drops
// at the end of a later turn goes back to the queue and runs, it is not taken for the Stop's.
#[tokio::test]
async fn a_stop_with_no_turn_cancels_nothing_later() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    adapters.set_injectable(true);
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    start_session(&mut c, &env, sid).await;
    let fs = c
        .frame("session.stop", json!({"session_id": sid, "quiet": true}))
        .await;
    assert_eq!(ack_of(&mut c, &fs).await["id"], fs.as_str());

    let (a, b) = (Uuid::now_v7(), Uuid::now_v7());
    c.frame("session.input", input(sid, a, "A")).await;
    adapters
        .wait_for("input A", has_call(input_call(sid, a)))
        .await;
    adapters.accept_input(sid, a).await;
    c.frame("session.input", input(sid, b, "B")).await;
    adapters
        .wait_for("B into the turn", has_call(inject_call(sid, b)))
        .await;
    adapters.end_turn_carrying(sid, vec![], vec![b]).await;
    adapters
        .wait_for("B again, as a turn", has_call(input_call(sid, b)))
        .await;
    assert!(
        !adapters.calls().contains(&quiet_call(sid, b)),
        "{:?}",
        adapters.calls()
    );
    w.stop().await;
}

// SPEC 0.231: what comes after the owner's Stop is no part of it: while the stopped turn runs it
// is not written into it and not marked, and once the stopped inputs are in the history (their
// acks in) it goes as a normal input. A slash command that comes then is not failed.
#[tokio::test]
async fn what_comes_after_a_quiet_stop_is_not_marked() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    adapters.set_injectable(true);
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    let (a, b, n, k) = (
        Uuid::now_v7(),
        Uuid::now_v7(),
        Uuid::now_v7(),
        Uuid::now_v7(),
    );
    turn_of(&mut c, &env, &adapters, sid, a).await;
    let fb = c.frame("session.input", input(sid, b, "B")).await;
    adapters
        .wait_for("B into the turn", has_call(inject_call(sid, b)))
        .await;
    let fs = c
        .frame("session.stop", json!({"session_id": sid, "quiet": true}))
        .await;
    assert_eq!(ack_of(&mut c, &fs).await["id"], fs.as_str());
    assert!(adapters.calls().contains(&FakeCall::StopQuiet(sid)));
    // The stopped turn still runs: N and the slash command K wait, unmarked.
    let fnew = c.frame("session.input", input(sid, n, "N")).await;
    c.frame("session.input", input(sid, k, "/goal clear")).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let calls = adapters.calls();
    assert!(!calls.contains(&inject_call(sid, n)), "{calls:?}");
    assert!(!calls.contains(&input_call(sid, n)), "{calls:?}");
    assert!(!calls.contains(&quiet_call(sid, n)), "{calls:?}");

    adapters.end_turn_carrying(sid, vec![], vec![b]).await;
    adapters
        .wait_for("B quiet", has_call(quiet_call(sid, b)))
        .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    // N waits for the quiet ack: the CLI would run a "next" line before the "later" one.
    assert!(!adapters.calls().contains(&input_call(sid, n)));
    adapters.quiet_taken(sid, vec![b]).await;
    assert_eq!(
        ack_of(&mut c, &fb).await["payload"],
        json!({"event_id": b, "quiet": true})
    );
    adapters
        .wait_for("N as a turn", has_call(input_call(sid, n)))
        .await;
    adapters.accept_input(sid, n).await;
    assert_eq!(
        ack_of(&mut c, &fnew).await["payload"],
        json!({"event_id": n})
    );
    adapters.end_turn(sid).await;
    adapters
        .wait_for("K as a turn", has_call(input_call(sid, k)))
        .await;
    let calls = adapters.calls();
    assert!(!calls.contains(&quiet_call(sid, n)), "{calls:?}");
    assert!(!calls.contains(&quiet_call(sid, k)), "{calls:?}");
    w.stop().await;
}

// SPEC 0.231: Send now does not pass the hold of the stopped turn: what came after the owner's
// Stop goes after the quiet lines, so it is `error not_now` and is not written into the turn.
#[tokio::test]
async fn send_now_does_not_pass_the_hold_of_a_quiet_stop() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    adapters.set_injectable(true);
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    let (a, m) = (Uuid::now_v7(), Uuid::now_v7());
    turn_of(&mut c, &env, &adapters, sid, a).await;
    let fs = c
        .frame("session.stop", json!({"session_id": sid, "quiet": true}))
        .await;
    assert_eq!(ack_of(&mut c, &fs).await["id"], fs.as_str());
    c.frame("session.input", input(sid, m, "M")).await;
    c.frame("session.input_now", input_ref("n-1", sid, m)).await;
    assert_eq!(c.expect("error").await["payload"]["code"], "not_now");
    tokio::time::sleep(Duration::from_millis(300)).await;
    let calls = adapters.calls();
    assert!(!calls.contains(&inject_now_call(sid, m)), "{calls:?}");
    assert!(!calls.contains(&inject_call(sid, m)), "{calls:?}");
    w.stop().await;
}

// SPEC 0.231: an input the owner's Stop marked but the worker still holds in its queue is taken
// back by leaving it: `withdrawn: true`, and it is never written quiet afterwards.
#[tokio::test]
async fn a_marked_input_taken_back_is_not_written_quiet() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    let (a, b, d) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
    turn_of(&mut c, &env, &adapters, sid, a).await;
    c.frame("session.input", input(sid, b, "B")).await;
    c.frame("session.input", input(sid, d, "D")).await;
    let fs = c
        .frame("session.stop", json!({"session_id": sid, "quiet": true}))
        .await;
    assert_eq!(ack_of(&mut c, &fs).await["id"], fs.as_str());
    c.frame("session.withdraw", input_ref("w-1", sid, b)).await;
    assert_eq!(
        c.expect("result").await["payload"],
        json!({"request_id": "w-1", "withdrawn": true})
    );
    adapters.end_turn(sid).await;
    adapters
        .wait_for("D quiet", has_call(quiet_call(sid, d)))
        .await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let calls = adapters.calls();
    assert!(!calls.contains(&quiet_call(sid, b)), "{calls:?}");
    assert!(!calls.contains(&input_call(sid, b)), "{calls:?}");
    w.stop().await;
}

// SPEC 0.231: the owner's Stop with no turn running (the agent waits for a slot) marks nothing:
// what waited runs as a normal input once the process runs.
#[tokio::test]
async fn a_quiet_stop_with_no_turn_marks_nothing() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let mut config = env.config(&hub.url());
    config.max_sessions = 1;
    let w = start_worker_with(&env, config, &adapters);
    let mut c = hub.accept().await;
    c.handshake().await;

    let first = Uuid::now_v7();
    start_session(&mut c, &env, first).await;
    let second = Uuid::now_v7();
    start_session(&mut c, &env, second).await;
    let (x, k) = (Uuid::now_v7(), Uuid::now_v7());
    c.frame("session.input", input(second, x, "X")).await;
    c.frame("session.input", input(second, k, "/compact")).await;
    loop {
        let f = c.expect("event").await;
        let ev = &f["payload"]["event"];
        c.ack_event(&f, 1).await;
        if ev["type"] == "system" && ev["payload"]["code"] == "waiting_for_slot" {
            break;
        }
    }
    let fs = c
        .frame("session.stop", json!({"session_id": second, "quiet": true}))
        .await;
    assert_eq!(ack_of(&mut c, &fs).await["id"], fs.as_str());
    assert!(!adapters.calls().contains(&FakeCall::StopQuiet(second)));

    // The slot frees up: X runs as a turn, nothing is written quiet, the slash command is not
    // failed.
    let id = c.frame("session.kill", json!({"session_id": first})).await;
    assert_eq!(ack_of(&mut c, &id).await["id"], id.as_str());
    adapters
        .wait_for("X as a turn", has_call(input_call(second, x)))
        .await;
    assert!(
        !adapters
            .calls()
            .iter()
            .any(|c| matches!(c, FakeCall::InputQuiet { .. })),
        "{:?}",
        adapters.calls()
    );
    w.stop().await;
}

// SPEC §17.2: an input written into the turn the runtime runs next before the end of the turn
// before it reached the session (Claude Code: the engine takes writes as soon as a `result`
// carries an input, the session learns of that end from `TurnEnded` still on its way) is
// written once: the end names it neither carried nor dropped, so it stays written.
#[tokio::test]
async fn input_written_before_the_turn_end_arrives_is_written_once() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    adapters.set_injectable(true);
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    let (a, b, d) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
    turn_of(&mut c, &env, &adapters, sid, a).await;
    let fb = c.frame("session.input", input(sid, b, "B")).await;
    adapters
        .wait_for("B into the turn", has_call(inject_call(sid, b)))
        .await;
    // The runtime's `result` carried B; D goes into B's turn before that end arrives.
    let fd = c.frame("session.input", input(sid, d, "D")).await;
    adapters
        .wait_for("D into the turn", has_call(inject_call(sid, d)))
        .await;
    adapters.end_turn_carrying(sid, vec![b], vec![]).await;
    adapters.accept_input(sid, b).await;
    assert_eq!(ack_of(&mut c, &fb).await["payload"], json!({"event_id": b}));
    adapters.accept_input(sid, d).await;
    assert_eq!(
        ack_of(&mut c, &fd).await["payload"],
        json!({"event_id": d, "joined": true})
    );
    adapters.end_turn(sid).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let calls = adapters.calls();
    let d_writes = calls
        .iter()
        .filter(|c| **c == inject_call(sid, d) || **c == input_call(sid, d))
        .count();
    assert_eq!(d_writes, 1, "{calls:?}");
    w.stop().await;
}

// SPEC §17.2: input handed while the runtime runs a turn it began by itself is carried to
// the runtime's next turn: it stays the turn, it is not handed again.
#[tokio::test]
async fn a_carried_turn_input_stays_the_turn() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    start_session(&mut c, &env, sid).await;
    let (a, b) = (Uuid::now_v7(), Uuid::now_v7());
    let fa = c.frame("session.input", input(sid, a, "A")).await;
    adapters
        .wait_for("input A", has_call(input_call(sid, a)))
        .await;
    c.frame("session.input", input(sid, b, "B")).await;
    adapters.end_turn_carrying(sid, vec![a], vec![]).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let calls = adapters.calls();
    assert_eq!(
        calls.iter().filter(|c| **c == input_call(sid, a)).count(),
        1,
        "A not handed again: {calls:?}"
    );
    assert!(!calls.contains(&input_call(sid, b)), "B waits: {calls:?}");
    adapters.accept_input(sid, a).await;
    assert_eq!(ack_of(&mut c, &fa).await["payload"], json!({"event_id": a}));
    adapters.end_turn(sid).await;
    adapters
        .wait_for("input B", has_call(input_call(sid, b)))
        .await;
    w.stop().await;
}

// SPEC §17.2: the process exits with an input written into its turn and not taken: it goes
// back to the queue and the next process runs it.
#[tokio::test]
async fn input_written_into_a_lost_turn_runs_again() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    adapters.set_injectable(true);
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    let (a, b) = (Uuid::now_v7(), Uuid::now_v7());
    turn_of(&mut c, &env, &adapters, sid, a).await;
    c.frame("session.input", input(sid, b, "B")).await;
    adapters
        .wait_for("B into the turn", has_call(inject_call(sid, b)))
        .await;
    adapters
        .emit(
            sid,
            AdapterEvent::Exited {
                error: Some("killed".into()),
            },
        )
        .await;
    let calls = adapters
        .wait_for("B as a turn", has_call(input_call(sid, b)))
        .await;
    assert!(calls.contains(&FakeCall::Resume(sid)), "{calls:?}");
    w.stop().await;
}

// The runtime's subagent count goes to the hub in `session.state`, stays in the later ones,
// and is 0 (absent) once the agent is stopped.
#[tokio::test]
async fn subagents_go_in_session_state() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    start_session(&mut c, &env, sid).await;
    adapters.emit(sid, AdapterEvent::Subagents(2)).await;
    state_where(&mut c, sid, |st| st["payload"]["subagents"] == 2).await;
    adapters
        .emit(sid, AdapterEvent::Title("Fix the build".into()))
        .await;
    let st = state_where(&mut c, sid, |st| st["payload"]["title"] == "Fix the build").await;
    assert_eq!(st["payload"]["subagents"], 2, "{st}");
    let fk = c.frame("session.kill", json!({"session_id": sid})).await;
    let st = state_where(&mut c, sid, |st| {
        st["payload"]["process_state"] == "stopped"
    })
    .await;
    assert!(st["payload"].get("subagents").is_none(), "{st}");
    ack_of(&mut c, &fk).await;
    w.stop().await;
}

// The runtime's list of subagents goes as `subagents.live`; the last one sent is sent again on
// the next connect, its run times counted then; so is the runtime's empty list that followed a
// non-empty one, since the hub keeps the last non-empty list while a background task runs; the
// empty list sent when the agent is stopped leaves nothing to send again. The age of the list
// is taken off the time to the fire of a wakeup too, down to 0.
#[tokio::test]
async fn live_subagents_are_sent_again_on_connect() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    start_session(&mut c, &env, sid).await;
    let agent = LiveSubagent {
        task_id: "a1".into(),
        description: "Fix the build".into(),
        activity: None,
        total_tokens: None,
        tool_uses: None,
        duration_ms: 1000,
        call_id: None,
        kind: None,
        stoppable: true,
        due_in_ms: None,
        retry: None,
    };
    let wakeup = LiveSubagent {
        task_id: "toolu_01Wake".into(),
        description: "Check the build again".into(),
        duration_ms: 1000,
        call_id: Some("toolu_01Wake".into()),
        kind: Some(LiveKind::Wakeup),
        due_in_ms: Some(1500),
        stoppable: false,
        ..agent.clone()
    };
    let due = LiveSubagent {
        task_id: "toolu_01Due".into(),
        due_in_ms: Some(10),
        ..wakeup.clone()
    };
    adapters
        .emit(
            sid,
            AdapterEvent::LiveSubagents(vec![agent.clone(), wakeup, due]),
        )
        .await;
    let first = live_agents(&mut c).await;
    assert_eq!(first[0]["duration_ms"], 1000);
    assert_eq!(first[0].get("due_in_ms"), None, "{first}");
    assert_eq!(first[1]["due_in_ms"], 1500, "{first}");
    tokio::time::sleep(Duration::from_millis(50)).await;
    c.close().await;
    c = hub.accept().await;
    c.handshake().await;
    let again = live_agents(&mut c).await;
    assert_eq!(again[0]["task_id"], "a1", "{again}");
    assert!(again[0]["duration_ms"].as_u64().unwrap() >= 1050, "{again}");
    assert_eq!(again[0].get("due_in_ms"), None, "{again}");
    assert!(again[1]["duration_ms"].as_u64().unwrap() >= 1050, "{again}");
    // 1500 ms less than 50 ms and a little: not 1500, not 0 yet.
    let left = again[1]["due_in_ms"].as_u64().unwrap();
    assert!((1..=1450).contains(&left), "{again}");
    // Due within the age: 0, not a wrapped number.
    assert_eq!(again[2]["due_in_ms"], 0, "{again}");
    // Its subagents ended, the agent runs on: the empty list is sent again, on every connect.
    adapters
        .emit(sid, AdapterEvent::LiveSubagents(vec![]))
        .await;
    assert_eq!(live_agents(&mut c).await, json!([]));
    for _ in 0..2 {
        c.close().await;
        c = hub.accept().await;
        c.handshake().await;
        assert_eq!(live_agents(&mut c).await, json!([]));
    }
    adapters
        .emit(sid, AdapterEvent::LiveSubagents(vec![agent]))
        .await;
    assert_eq!(live_agents(&mut c).await[0]["task_id"], "a1");
    let fk = c.frame("session.kill", json!({"session_id": sid})).await;
    assert_eq!(live_agents(&mut c).await, json!([]));
    ack_of(&mut c, &fk).await;
    c.close().await;
    c = hub.accept().await;
    c.handshake().await;
    while let Some(f) = c.maybe("event", Duration::from_millis(300)).await {
        assert_ne!(f["payload"]["event"]["type"], "subagents.live", "{f}");
    }
    w.stop().await;
}

/// The `agents` of the next `subagents.live`; other events read meanwhile are dropped.
async fn live_agents(c: &mut HubConn) -> Value {
    loop {
        let f = c.expect("event").await;
        if f["payload"]["event"]["type"] == "subagents.live" {
            return f["payload"]["event"]["payload"]["agents"].clone();
        }
    }
}

// SPEC 0.181: the output file of a background task that ended is uploaded for its session as
// `hqc_attach` uploads a file, its last 2 MB when it is larger, and comes as an `attachment`
// of the agent, `text`, named as the file, whose caption says it was cut. A symlink in its
// place is not followed and gives nothing.
#[tokio::test]
async fn a_task_output_becomes_an_attachment() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    start_session(&mut c, &env, sid).await;
    let dir = env.dir.path().join("tasks");
    std::fs::create_dir_all(&dir).unwrap();
    let small = dir.join("bnx80r4bg.output");
    std::fs::write(&small, "make: *** [all] Error 2\n").unwrap();
    let big = dir.join("b2st7oc3z.output");
    // 10 bytes more than 2 MB: the first 10 go, the error at the end stays.
    let mut output = b"make all\n\n".to_vec();
    output.extend(vec![b'x'; 2 * 1024 * 1024 - 6]);
    output.extend(b"Error\n");
    std::fs::write(&big, &output).unwrap();
    let linked = dir.join("a52af2b436ded4cea.output");
    std::os::unix::fs::symlink(&small, &linked).unwrap();
    let empty = dir.join("bq4m1t0ys.output");
    std::fs::write(&empty, "").unwrap();
    for p in [&linked, &empty, &small, &big] {
        adapters
            .emit(sid, AdapterEvent::TaskOutput(p.clone()))
            .await;
    }
    let mut attached = Vec::new();
    while attached.len() < 2 {
        let f = c.expect("event").await;
        let e = &f["payload"]["event"];
        if e["type"] == "attachment" {
            assert_eq!(e["author"], json!({"kind": "agent", "id": sid}), "{e}");
            attached.push(e["payload"].clone());
        }
    }
    attached.sort_by_key(|p| p["name"].as_str().unwrap().to_owned());
    let mut uploads = hub.artifacts.uploads();
    uploads.sort_by_key(|u| u.headers["x-hqc-artifact-name"].clone());
    assert_eq!(uploads.len(), 2);
    for u in &uploads {
        assert_eq!(u.headers["x-hqc-session-id"], sid.to_string());
        assert_eq!(u.headers["x-hqc-artifact-kind"], "text");
    }
    assert!(uploads[0].body == output[10..], "not the last 2 MB");
    assert_eq!(uploads[1].body, b"make: *** [all] Error 2\n");
    assert_eq!(
        attached,
        [
            json!({"artifact_id": uploads[0].id, "kind": "text", "name": "b2st7oc3z.output",
                   "caption": "The last 2 MB of 2097162 bytes"}),
            json!({"artifact_id": uploads[1].id, "kind": "text", "name": "bnx80r4bg.output"}),
        ]
    );
    while let Some(f) = c.maybe("event", Duration::from_millis(300)).await {
        assert_ne!(f["payload"]["event"]["type"], "attachment", "{f}");
    }
    assert_eq!(hub.artifacts.uploads().len(), 2);
    w.stop().await;
}

// SPEC 0.181: `session.subagent_history` answers with the events of the subagent's transcript,
// in the session and by its agent, after `after` only the later ones when it holds it; a
// subagent without a transcript has none; a `task_id` that could name another file is refused.
#[tokio::test]
async fn a_subagents_history_comes_from_its_transcript() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let dir = env.dir.path().join("subagents");
    std::fs::create_dir_all(&dir).unwrap();
    adapters.set_subagents_dir(dir.clone());
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    start_session(&mut c, &env, sid).await;
    let record = |kind: &str, content: Value| {
        json!({"parentUuid": Uuid::new_v4(), "isSidechain": true, "agentId": "a52af2b436ded4cea",
            "type": kind, "uuid": Uuid::new_v4(), "timestamp": "2026-11-13T10:00:00.000Z",
            "message": {"role": kind, "content": content}})
        .to_string()
    };
    let transcript = [
        record("user", json!("Fix the power nets of the import")),
        record(
            "assistant",
            json!([{"type": "tool_use", "id": "toolu_02", "name": "Bash",
                "input": {"command": "cargo test"}}]),
        ),
        record(
            "user",
            json!([{"type": "tool_result", "tool_use_id": "toolu_02", "content": "ok"}]),
        ),
    ];
    std::fs::write(
        dir.join("agent-a52af2b436ded4cea.jsonl"),
        transcript.join("\n"),
    )
    .unwrap();
    // Outside the folder, where `../` would lead.
    std::fs::write(env.dir.path().join("agent-x.jsonl"), &transcript[1]).unwrap();

    let ask = |task_id: &str| json!({"request_id": "r-1", "session_id": sid, "task_id": task_id});
    let id = c
        .frame("session.subagent_history", ask("a52af2b436ded4cea"))
        .await;
    let f = c.expect("result").await;
    assert_eq!(f["id"], id.as_str());
    let events = f["payload"]["events"].as_array().unwrap();
    assert_eq!(
        events.iter().map(|e| e["type"].clone()).collect::<Vec<_>>(),
        ["tool.call", "tool.result"]
    );
    for e in events {
        assert_eq!(e["session_id"], json!(sid));
        assert_eq!(e["author"], json!({"kind": "agent", "id": sid}));
        assert!(e.get("seq").is_none(), "{e}");
    }
    assert_eq!(f["payload"]["truncated"], false);
    assert!(f["payload"].get("continues").is_none(), "{f}");

    // After an event of the page: only the later ones, to append; after one it does not hold:
    // the whole page.
    let page = events.clone();
    let mut again = ask("a52af2b436ded4cea");
    again["after"] = page[0]["event_id"].clone();
    c.frame("session.subagent_history", again.clone()).await;
    let f = c.expect("result").await;
    assert_eq!(f["payload"]["events"], json!(page[1..]), "{f}");
    assert_eq!(f["payload"]["continues"], true);
    assert_eq!(f["payload"]["truncated"], false);
    again["after"] = json!(Uuid::new_v4());
    c.frame("session.subagent_history", again).await;
    let f = c.expect("result").await;
    assert_eq!(f["payload"]["events"], json!(page), "{f}");
    assert!(f["payload"].get("continues").is_none(), "{f}");

    // Before an event of the page: the ones ahead of it; before one it does not hold: none,
    // left out.
    let mut earlier = ask("a52af2b436ded4cea");
    earlier["before"] = page[1]["event_id"].clone();
    c.frame("session.subagent_history", earlier.clone()).await;
    let f = c.expect("result").await;
    assert_eq!(f["payload"]["events"], json!(page[..1]), "{f}");
    assert_eq!(f["payload"]["truncated"], false);
    earlier["before"] = json!(Uuid::new_v4());
    c.frame("session.subagent_history", earlier).await;
    let f = c.expect("result").await;
    assert_eq!(f["payload"]["events"], json!([]), "{f}");
    assert_eq!(f["payload"]["truncated"], true);

    c.frame("session.subagent_history", ask("a55949578b136436b"))
        .await;
    let f = c.expect("result").await;
    assert_eq!(f["payload"]["events"], json!([]));

    let long = "a".repeat(65);
    for bad in ["../agent-x", "a.b", "", long.as_str()] {
        let id = c.frame("session.subagent_history", ask(bad)).await;
        let f = reply_to(&mut c, &id).await;
        assert_eq!(f["type"], "error", "{bad:?}: {f}");
        assert_eq!(f["payload"]["code"], "invalid_frame");
    }
    w.stop().await;
}

// Of a long transcript only the last 4 MiB are read, without the line cut at their start; a
// symlink or a FIFO in its place is no transcript (a FIFO would hang the read).
#[tokio::test]
async fn a_subagents_history_is_the_tail_of_a_regular_file() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let dir = env.dir.path().join("subagents");
    std::fs::create_dir_all(&dir).unwrap();
    adapters.set_subagents_dir(dir.clone());
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    start_session(&mut c, &env, sid).await;
    let record = |kind: &str, content: Value| {
        json!({"parentUuid": Uuid::new_v4(), "isSidechain": true, "agentId": "big",
            "type": kind, "uuid": Uuid::new_v4(), "timestamp": "2026-11-13T10:00:00.000Z",
            "message": {"role": kind, "content": content}})
        .to_string()
    };
    let call = |id: &str| {
        record(
            "assistant",
            json!([{"type": "tool_use", "id": id, "name": "Bash", "input": {"command": "ls"}}]),
        )
    };
    // The first call; then the last 4 MiB: a line cut right before a call (whole, it does not
    // parse; its rest does), a text (no event) and the last call.
    let tail = 4 * 1024 * 1024;
    let (cut, last) = (call("toolu_cut"), call("toolu_last"));
    let empty = record("user", json!("")).len();
    let text = "x".repeat(tail - cut.len() - last.len() - 2 - empty);
    let long = [
        call("toolu_first"),
        format!("junk {cut}"),
        record("user", json!(text)),
        last,
    ];
    let file = long.join("\n");
    assert!(file[file.len() - tail..].starts_with(&cut));
    std::fs::write(dir.join("agent-big.jsonl"), file).unwrap();
    std::fs::write(dir.join("agent-small.jsonl"), call("toolu_small")).unwrap();
    std::os::unix::fs::symlink(dir.join("agent-small.jsonl"), dir.join("agent-link.jsonl"))
        .unwrap();
    let fifo = dir.join("agent-fifo.jsonl");
    let fifo = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);

    let ask = |task_id: &str| json!({"request_id": "r-1", "session_id": sid, "task_id": task_id});
    c.frame("session.subagent_history", ask("big")).await;
    let f = c.expect("result").await;
    let events = f["payload"]["events"].as_array().unwrap();
    assert_eq!(
        events
            .iter()
            .map(|e| e["payload"]["call_id"].clone())
            .collect::<Vec<_>>(),
        ["toolu_last"],
        "{f}"
    );
    assert_eq!(f["payload"]["truncated"], true);

    c.frame("session.subagent_history", ask("small")).await;
    let f = c.expect("result").await;
    assert_eq!(f["payload"]["events"].as_array().unwrap().len(), 1, "{f}");
    c.frame("session.subagent_history", ask("link")).await;
    let f = c.expect("result").await;
    assert_eq!(f["payload"]["events"], json!([]), "{f}");
    c.frame("session.subagent_history", ask("fifo")).await;
    let f = c
        .maybe("result", Duration::from_secs(10))
        .await
        .expect("a FIFO is answered at once");
    assert_eq!(f["payload"]["events"], json!([]), "{f}");
    w.stop().await;
}

// The `task` of a subagent's history is the text of the first record of its transcript, on a
// whole page of a read without `before`: found at the start of a transcript longer than the tail
// that is read, none when the first record is no prompt, cut at 64 KiB with "\n…".
#[tokio::test]
async fn a_subagents_history_carries_its_task() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let dir = env.dir.path().join("subagents");
    std::fs::create_dir_all(&dir).unwrap();
    adapters.set_subagents_dir(dir.clone());
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    start_session(&mut c, &env, sid).await;
    let record = |kind: &str, content: Value, meta: bool| {
        json!({"parentUuid": Uuid::new_v4(), "isSidechain": true, "agentId": "t",
            "type": kind, "uuid": Uuid::new_v4(), "timestamp": "2026-11-13T10:00:00.000Z",
            "isMeta": meta, "message": {"role": kind, "content": content}})
        .to_string()
    };
    let call = record(
        "assistant",
        json!([{"type": "tool_use", "id": "toolu_01", "name": "Bash",
            "input": {"command": "ls"}}]),
        false,
    );
    let write = |name: &str, lines: &[String]| {
        std::fs::write(dir.join(format!("agent-{name}.jsonl")), lines.join("\n")).unwrap();
    };
    let prompt = json!([
        {"type": "text", "text": "  # Task\n\n- first"},
        {"type": "image", "source": {}},
        {"type": "text", "text": "- second\n"}
    ]);
    write("whole", &[record("user", prompt, false), call.clone()]);
    // The prompt, then more than the tail that is read of a transcript.
    let filler = record("user", json!("x".repeat(4 * 1024 * 1024 + 10)), false);
    write(
        "long",
        &[
            record("user", json!("Fix the nets"), false),
            filler,
            call.clone(),
        ],
    );
    write("assistant", std::slice::from_ref(&call));
    write(
        "meta",
        &[record("user", json!("Caveat"), true), call.clone()],
    );
    // 80 001 bytes: 65 536 falls inside a char, the cut goes back to 65 535.
    let big = format!("x{}", "é".repeat(40_000));
    write("big", &[record("user", json!(big), false)]);

    let ask = |task_id: &str| json!({"request_id": "r-1", "session_id": sid, "task_id": task_id});
    let task_of = |f: &Value| f["payload"].get("task").cloned();

    c.frame("session.subagent_history", ask("whole")).await;
    let f = c.expect("result").await;
    assert_eq!(
        task_of(&f),
        Some(json!("# Task\n\n- first\n\n- second")),
        "{f}"
    );
    let event_id = f["payload"]["events"][0]["event_id"].clone();
    // Not on a page that continues, nor on one of the events before an event.
    let mut after = ask("whole");
    after["after"] = event_id.clone();
    c.frame("session.subagent_history", after).await;
    let f = c.expect("result").await;
    assert_eq!(f["payload"]["continues"], true, "{f}");
    assert_eq!(task_of(&f), None, "{f}");
    let mut before = ask("whole");
    before["before"] = event_id;
    c.frame("session.subagent_history", before).await;
    let f = c.expect("result").await;
    assert_eq!(task_of(&f), None, "{f}");

    c.frame("session.subagent_history", ask("long")).await;
    let f = c.expect("result").await;
    assert_eq!(f["payload"]["truncated"], true, "{f}");
    assert_eq!(task_of(&f), Some(json!("Fix the nets")), "{f}");

    for none in ["assistant", "meta"] {
        c.frame("session.subagent_history", ask(none)).await;
        let f = c.expect("result").await;
        assert_eq!(task_of(&f), None, "{none}: {f}");
    }

    c.frame("session.subagent_history", ask("big")).await;
    let f = c.expect("result").await;
    let want = format!("x{}\n…", "é".repeat(32_767));
    assert_eq!(task_of(&f), Some(json!(want)), "{f}");
    w.stop().await;
}

// The token rate goes as `tokens.rate` when it changes; one above 0 is sent again on the next
// connect (the hub dropped it with the link), a 0 is not; the agent stopped, it sends 0.
#[tokio::test]
async fn a_token_rate_is_sent_again_on_connect() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    start_session(&mut c, &env, sid).await;
    adapters.emit(sid, AdapterEvent::TokenRate(42)).await;
    assert_eq!(token_rate(&mut c).await, 42);
    c.close().await;
    c = hub.accept().await;
    c.handshake().await;
    assert_eq!(token_rate(&mut c).await, 42);
    adapters.emit(sid, AdapterEvent::TokenRate(0)).await;
    assert_eq!(token_rate(&mut c).await, 0);
    c.close().await;
    c = hub.accept().await;
    c.handshake().await;
    while let Some(f) = c.maybe("event", Duration::from_millis(300)).await {
        assert_ne!(f["payload"]["event"]["type"], "tokens.rate", "{f}");
    }
    adapters.emit(sid, AdapterEvent::TokenRate(7)).await;
    assert_eq!(token_rate(&mut c).await, 7);
    let fk = c.frame("session.kill", json!({"session_id": sid})).await;
    assert_eq!(token_rate(&mut c).await, 0);
    ack_of(&mut c, &fk).await;
    w.stop().await;
}

/// `output_per_s` of the next `tokens.rate`; other events read meanwhile are dropped.
async fn token_rate(c: &mut HubConn) -> Value {
    loop {
        let f = c.expect("event").await;
        if f["payload"]["event"]["type"] == "tokens.rate" {
            return f["payload"]["event"]["payload"]["output_per_s"].clone();
        }
    }
}

/// The reply (`ack` or `error`) to frame `id`, skipped or next; other replies read meanwhile
/// are dropped.
async fn reply_to(c: &mut HubConn, id: &str) -> Value {
    let is = |f: &Value| (f["type"] == "ack" || f["type"] == "error") && f["id"] == id;
    if let Some(i) = c.skipped.iter().position(is) {
        return c.skipped.remove(i);
    }
    loop {
        let f = c.recv().await;
        if is(&f) {
            return f;
        }
    }
}

fn models(adapters: &FakeAdapters) -> Vec<Option<String>> {
    adapters
        .start_specs()
        .into_iter()
        .map(|s| s.model)
        .collect()
}

// The session's model: `session.start` gives it to the start; `session.model` switches a
// running agent at once, mid-turn too; `null` (the runtime's default) waits for the next
// start, as any model does for a stopped agent; a `session.start` for a running agent with
// another model switches it; a name that is no model name is refused.
#[tokio::test]
async fn model_is_started_and_switched() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    let mut start = env.start_payload(sid);
    start["model"] = json!("opus");
    let f = c.frame("session.start", start.clone()).await;
    ack_of(&mut c, &f).await;
    assert_eq!(models(&adapters), [Some("opus".to_string())]);
    let switched = |a: &FakeAdapters| {
        a.calls()
            .into_iter()
            .filter(|c| matches!(c, FakeCall::Model(..)))
            .collect::<Vec<_>>()
    };

    // In a turn: at once, before it ends.
    let a = Uuid::now_v7();
    c.frame("session.input", input(sid, a, "A")).await;
    adapters
        .wait_for("input A", has_call(input_call(sid, a)))
        .await;
    let f = c
        .frame(
            "session.model",
            json!({"session_id": sid, "model": "sonnet"}),
        )
        .await;
    assert_eq!(reply_to(&mut c, &f).await["payload"], json!({}));
    adapters
        .wait_for(
            "the switch",
            has_call(FakeCall::Model(sid, "sonnet".into())),
        )
        .await;
    adapters.accept_input(sid, a).await;
    adapters.end_turn(sid).await;

    // The same model again: nothing to switch. The default has no name: the next start.
    for model in [json!("sonnet"), Value::Null] {
        let f = c
            .frame("session.model", json!({"session_id": sid, "model": model}))
            .await;
        assert_eq!(reply_to(&mut c, &f).await["type"], "ack");
    }
    let f = c.frame("session.kill", json!({"session_id": sid})).await;
    reply_to(&mut c, &f).await;
    let b = Uuid::now_v7();
    c.frame("session.input", input(sid, b, "B")).await;
    adapters
        .wait_for("input B", has_call(input_call(sid, b)))
        .await;
    assert_eq!(models(&adapters), [Some("opus".to_string()), None]);
    assert_eq!(switched(&adapters), [FakeCall::Model(sid, "sonnet".into())]);

    // A switch the worker missed comes with the next `session.start`.
    start["model"] = json!("haiku");
    let f = c.frame("session.start", start).await;
    assert_eq!(reply_to(&mut c, &f).await["type"], "ack");
    adapters
        .wait_for(
            "the missed switch",
            has_call(FakeCall::Model(sid, "haiku".into())),
        )
        .await;

    // Not a model name: refused, as in `session.start`. An unknown session: the next
    // `session.start` carries the model.
    let f = c
        .frame(
            "session.model",
            json!({"session_id": sid, "model": "--resume"}),
        )
        .await;
    let err = reply_to(&mut c, &f).await;
    assert_eq!(
        (err["type"].as_str(), err["payload"]["code"].as_str()),
        (Some("error"), Some("invalid_frame"))
    );
    let f = c
        .frame(
            "session.model",
            json!({"session_id": Uuid::now_v7(), "model": "opus"}),
        )
        .await;
    assert_eq!(reply_to(&mut c, &f).await["type"], "ack");
    assert_eq!(switched(&adapters).len(), 2);
    w.stop().await;
}

// SPEC 0.281: the agent's settings other than its model come with `session.start` and are
// switched by `session.agent_config`, each changed category at once; an unknown category is
// dropped; what the agent offers goes in `session.state.agent_options` until it stops.
#[tokio::test]
async fn agent_config_is_started_and_switched() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    let mut start = env.start_payload(sid);
    start["agent_config"] = json!({"thought_level": "high", "mode": "plan"});
    let f = c.frame("session.start", start.clone()).await;
    ack_of(&mut c, &f).await;
    let configs: Vec<_> = adapters
        .start_specs()
        .into_iter()
        .map(|s| s.agent_config)
        .collect();
    assert_eq!(
        configs,
        [std::collections::BTreeMap::from([(
            "thought_level".to_string(),
            "high".to_string()
        )])]
    );

    let options = vec![hqc_proto::frame::AgentOption {
        id: "effort".into(),
        category: "thought_level".into(),
        name: None,
        current: Some("high".into()),
        values: vec![hqc_proto::frame::AgentOptionValue {
            value: "high".into(),
            name: Some("High".into()),
            description: None,
        }],
    }];
    adapters
        .emit(sid, AdapterEvent::AgentOptions(options.clone()))
        .await;
    loop {
        let st = c.expect("session.state").await;
        if st["payload"]["agent_options"] == json!(options) {
            break;
        }
    }

    let f = c
        .frame(
            "session.agent_config",
            json!({"session_id": sid, "agent_config": {"thought_level": "low"}}),
        )
        .await;
    assert_eq!(reply_to(&mut c, &f).await["type"], "ack");
    adapters
        .wait_for(
            "the switch",
            has_call(FakeCall::AgentConfig(
                sid,
                "thought_level".into(),
                "low".into(),
            )),
        )
        .await;
    w.shutdown.cancel();
    loop {
        let st = c.expect("session.state").await;
        if st["payload"]["process_state"] == "stopped" {
            assert!(st["payload"].get("agent_options").is_none(), "{st}");
            break;
        }
    }
}

// SPEC §8.1, 0.180: a tool result's whole text and images are uploaded for its session before
// the event goes, which names them, and the adapter's next event comes after it; a refused
// upload leaves its field out and the event goes as it was.
#[tokio::test]
async fn a_tool_result_goes_after_its_files() {
    use hqc_worker::adapter::{ResultFiles, ResultImage};
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let sid = Uuid::now_v7();
    let mut c = hub.accept().await;
    c.handshake().await;
    start_session(&mut c, &env, sid).await;

    let result = |preview: &str| {
        agent_event(
            sid,
            EventKind::ToolResult {
                call_id: "t1".into(),
                result_preview: preview.into(),
                error: false,
                error_text: None,
                duration_ms: None,
                artifact_id: None,
                artifact_ids: vec![],
            },
        )
    };
    let files = ResultFiles {
        text: Some("the whole text".into()),
        images: vec![ResultImage {
            media_type: "image/png".into(),
            data: b"png".to_vec(),
        }],
    };
    let ev = result("the whole");
    adapters
        .emit(
            sid,
            AdapterEvent::ToolResult {
                event: ev.clone(),
                files: files.clone(),
            },
        )
        .await;
    let after = agent_message(sid, "after");
    adapters.emit(sid, AdapterEvent::Event(after.clone())).await;
    let f = stored_event(&mut c).await;
    assert_eq!(event_id(&f), ev.event_id);
    let ups = hub.artifacts.uploads();
    assert_eq!(ups.len(), 2);
    let p = &f["payload"]["event"]["payload"];
    assert_eq!(p["artifact_id"], json!(ups[0].id));
    assert_eq!(p["artifact_ids"], json!([ups[1].id]));
    assert_eq!(p["result_preview"], "the whole");
    assert_eq!(ups[0].body, b"the whole text");
    assert_eq!(ups[0].headers["x-hqc-session-id"], sid.to_string());
    assert_eq!(ups[0].headers["x-hqc-artifact-kind"], "text");
    assert_eq!(ups[0].headers["content-type"], "text/plain; charset=utf-8");
    assert_eq!(ups[1].body, b"png");
    assert_eq!(ups[1].headers["x-hqc-artifact-kind"], "image");
    assert_eq!(ups[1].headers["x-hqc-artifact-name"], "image.png");
    assert_eq!(ups[1].headers["content-type"], "image/png");
    assert_eq!(event_id(&stored_event(&mut c).await), after.event_id);

    hub.artifacts.fail_uploads.store(true, Ordering::SeqCst);
    let ev = result("again");
    adapters
        .emit(
            sid,
            AdapterEvent::ToolResult {
                event: ev.clone(),
                files,
            },
        )
        .await;
    let f = stored_event(&mut c).await;
    assert_eq!(event_id(&f), ev.event_id);
    let p = &f["payload"]["event"]["payload"];
    assert!(
        p.get("artifact_id").is_none() && p.get("artifact_ids").is_none(),
        "{p}"
    );
    assert_eq!(p["result_preview"], "again");
    w.stop().await;
}
