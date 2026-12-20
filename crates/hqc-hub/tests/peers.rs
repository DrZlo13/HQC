//! T32 (SPEC §7.1, §5.2): `hqc_send` and `hqc_ask` between sessions of fake workers: the
//! input queue and the send buffer, reply matching, timeout, an answer kept for an offline
//! worker, a worker restart, `mcp.cancel`, chains, refusals and repeated calls.

mod common;

use std::time::Duration;

use common::*;
use serde_json::{json, Value};
use uuid::Uuid;

const WS_PATH: &str = "/Users/home-mac/work/hqc";
const OTHER_PATH: &str = "/Users/home-mac/work/other";

/// A started session of `w`'s workspace (`workspace` none: the project's default one).
async fn started(
    hub: &TestHub,
    w: &mut FakeWorker,
    title: &str,
    workspace: Option<&str>,
) -> (String, String) {
    let pid = hub.personal_project().await;
    let mut body = json!({"title": title});
    if let Some(ws) = workspace {
        body["workspace_id"] = json!(ws);
    }
    let (s, v) = hub
        .post(&format!("/api/projects/{pid}/sessions"), body)
        .await;
    assert_eq!(s, 201, "{v}");
    let sid = v["id"].as_str().unwrap().to_string();
    let f = ack_start(w, &sid).await;
    (sid, f["payload"]["session_token"].as_str().unwrap().into())
}

/// Sends `mcp.call`; returns `(request_id, frame id)`.
async fn call_with(w: &mut FakeWorker, token: &str, tool: &str, args: Value, rid: &str) -> String {
    w.send(
        "mcp.call",
        json!({"request_id": rid, "session_token": token, "tool": tool, "args": args}),
    )
    .await
}

/// A fast call's `mcp.result` payload (frames in between are returned in `other`).
async fn fast(w: &mut FakeWorker, token: &str, tool: &str, args: Value) -> Value {
    let rid = Uuid::now_v7().to_string();
    let id = call_with(w, token, tool, args, &rid).await;
    let r = w.expect("mcp.result").await;
    assert_eq!(r["id"], id.as_str(), "{r}");
    assert_eq!(r["payload"]["request_id"], rid.as_str());
    r["payload"].clone()
}

fn code(r: &Value) -> &str {
    assert!(r.get("result").is_none(), "{r}");
    r["error"]["code"].as_str().unwrap()
}

/// The next `n` frames.
async fn frames(w: &mut FakeWorker, n: usize) -> Vec<Value> {
    let mut v = Vec::new();
    for _ in 0..n {
        v.push(w.recv().await);
    }
    v
}

fn pick<'a>(frames: &'a [Value], ty: &str) -> &'a Value {
    frames
        .iter()
        .find(|f| f["type"] == ty)
        .unwrap_or_else(|| panic!("no {ty} in {frames:?}"))
}

/// `hqc_ask` from `token`: the hub acks the call and delivers the question to the target
/// on the same worker; returns `(request_id, the session.input)`.
async fn ask_same_worker(w: &mut FakeWorker, token: &str, args: Value) -> (String, Value) {
    let rid = Uuid::now_v7().to_string();
    let id = call_with(w, token, "hqc_ask", args, &rid).await;
    let f = frames(w, 2).await;
    let ack = pick(&f, "ack");
    assert_eq!(
        (ack["id"].as_str(), &ack["payload"]),
        (Some(id.as_str()), &json!({}))
    );
    (rid, pick(&f, "session.input").clone())
}

async fn ack_input(w: &mut FakeWorker, input: &Value) {
    w.reply(
        &input["id"],
        "ack",
        json!({"event_id": input["payload"]["event_id"]}),
    )
    .await;
}

fn final_answer(sid: &str, input: &Value, text: &str) -> Value {
    agent_event(
        sid,
        "agent.message",
        json!({"text": text, "final": true, "in_reply_to": input["payload"]["event_id"]}),
    )
}

async fn count(hub: &TestHub, sql: &str, id: &str) -> i64 {
    sqlx::query_scalar(sql)
        .bind(id.parse::<Uuid>().unwrap())
        .fetch_one(&hub.app.db)
        .await
        .unwrap()
}

async fn sql(hub: &TestHub, q: &str, id: &str) {
    sqlx::query(q)
        .bind(id.parse::<Uuid>().unwrap())
        .execute(&hub.app.db)
        .await
        .unwrap();
}

#[tokio::test]
async fn an_ask_is_answered_by_the_targets_final_message() {
    let hub = TestHub::start().await;
    let (_, t) = hub.enroll("one").await;
    let (mut w, _) = FakeWorker::online(&hub, &t, WS_PATH).await;
    let (a, ta) = started(&hub, &mut w, "Asker", None).await;
    let (b, _) = started(&hub, &mut w, "Helper", None).await;

    let (rid, input) = ask_same_worker(
        &mut w,
        &ta,
        json!({"text": "Is the build green?", "session": "personal/helper"}),
    )
    .await;
    let p = &input["payload"];
    assert_eq!(p["session_id"], b.as_str());
    assert_eq!(p["text"], "Is the build green?");
    assert_eq!(
        p["peer"],
        json!({"from": "personal/asker", "mode": "ask", "request_id": rid})
    );
    assert_eq!(p["peer_prefix"], json!([]));

    // The stored message: authored by the asking agent, a new chain (a human's turn).
    let ev = hub
        .events(&b)
        .await
        .into_iter()
        .find(|e| e["type"] == "peer.message")
        .unwrap();
    assert_eq!(ev["event_id"], p["event_id"]);
    assert_eq!(ev["author"], json!({"kind": "agent", "id": a}));
    assert_eq!(ev["payload"]["from_session_id"], a.as_str());
    assert_eq!(ev["payload"]["from"], "personal/asker");
    assert_eq!(ev["payload"]["mode"], "ask");
    assert_eq!(ev["payload"]["request_id"], rid.as_str());
    assert_eq!(ev["delivery"], "pending");
    assert_eq!(
        (&ev["chain"]["depth"], &ev["chain"]["hops"]),
        (&json!(1), &json!(1))
    );
    assert_eq!(hub.session(&b).await["queue_len"], 1);

    ack_input(&mut w, &input).await;
    // A non-final message and another input's answer do not answer the ask.
    w.event(agent_event(
        &b,
        "agent.message",
        json!({"text": "looking", "final": false, "in_reply_to": p["event_id"]}),
    ))
    .await;
    w.event(agent_event(
        &b,
        "agent.message",
        json!({"text": "other", "final": true, "in_reply_to": Uuid::now_v7()}),
    ))
    .await;
    w.send(
        "event",
        json!({"event": final_answer(&b, &input, "Yes, green.")}),
    )
    .await;
    let f = frames(&mut w, 2).await;
    let r = pick(&f, "mcp.result");
    assert_eq!(
        r["payload"],
        json!({"request_id": rid, "result": {"from": "personal/helper", "reply": "Yes, green.",
                                              "message_seq": 2}})
    );
    w.reply(&r["id"], "ack", json!({})).await;
    let open = count(
        &hub,
        "SELECT count(*) FROM pending_requests WHERE session_id = $1 AND closed_at IS NULL",
        &a,
    )
    .await;
    assert_eq!(open, 0);
    w.expect_silence(Duration::from_millis(200)).await;

    // The same call again (its answer lost): the stored answer, nothing delivered twice.
    let id = call_with(
        &mut w,
        &ta,
        "hqc_ask",
        json!({"text": "Is the build green?", "session": "personal/helper"}),
        &rid,
    )
    .await;
    let r = w.expect("mcp.result").await;
    assert_eq!(r["id"], id.as_str());
    assert_eq!(r["payload"]["result"]["reply"], "Yes, green.");
    w.expect_silence(Duration::from_millis(200)).await;
    let n = hub
        .events(&b)
        .await
        .iter()
        .filter(|e| e["type"] == "peer.message")
        .count();
    assert_eq!(n, 1);
}

#[tokio::test]
async fn refusals_come_at_once() {
    let hub = TestHub::start().await;
    let (_, t) = hub.enroll("one").await;
    let (mut w, _) = FakeWorker::online(&hub, &t, WS_PATH).await;
    let (a, ta) = started(&hub, &mut w, "Asker", None).await;
    let (b, _) = started(&hub, &mut w, "Helper", None).await;

    for tool in ["hqc_ask", "hqc_send"] {
        // The session itself, by address and by id.
        for me in ["personal/asker".to_string(), a.clone()] {
            let r = fast(&mut w, &ta, tool, json!({"text": "hi", "session": me})).await;
            assert_eq!(code(&r), "invalid_args", "{tool} {r}");
        }
        for nobody in [
            "personal/nobody",
            "nope/helper",
            "helper",
            &Uuid::now_v7().to_string(),
        ] {
            let r = fast(&mut w, &ta, tool, json!({"text": "hi", "session": nobody})).await;
            assert_eq!(code(&r), "not_found", "{tool} {nobody}");
        }
        let r = fast(
            &mut w,
            &ta,
            tool,
            json!({"text": "  ", "session": "personal/helper"}),
        )
        .await;
        assert_eq!(code(&r), "invalid_args");
        let r = fast(&mut w, &ta, tool, json!({"text": "hi"})).await;
        assert_eq!(code(&r), "invalid_args", "session is required");
        let r = fast(
            &mut w,
            &ta,
            tool,
            json!({"text": "hi", "session": "personal/helper", "extra": 1}),
        )
        .await;
        assert_eq!(code(&r), "invalid_args");
    }
    let r = fast(
        &mut w,
        &ta,
        "hqc_ask",
        json!({"text": "hi", "session": "personal/helper", "timeout_s": 0}),
    )
    .await;
    assert_eq!(code(&r), "invalid_args");

    // A session driven from VS Code: no silent queue.
    sql(
        &hub,
        "UPDATE sessions SET locked_by = 'vscode' WHERE id = $1",
        &b,
    )
    .await;
    for tool in ["hqc_ask", "hqc_send"] {
        let r = fast(&mut w, &ta, tool, json!({"text": "hi", "session": b})).await;
        assert_eq!(code(&r), "unavailable", "{tool}");
        assert!(r["error"]["message"].as_str().unwrap().contains("VS Code"));
    }
    // Another owner's session is not found, the same as none.
    let stranger = hqc_hub::db::ensure_user(&hub.app.db, "stranger-t32@example.com")
        .await
        .unwrap();
    let theirs = hqc_hub::db::create_project(&hub.app.db, stranger.id, "Theirs", "")
        .await
        .unwrap();
    let secret = hqc_hub::db::create_session(
        &hub.app.db,
        hqc_hub::db::NewSession {
            project_id: theirs.id,
            owner_id: stranger.id,
            workspace_id: None,
            worker_id: None,
            cwd: ".",
            title: Some("Secret"),
            model: None,
            auto_approve: false,
            permission_mode: None,
        },
    )
    .await
    .unwrap();
    for target in [secret.to_string(), format!("{}/secret", theirs.slug)] {
        let r = fast(
            &mut w,
            &ta,
            "hqc_send",
            json!({"text": "hi", "session": target}),
        )
        .await;
        assert_eq!(code(&r), "not_found");
    }
    assert!(hub
        .events(&b)
        .await
        .iter()
        .all(|e| e["type"] != "peer.message"));
}

/// A paused target (SPEC §7.1, §17.3): an ask is refused at once, a send is still queued.
#[tokio::test]
async fn an_ask_to_a_paused_session_is_refused_at_once() {
    let hub = TestHub::start().await;
    let (_, t) = hub.enroll("one").await;
    let (mut w, _) = FakeWorker::online(&hub, &t, WS_PATH).await;
    let (_, ta) = started(&hub, &mut w, "Asker", None).await;
    let (b, _) = started(&hub, &mut w, "Helper", None).await;
    let (s, v) = hub
        .post(&format!("/api/sessions/{b}/pause"), json!({}))
        .await;
    assert_eq!(s, 200, "{v}");
    w.expect("session.kill").await;

    let r = fast(&mut w, &ta, "hqc_ask", json!({"text": "hi", "session": b})).await;
    assert_eq!(code(&r), "unavailable", "{r}");
    assert_eq!(
        r["error"]["message"],
        "personal/helper is paused; it takes no questions until it is resumed"
    );
    let r = fast(
        &mut w,
        &ta,
        "hqc_send",
        json!({"text": "later", "session": b}),
    )
    .await;
    assert!(r["result"].is_object(), "{r}");
    let peers: Vec<Value> = hub
        .events(&b)
        .await
        .into_iter()
        .filter(|e| e["type"] == "peer.message")
        .collect();
    assert_eq!(peers.len(), 1, "{peers:?}");
    assert_eq!(peers[0]["payload"]["text"], "later");
    hub.finish().await;
}

/// SPEC §17.2: a `send` the worker acks `joined` went into the turn already running: the hub
/// keeps `payload.joined` on it and opens no turn for it (its ack, which can come after that
/// turn's final answer, must not open the turn again).
#[tokio::test]
async fn a_joined_ack_on_a_send_is_kept_and_opens_no_turn() {
    let hub = TestHub::start().await;
    let (_, t) = hub.enroll("one").await;
    let (mut w, _) = FakeWorker::online(&hub, &t, WS_PATH).await;
    let (_, ta) = started(&hub, &mut w, "Asker", None).await;
    let (b, _) = started(&hub, &mut w, "Helper", None).await;
    let (_, r) = hub
        .post(&format!("/api/sessions/{b}/input"), json!({"text": "work"}))
        .await;
    let work = r["event"]["event_id"].clone();
    let si = w.expect("session.input").await;
    w.reply(&si["id"], "ack", json!({"event_id": work})).await;
    hub.wait_session(&b, "running", |v| v["state"] == "running")
        .await;

    let rid = Uuid::now_v7().to_string();
    call_with(
        &mut w,
        &ta,
        "hqc_send",
        json!({"text": "FYI", "session": "personal/helper"}),
        &rid,
    )
    .await;
    let f = frames(&mut w, 2).await;
    assert_eq!(
        pick(&f, "mcp.result")["payload"]["result"]["delivery"],
        "queued"
    );
    let send = pick(&f, "session.input").clone();
    assert_eq!(send["payload"]["peer"]["mode"], "send");
    // The turn ends before the send's ack arrives.
    w.event(agent_event(
        &b,
        "agent.message",
        json!({"text": "done", "final": true, "in_reply_to": work}),
    ))
    .await;
    hub.wait_session(&b, "turn closed", |v| v["state"] == "queued")
        .await;
    let sent = send["payload"]["event_id"].clone();
    w.reply(
        &send["id"],
        "ack",
        json!({"event_id": sent, "joined": true}),
    )
    .await;
    w.send(
        "session.state",
        json!({"session_id": b, "process_state": "running", "locked_by": "hqc"}),
    )
    .await;
    w.expect("ack").await;
    let v = hub.session(&b).await;
    assert_eq!(
        (v["queue_len"].as_u64(), v["state"].as_str()),
        (Some(0), Some("idle")),
        "{v}"
    );
    let events = hub.events(&b).await;
    let stored = events.iter().find(|e| e["event_id"] == sent).unwrap();
    assert_eq!(stored["delivery"], "delivered");
    assert_eq!(stored["payload"]["joined"], true, "{stored}");
    hub.finish().await;
}

/// A turn of `b` on a person's input, an `hqc_ask` X of the asker (token `ta`) queued behind it
/// and a person's input P1 that joined the running turn past X (SPEC §17.2): X runs as the
/// next turn and has a lower `seq` than P1, delivered before it. Returns the ask's request id
/// and X's event id once X's turn runs.
async fn ask_run_after_a_bypass(
    hub: &TestHub,
    w: &mut FakeWorker,
    ta: &str,
    b: &str,
) -> (String, String) {
    let (_, r) = hub
        .post(&format!("/api/sessions/{b}/input"), json!({"text": "work"}))
        .await;
    let work = r["event"]["event_id"].clone();
    let si = w.expect("session.input").await;
    w.reply(&si["id"], "ack", json!({"event_id": work})).await;
    hub.wait_session(b, "running", |v| v["state"] == "running")
        .await;
    let (rid, x) = ask_same_worker(
        w,
        ta,
        json!({"text": "green?", "session": "personal/helper"}),
    )
    .await;
    let (_, r) = hub
        .post(&format!("/api/sessions/{b}/input"), json!({"text": "mine"}))
        .await;
    let p1 = r["event"]["event_id"].clone();
    let si = w.expect("session.input").await;
    assert_eq!(si["payload"]["event_id"], p1);
    w.reply(&si["id"], "ack", json!({"event_id": p1, "joined": true}))
        .await;
    w.event(agent_event(
        b,
        "agent.message",
        json!({"text": "done", "final": true, "in_reply_to": work}),
    ))
    .await;
    // The ask runs as the turn after it: its ack comes later than P1's.
    tokio::time::sleep(Duration::from_millis(50)).await;
    ack_input(w, &x).await;
    hub.wait_session(b, "running", |v| v["state"] == "running")
        .await;
    (rid, x["payload"]["event_id"].as_str().unwrap().to_string())
}

/// SPEC §7.1: the turn's input is the last one delivered by delivery time, not by `seq`: an
/// input that joined the turn before wins over a waiting ask only until the ask is delivered.
/// The calls of the ask's turn carry the ask's chain.
#[tokio::test]
async fn the_calls_of_an_ask_run_after_a_bypass_carry_its_chain() {
    let hub = TestHub::start().await;
    let (_, t) = hub.enroll("one").await;
    let (mut w, _) = FakeWorker::online(&hub, &t, WS_PATH).await;
    let (a, ta) = started(&hub, &mut w, "Asker", None).await;
    let (b, tb) = started(&hub, &mut w, "Helper", None).await;
    let (_, x) = ask_run_after_a_bypass(&hub, &mut w, &ta, &b).await;

    // The reply goes to the asker with the answer to its ask (`with_reply`), as an event of it.
    let r = fast(
        &mut w,
        &tb,
        "hqc_send",
        json!({"text": "from the ask's turn", "session": &a}),
    )
    .await;
    assert!(r["result"].is_object(), "{r}");
    let events_b = hub.events(&b).await;
    let ask_chain = events_b.iter().find(|e| e["event_id"] == x).unwrap()["chain"].clone();
    let sent = hub
        .events(&a)
        .await
        .into_iter()
        .find(|e| e["type"] == "peer.message" && e["payload"]["text"] == "from the ask's turn")
        .unwrap();
    assert_eq!(sent["chain"]["chain_id"], ask_chain["chain_id"], "{sent}");
    hub.finish().await;
}

/// SPEC §7.1: a turn lost after such a bypass fails the ask that runs it, not at its timeout.
#[tokio::test]
async fn a_lost_turn_of_an_ask_run_after_a_bypass_fails_it() {
    let hub = TestHub::start().await;
    let (_, t) = hub.enroll("one").await;
    let (mut w, _) = FakeWorker::online(&hub, &t, WS_PATH).await;
    let (_, ta) = started(&hub, &mut w, "Asker", None).await;
    let (b, _) = started(&hub, &mut w, "Helper", None).await;
    let (rid, _) = ask_run_after_a_bypass(&hub, &mut w, &ta, &b).await;

    w.send(
        "session.state",
        json!({"session_id": b, "process_state": "stopped", "locked_by": "none"}),
    )
    .await;
    let r = loop {
        let f = w.recv().await;
        if f["type"] == "mcp.result" {
            break f;
        }
    };
    assert_eq!(r["payload"]["request_id"], rid.as_str());
    assert_eq!(r["payload"]["error"]["code"], "unavailable", "{r}");
    hub.finish().await;
}

/// SPEC 0.231: an `hqc_ask` written into the history on a Stop (`ack {quiet}`) gets no turn and
/// so no answer: the ask fails at once, saying the target was stopped (there was no turn that
/// ended), not at its timeout.
#[tokio::test]
async fn a_quiet_ack_fails_the_ask_it_carried() {
    let hub = TestHub::start().await;
    let (_, t) = hub.enroll("one").await;
    let (mut w, _) = FakeWorker::online(&hub, &t, WS_PATH).await;
    let (_, ta) = started(&hub, &mut w, "Asker", None).await;
    let (_b, _) = started(&hub, &mut w, "Helper", None).await;

    let (rid, input) = ask_same_worker(
        &mut w,
        &ta,
        json!({"text": "deploy?", "session": "personal/helper"}),
    )
    .await;
    w.reply(
        &input["id"],
        "ack",
        json!({"event_id": input["payload"]["event_id"], "quiet": true}),
    )
    .await;
    let r = loop {
        let f = w.recv().await;
        if f["type"] == "mcp.result" {
            break f;
        }
    };
    assert_eq!(r["payload"]["request_id"], rid.as_str());
    assert_eq!(r["payload"]["error"]["code"], "unavailable", "{r}");
    assert_eq!(
        r["payload"]["error"]["message"],
        "personal/helper was stopped before it took the question"
    );
    hub.finish().await;
}

/// SPEC §5.2: an `hqc_ask` whose input the worker refuses for good gets no turn and so no answer: the ask fails at once with the reason, not at its
/// timeout.
#[tokio::test]
async fn a_refused_input_fails_the_ask_it_carried() {
    let hub = TestHub::start().await;
    let (_, t) = hub.enroll("one").await;
    let (mut w, _) = FakeWorker::online(&hub, &t, WS_PATH).await;
    let (_, ta) = started(&hub, &mut w, "Asker", None).await;
    let (_b, _) = started(&hub, &mut w, "Helper", None).await;

    let (rid, input) = ask_same_worker(
        &mut w,
        &ta,
        json!({"text": "deploy?", "session": "personal/helper"}),
    )
    .await;
    w.reply(
        &input["id"],
        "error",
        json!({"code": "internal", "message": "dropped at Stop: no", "retryable": false}),
    )
    .await;
    let r = loop {
        let f = w.recv().await;
        if f["type"] == "mcp.result" {
            break f;
        }
    };
    assert_eq!(r["payload"]["request_id"], rid.as_str());
    assert_eq!(r["payload"]["error"]["code"], "unavailable", "{r}");
    assert_eq!(
        r["payload"]["error"]["message"],
        "personal/helper did not take the question: dropped at Stop: no"
    );
    hub.finish().await;
}

/// An ask of `Asker` to `Helper` whose question the worker holds unacknowledged (its input is
/// pending on the hub): `(request_id, the target's session id, the worker, the input frame)`.
async fn pending_ask(hub: &TestHub) -> (String, String, FakeWorker, Value) {
    let (_, t) = hub.enroll("one").await;
    let (mut w, _) = FakeWorker::online(hub, &t, WS_PATH).await;
    let (_, ta) = started(hub, &mut w, "Asker", None).await;
    let (b, _) = started(hub, &mut w, "Helper", None).await;
    let (rid, input) = ask_same_worker(
        &mut w,
        &ta,
        json!({"text": "deploy?", "session": "personal/helper"}),
    )
    .await;
    (rid, b, w, input)
}

/// The `unavailable` result of ask `rid`, with its message.
async fn failed_ask(w: &mut FakeWorker, rid: &str) -> String {
    let r = loop {
        let f = w.recv().await;
        if f["type"] == "mcp.result" {
            break f;
        }
    };
    assert_eq!(r["payload"]["request_id"], rid);
    assert_eq!(r["payload"]["error"]["code"], "unavailable", "{r}");
    r["payload"]["error"]["message"].as_str().unwrap().into()
}

/// SPEC §5.2: the agent of the ask's target failing to start for good fails every pending
/// input, and the ask one of them carried fails with them at once, not at its timeout.
#[tokio::test]
async fn an_ask_fails_with_the_input_a_failed_start_gave_up() {
    let hub = TestHub::start().await;
    let (rid, _, mut w, input) = pending_ask(&hub).await;
    // The worker's answer to the input is a start failure that will not be retried.
    w.reply(
        &input["id"],
        "error",
        json!({"code": "agent_start_failed", "message": "claude: not installed", "retryable": false}),
    )
    .await;
    assert_eq!(
        failed_ask(&mut w, &rid).await,
        "personal/helper did not take the question: claude: not installed"
    );
    hub.finish().await;
}

/// SPEC §17.4: archiving the ask's target fails its pending input, and the ask it carried fails
/// at once.
#[tokio::test]
async fn archiving_the_target_fails_the_ask_it_carried() {
    let hub = TestHub::start().await;
    let (rid, b, mut w, _) = pending_ask(&hub).await;
    let (s, v) = hub
        .post(&format!("/api/sessions/{b}/archive"), json!({}))
        .await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(
        failed_ask(&mut w, &rid).await,
        "personal/helper did not take the question: the session was archived"
    );
    hub.finish().await;
}

/// SPEC §9.3: the ask's target continuing in VS Code fails its pending input, and the ask it
/// carried fails at once.
#[tokio::test]
async fn a_release_to_vscode_fails_the_ask_it_carried() {
    let hub = TestHub::start().await;
    let (rid, b, mut w, _) = pending_ask(&hub).await;
    // The hub's own process runs the session (`locked_by` hqc); VS Code then writes to it.
    sqlx::query("UPDATE sessions SET locked_by = 'hqc' WHERE id = $1")
        .bind(b.parse::<Uuid>().unwrap())
        .execute(&hub.app.db)
        .await
        .unwrap();
    w.send(
        "session.state",
        json!({"session_id": b, "process_state": "stopped",
               "runtime_session_id": Uuid::now_v7().to_string(), "locked_by": "vscode"}),
    )
    .await;
    assert_eq!(
        failed_ask(&mut w, &rid).await,
        "personal/helper did not take the question: the session continues in VS Code"
    );
    hub.finish().await;
}

#[tokio::test]
async fn sends_wait_in_the_buffer_for_the_next_input() {
    let hub = TestHub::start().await;
    let (_, t) = hub.enroll("one").await;
    let (mut w, _) = FakeWorker::online(&hub, &t, WS_PATH).await;
    let (_, ta) = started(&hub, &mut w, "Asker", None).await;
    let (b, _) = started(&hub, &mut w, "Helper", None).await;
    hub.buffer_sends(&b).await;

    for n in 1..=3 {
        let r = fast(
            &mut w,
            &ta,
            "hqc_send",
            json!({"text": format!("note {n}"), "session": "personal/helper"}),
        )
        .await;
        assert_eq!(
            r["result"],
            json!({"to": "personal/helper", "delivery": "buffered", "message_seq": n + 1})
        );
    }
    // No turn starts for them.
    w.expect_silence(Duration::from_millis(200)).await;
    let view = hub.session(&b).await;
    assert_eq!(
        (view["queue_len"].as_i64(), view["state"].as_str()),
        (Some(0), Some("idle"))
    );
    let sends: Vec<Value> = hub
        .events(&b)
        .await
        .into_iter()
        .filter(|e| e["type"] == "peer.message")
        .collect();
    assert_eq!(sends.len(), 3);
    assert!(sends
        .iter()
        .all(|e| e.get("delivery").is_none_or(Value::is_null)));
    // Each send moves the chain on.
    assert_eq!(sends[0]["chain"]["hops"], 1);
    assert_eq!(sends[0]["chain"]["depth"], 0);

    // The next input carries them, oldest first.
    let (s, v) = hub
        .post(
            &format!("/api/sessions/{b}/input"),
            json!({"text": "go on"}),
        )
        .await;
    assert_eq!(s, 201, "{v}");
    let input = w.expect("session.input").await;
    let p = &input["payload"];
    assert_eq!(p["text"], "go on");
    assert!(p.get("peer").is_none());
    // The owner typed "go on", but the messages of another session in front of it are none of
    // theirs: the input is no `human` one (SPEC 0.219).
    assert!(p.get("human").is_none(), "{p}");
    let prefix = p["peer_prefix"].as_array().unwrap();
    let texts: Vec<&str> = prefix.iter().map(|x| x["text"].as_str().unwrap()).collect();
    assert_eq!(texts, ["note 1", "note 2", "note 3"]);
    assert!(prefix.iter().all(|x| x["from"] == "personal/asker"));
    // A send that comes while that input is on its way waits for the next one.
    fast(
        &mut w,
        &ta,
        "hqc_send",
        json!({"text": "late", "session": "personal/helper"}),
    )
    .await;
    ack_input(&mut w, &input).await;
    hub.wait_session(&b, "the turn", |v| v["state"] == "running")
        .await;
    let left = count(
        &hub,
        "SELECT count(*) FROM peer_buffer WHERE session_id = $1",
        &b,
    )
    .await;
    assert_eq!(left, 1, "the carried ones left the buffer");

    w.event(final_answer(&b, &input, "done")).await;
    hub.post(&format!("/api/sessions/{b}/input"), json!({"text": "next"}))
        .await;
    let input = w.expect("session.input").await;
    let prefix = input["payload"]["peer_prefix"].as_array().unwrap().clone();
    assert_eq!(prefix.len(), 1);
    assert_eq!(prefix[0]["text"], "late");
}

#[tokio::test]
async fn a_full_buffer_drops_the_oldest() {
    // More messages in a row than a session may send per minute (T36): the buffer is tested.
    let hub = TestHub::start_limited(hqc_hub::config::Limits {
        peer_messages_per_session_min: 1000,
        ..Default::default()
    })
    .await;
    let (_, t) = hub.enroll("one").await;
    let (mut w, _) = FakeWorker::online(&hub, &t, WS_PATH).await;
    let (_, ta) = started(&hub, &mut w, "Asker", None).await;
    let (b, _) = started(&hub, &mut w, "Helper", None).await;
    hub.buffer_sends(&b).await;

    for n in 0..51 {
        fast(
            &mut w,
            &ta,
            "hqc_send",
            json!({"text": format!("m{n}"), "session": "personal/helper"}),
        )
        .await;
    }
    let evicted: Vec<Value> = hub
        .events(&b)
        .await
        .into_iter()
        .filter(|e| e["type"] == "system" && e["payload"]["code"] == "peer_evicted")
        .collect();
    assert_eq!(evicted.len(), 1);
    assert!(evicted[0]["payload"]["text"]
        .as_str()
        .unwrap()
        .starts_with("1 message(s)"));
    assert_eq!(
        count(
            &hub,
            "SELECT count(*) FROM peer_buffer WHERE session_id = $1",
            &b
        )
        .await,
        50
    );
    // By size: two messages of 40 KB do not fit 64 KB together.
    let big = "x".repeat(40 * 1024);
    for _ in 0..2 {
        fast(
            &mut w,
            &ta,
            "hqc_send",
            json!({"text": big, "session": "personal/helper"}),
        )
        .await;
    }
    hub.post(&format!("/api/sessions/{b}/input"), json!({"text": "go"}))
        .await;
    let input = w.expect("session.input").await;
    let prefix = input["payload"]["peer_prefix"].as_array().unwrap();
    let bytes: usize = prefix
        .iter()
        .map(|x| x["text"].as_str().unwrap().len())
        .sum();
    assert!(bytes <= 64 * 1024, "{bytes}");
    assert_eq!(
        prefix.last().unwrap()["text"],
        big.as_str(),
        "the newest stays"
    );
    assert!(prefix.iter().all(|x| x["text"] != "m0"));
}

/// The eviction notice names the limits that are on, and only those.
#[tokio::test]
async fn the_eviction_notice_names_only_the_limit_that_is_on() {
    for (limits, sends, size, want) in [
        (
            hqc_hub::config::Limits {
                peer_buffer_bytes: u64::MAX,
                ..Default::default()
            },
            51,
            1,
            "at most 50 messages until its next input",
        ),
        (
            hqc_hub::config::Limits {
                peer_buffer_messages: i64::MAX,
                ..Default::default()
            },
            2,
            40 * 1024,
            "at most 64 KB until its next input",
        ),
    ] {
        let hub = TestHub::start_limited(hqc_hub::config::Limits {
            peer_messages_per_session_min: 1000,
            ..limits
        })
        .await;
        let (_, t) = hub.enroll("one").await;
        let (mut w, _) = FakeWorker::online(&hub, &t, WS_PATH).await;
        let (_, ta) = started(&hub, &mut w, "Asker", None).await;
        let (b, _) = started(&hub, &mut w, "Helper", None).await;
        hub.buffer_sends(&b).await;
        for _ in 0..sends {
            fast(
                &mut w,
                &ta,
                "hqc_send",
                json!({"text": "x".repeat(size), "session": "personal/helper"}),
            )
            .await;
        }
        let text = hub
            .events(&b)
            .await
            .into_iter()
            .find(|e| e["type"] == "system" && e["payload"]["code"] == "peer_evicted")
            .map(|e| e["payload"]["text"].as_str().unwrap().to_string())
            .expect("a peer_evicted notice");
        assert!(text.ends_with(want), "{text}");
        assert!(!text.contains(" / "), "{text}");
        hub.finish().await;
    }
}

#[tokio::test]
async fn a_send_wakes_its_target() {
    let hub = TestHub::start().await;
    let (_, t) = hub.enroll("one").await;
    let (mut w, _) = FakeWorker::online(&hub, &t, WS_PATH).await;
    let (_, ta) = started(&hub, &mut w, "Asker", None).await;
    let (b, _) = started(&hub, &mut w, "Helper", None).await;

    let rid = Uuid::now_v7().to_string();
    let args = json!({"text": "wake up", "session": "personal/helper"});
    let id = call_with(&mut w, &ta, "hqc_send", args.clone(), &rid).await;
    let f = frames(&mut w, 2).await;
    let r = pick(&f, "mcp.result");
    assert_eq!(r["id"], id.as_str());
    assert_eq!(
        r["payload"]["result"],
        json!({"to": "personal/helper", "delivery": "queued", "message_seq": 2})
    );
    let input = pick(&f, "session.input");
    assert_eq!(
        input["payload"]["peer"],
        json!({"from": "personal/asker", "mode": "send"})
    );
    assert_eq!(input["payload"]["text"], "wake up");
    ack_input(&mut w, input).await;
    hub.wait_session(&b, "the turn", |v| v["state"] == "running")
        .await;

    // The same call again: the same result, no second message.
    call_with(&mut w, &ta, "hqc_send", args, &rid).await;
    let r = w.expect("mcp.result").await;
    assert_eq!(r["payload"]["result"]["delivery"], "queued");
    w.expect_silence(Duration::from_millis(200)).await;
    let n = hub
        .events(&b)
        .await
        .iter()
        .filter(|e| e["type"] == "peer.message")
        .count();
    assert_eq!(n, 1);
}

/// SPEC §6: a message sent while the target's text is being written has `payload.during_text`.
#[tokio::test]
async fn a_send_during_the_targets_text_is_marked() {
    let hub = TestHub::start().await;
    let (_, t) = hub.enroll("one").await;
    let (mut w, _) = FakeWorker::online(&hub, &t, WS_PATH).await;
    let (_, ta) = started(&hub, &mut w, "Asker", None).await;
    let (b, _) = started(&hub, &mut w, "Helper", None).await;
    w.event(agent_event(&b, "agent.delta", json!({"text": "Writ"})))
        .await;

    let rid = Uuid::now_v7().to_string();
    let args = json!({"text": "meanwhile", "session": "personal/helper"});
    call_with(&mut w, &ta, "hqc_send", args, &rid).await;
    let f = frames(&mut w, 2).await;
    pick(&f, "mcp.result");
    let events = hub.events(&b).await;
    let sent = events.iter().find(|e| e["type"] == "peer.message").unwrap();
    assert_eq!(sent["payload"]["during_text"], true, "{sent}");
    hub.finish().await;
}

#[tokio::test]
async fn an_ask_times_out_and_a_cancelled_one_is_closed() {
    let hub = TestHub::start().await;
    let (_, t) = hub.enroll("one").await;
    let (mut w, _) = FakeWorker::online(&hub, &t, WS_PATH).await;
    let (a, ta) = started(&hub, &mut w, "Asker", None).await;
    let (b, _) = started(&hub, &mut w, "Helper", None).await;

    let (rid, input) = ask_same_worker(
        &mut w,
        &ta,
        json!({"text": "quick?", "session": "personal/helper", "timeout_s": 1}),
    )
    .await;
    ack_input(&mut w, &input).await;
    let r = w.expect("mcp.result").await;
    assert_eq!(r["payload"]["request_id"], rid.as_str());
    assert_eq!(r["payload"]["error"]["code"], "timeout");
    assert!(r["payload"]["error"]["message"]
        .as_str()
        .unwrap()
        .contains("personal/helper"));
    w.reply(&r["id"], "ack", json!({})).await;
    // The late reply comes to the asker as a message from the target (SPEC 0.302).
    w.send(
        "event",
        json!({"event": final_answer(&b, &input, "too late")}),
    )
    .await;
    let f = frames(&mut w, 2).await;
    let late = pick(&f, "session.input").clone();
    assert_eq!(late["payload"]["session_id"], a.as_str());
    assert_eq!(
        late["payload"]["peer"],
        json!({"from": "personal/helper", "mode": "send"})
    );
    assert_eq!(
        late["payload"]["text"],
        format!(
            "[hqc] Late reply to your hqc_ask (request_id={rid}), which timed out before the \
             answer came:\n\ntoo late"
        )
    );
    ack_input(&mut w, &late).await;
    w.expect_silence(Duration::from_millis(200)).await;

    // `mcp.cancel`: closed, `system ask_cancelled` in the asking session, nothing to B, and a
    // reply after it goes nowhere.
    let (rid, input) = ask_same_worker(
        &mut w,
        &ta,
        json!({"text": "slow?", "session": "personal/helper"}),
    )
    .await;
    ack_input(&mut w, &input).await;
    let id = w
        .send(
            "mcp.cancel",
            json!({"request_id": rid, "reason": "cancelled"}),
        )
        .await;
    let ack = w.expect("ack").await;
    assert_eq!(ack["id"], id.as_str());
    let ev = hub
        .events(&a)
        .await
        .into_iter()
        .find(|e| e["payload"]["code"] == "ask_cancelled")
        .unwrap();
    assert!(ev["payload"]["text"]
        .as_str()
        .unwrap()
        .contains("personal/helper"));
    assert_eq!(
        count(
            &hub,
            "SELECT count(*) FROM pending_requests WHERE session_id = $1 AND closed_at IS NULL",
            &a
        )
        .await,
        0
    );
    w.event(final_answer(&b, &input, "answer")).await;
    w.expect_silence(Duration::from_millis(300)).await;
}

/// A turn on the question that ends with `status idle` naming its input and no final message
/// (the user's "No" to a permission request ends it so, as `POST /stop` does) fails the ask at
/// once instead of at its timeout; the `status idle` after a final message leaves its reply
/// alone.
#[tokio::test]
async fn an_ask_fails_when_the_targets_turn_ends_without_a_reply() {
    let hub = TestHub::start().await;
    let (_, t) = hub.enroll("one").await;
    let (mut w, _) = FakeWorker::online(&hub, &t, WS_PATH).await;
    let (a, ta) = started(&hub, &mut w, "Asker", None).await;
    let (b, _) = started(&hub, &mut w, "Helper", None).await;

    let (_, input) = ask_same_worker(
        &mut w,
        &ta,
        json!({"text": "green?", "session": "personal/helper"}),
    )
    .await;
    ack_input(&mut w, &input).await;
    w.send("event", json!({"event": final_answer(&b, &input, "Yes.")}))
        .await;
    let f = frames(&mut w, 2).await;
    let r = pick(&f, "mcp.result");
    assert_eq!(r["payload"]["result"]["reply"], "Yes.", "{r}");
    w.reply(&r["id"], "ack", json!({})).await;
    w.event(agent_event(
        &b,
        "status",
        json!({"state": "idle", "in_reply_to": input["payload"]["event_id"]}),
    ))
    .await;
    w.expect_silence(Duration::from_millis(200)).await;

    let (rid, input) = ask_same_worker(
        &mut w,
        &ta,
        json!({"text": "deploy?", "session": "personal/helper"}),
    )
    .await;
    ack_input(&mut w, &input).await;
    let started_at = std::time::Instant::now();
    w.send(
        "event",
        json!({"event": agent_event(&b, "status",
                                    json!({"state": "idle", "detail": "error_during_execution",
                                           "in_reply_to": input["payload"]["event_id"]}))}),
    )
    .await;
    let f = frames(&mut w, 2).await;
    let r = pick(&f, "mcp.result");
    assert_eq!(r["payload"]["request_id"], rid.as_str());
    assert_eq!(r["payload"]["error"]["code"], "unavailable", "{r}");
    assert_eq!(
        r["payload"]["error"]["message"],
        "the turn of personal/helper on the question ended without an answer"
    );
    assert!(started_at.elapsed() < Duration::from_secs(5));
    assert_eq!(
        count(
            &hub,
            "SELECT count(*) FROM pending_requests WHERE session_id = $1 AND closed_at IS NULL",
            &a
        )
        .await,
        0
    );
}

/// A text a Stop or a pause cut off (`interrupted`) is no reply (SPEC §7.1): the ask fails at the
/// turn's `status idle` as a turn that ended without an answer, not with the cut text.
#[tokio::test]
async fn an_interrupted_answer_fails_the_ask() {
    let hub = TestHub::start().await;
    let (_, t) = hub.enroll("one").await;
    let (mut w, _) = FakeWorker::online(&hub, &t, WS_PATH).await;
    let (_, ta) = started(&hub, &mut w, "Asker", None).await;
    let (b, _) = started(&hub, &mut w, "Helper", None).await;

    let (rid, input) = ask_same_worker(
        &mut w,
        &ta,
        json!({"text": "deploy?", "session": "personal/helper"}),
    )
    .await;
    ack_input(&mut w, &input).await;
    w.event(agent_event(
        &b,
        "agent.message",
        json!({"text": "Half of the", "final": true, "interrupted": true,
               "in_reply_to": input["payload"]["event_id"]}),
    ))
    .await;
    w.expect_silence(Duration::from_millis(300)).await;
    w.send(
        "event",
        json!({"event": agent_event(&b, "status",
                                    json!({"state": "idle",
                                           "in_reply_to": input["payload"]["event_id"]}))}),
    )
    .await;
    let f = frames(&mut w, 2).await;
    let r = pick(&f, "mcp.result");
    assert_eq!(r["payload"]["request_id"], rid.as_str());
    assert_eq!(r["payload"]["error"]["code"], "unavailable", "{r}");
    assert_eq!(
        r["payload"]["error"]["message"],
        "the turn of personal/helper on the question ended without an answer"
    );
}

/// The worker acks an input outside its outbox and sends turn events through it (SPEC §5.2),
/// so the ack of an ask queued behind input X can reach the hub before the `status idle` of
/// turn X. That status names X (`in_reply_to`) and leaves the ask open; B's turn on the ask
/// then answers it.
#[tokio::test]
async fn the_end_of_an_earlier_turn_leaves_a_queued_ask_open() {
    let hub = TestHub::start().await;
    let (_, t) = hub.enroll("one").await;
    let (mut w, _) = FakeWorker::online(&hub, &t, WS_PATH).await;
    let (_, ta) = started(&hub, &mut w, "Asker", None).await;
    let (b, _) = started(&hub, &mut w, "Helper", None).await;

    let (s, v) = hub
        .post(
            &format!("/api/sessions/{b}/input"),
            json!({"text": "build it"}),
        )
        .await;
    assert_eq!(s, 201, "{v}");
    let x = w.expect("session.input").await;
    ack_input(&mut w, &x).await;
    hub.wait_session(&b, "turn X", |v| v["state"] == "running")
        .await;

    let (rid, input) = ask_same_worker(
        &mut w,
        &ta,
        json!({"text": "green?", "session": "personal/helper"}),
    )
    .await;
    ack_input(&mut w, &input).await;
    hub.wait_session(&b, "the ask delivered", |v| v["queue_len"] == 0)
        .await;
    // A status without `in_reply_to` (an older worker) fails nothing.
    w.event(agent_event(&b, "status", json!({"state": "idle"})))
        .await;
    w.expect_silence(Duration::from_millis(300)).await;
    w.event(agent_event(
        &b,
        "status",
        json!({"state": "idle", "in_reply_to": x["payload"]["event_id"]}),
    ))
    .await;
    w.expect_silence(Duration::from_millis(300)).await;

    w.send("event", json!({"event": final_answer(&b, &input, "Yes.")}))
        .await;
    let f = frames(&mut w, 2).await;
    let r = pick(&f, "mcp.result");
    assert_eq!(r["payload"]["request_id"], rid.as_str());
    assert_eq!(r["payload"]["result"]["reply"], "Yes.", "{r}");
}

#[tokio::test]
async fn the_answer_waits_for_an_offline_worker_and_a_restart_closes_the_ask() {
    let hub = TestHub::start().await;
    let (_, t1) = hub.enroll("one").await;
    let (_, t2) = hub.enroll("two").await;
    let (mut w1, _) = FakeWorker::online(&hub, &t1, WS_PATH).await;
    let (mut w2, _) = FakeWorker::online(&hub, &t2, OTHER_PATH).await;
    let (_, list) = hub.get("/api/workspaces").await;
    let other_ws = list["workspaces"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["path"] == OTHER_PATH)
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let (a, ta) = started(&hub, &mut w1, "Asker", None).await;
    let (b, _) = started(&hub, &mut w2, "Helper", Some(&other_ws)).await;

    for restart in [false, true] {
        let rid = Uuid::now_v7().to_string();
        let id = call_with(
            &mut w1,
            &ta,
            "hqc_ask",
            json!({"text": "status?", "session": "personal/helper"}),
            &rid,
        )
        .await;
        let ack = w1.expect("ack").await;
        assert_eq!(ack["id"], id.as_str());
        let input = w2.expect("session.input").await;
        // The asking worker goes away; the target answers meanwhile.
        w1.close().await;
        hub.wait_session(&a, "worker offline", |v| v["state"] == "worker_offline")
            .await;
        ack_input(&mut w2, &input).await;
        w2.event(final_answer(&b, &input, "all good")).await;

        let boot = if restart { Uuid::now_v7() } else { hub.boot_id };
        let (w, _) = FakeWorker::online_boot(&hub, &t1, WS_PATH, boot).await;
        w1 = w;
        if restart {
            // The call died with the worker: the answer is dropped, never sent.
            w1.expect_silence(Duration::from_millis(300)).await;
            let (r, delivered): (Value, bool) = sqlx::query_as(
                "SELECT result, result_delivered_at IS NOT NULL FROM pending_requests
                 WHERE kind = 'ask' AND request_id = $1",
            )
            .bind(&rid)
            .fetch_one(&hub.app.db)
            .await
            .unwrap();
            assert_eq!(r["payload"]["result"]["reply"], "all good", "{r}");
            assert!(delivered, "not resent");
        } else {
            let r = w1.expect("mcp.result").await;
            assert_eq!(r["payload"]["request_id"], rid.as_str());
            assert_eq!(r["payload"]["result"]["reply"], "all good");
            w1.reply(&r["id"], "ack", json!({})).await;
            let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
            while count(
                &hub,
                "SELECT count(*) FROM pending_requests WHERE session_id = $1
                   AND result_delivered_at IS NOT NULL",
                &a,
            )
            .await
                != 1
            {
                assert!(
                    tokio::time::Instant::now() < deadline,
                    "the ack marks it delivered"
                );
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
    }
}

#[tokio::test]
async fn an_ask_left_open_by_a_restart_before_the_answer_is_closed() {
    let hub = TestHub::start().await;
    let (_, t) = hub.enroll("one").await;
    let (mut w, _) = FakeWorker::online(&hub, &t, WS_PATH).await;
    let (a, ta) = started(&hub, &mut w, "Asker", None).await;
    let (b, _) = started(&hub, &mut w, "Helper", None).await;
    let (rid, input) = ask_same_worker(
        &mut w,
        &ta,
        json!({"text": "status?", "session": "personal/helper"}),
    )
    .await;
    w.close().await;
    let (mut w, _) = FakeWorker::online_boot(&hub, &t, WS_PATH, Uuid::now_v7()).await;
    // The question itself is still B's input after the restart.
    ack_start(&mut w, &b).await;
    let again = w.expect("session.input").await;
    assert_eq!(again["payload"]["event_id"], input["payload"]["event_id"]);
    let open = count(
        &hub,
        "SELECT count(*) FROM pending_requests WHERE session_id = $1 AND closed_at IS NULL",
        &a,
    )
    .await;
    assert_eq!(open, 0, "the asking call is gone with the restart");
    let r: Value = sqlx::query_scalar(
        "SELECT result FROM pending_requests WHERE kind = 'ask' AND request_id = $1",
    )
    .bind(&rid)
    .fetch_one(&hub.app.db)
    .await
    .unwrap();
    assert_eq!(r["payload"]["error"]["code"], "worker_restart", "{r}");
    ack_input(&mut w, &again).await;
    w.event(final_answer(&b, &again, "late")).await;
    w.expect_silence(Duration::from_millis(300)).await;
}

#[tokio::test]
async fn chains_are_limited() {
    let hub = TestHub::start().await;
    let (_, t) = hub.enroll("one").await;
    let (mut w, _) = FakeWorker::online(&hub, &t, WS_PATH).await;
    let (a, ta) = started(&hub, &mut w, "Asker", None).await;
    let (b, tb) = started(&hub, &mut w, "Helper", None).await;
    let (c, _) = started(&hub, &mut w, "Third", None).await;
    for s in [&a, &b, &c] {
        hub.buffer_sends(s).await;
    }

    // A asks B; B's turn runs on that question, so B's messages continue A's chain.
    let (_, input) = ask_same_worker(
        &mut w,
        &ta,
        json!({"text": "q", "session": "personal/helper"}),
    )
    .await;
    ack_input(&mut w, &input).await;
    hub.wait_session(&b, "B's turn", |v| v["state"] == "running")
        .await;
    let chain_of = |events: Vec<Value>| {
        events
            .into_iter()
            .rev()
            .find(|e| e["type"] == "peer.message")
            .unwrap()["chain"]
            .clone()
    };
    let first = chain_of(hub.events(&b).await);
    let r = fast(
        &mut w,
        &tb,
        "hqc_send",
        json!({"text": "fyi", "session": "personal/third"}),
    )
    .await;
    assert!(r.get("result").is_some(), "{r}");
    let sent: Vec<Value> = sqlx::query_scalar(
        "SELECT chain FROM events WHERE type = 'peer.message' AND author->>'id' = $1",
    )
    .bind(&b)
    .fetch_all(&hub.app.db)
    .await
    .unwrap();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["chain_id"], first["chain_id"]);
    assert_eq!(
        (&sent[0]["depth"], &sent[0]["hops"]),
        (&json!(1), &json!(2))
    );

    // At the depth limit an ask is refused, a send still goes; at the hops limit nothing.
    let set = |depth: u8, hops: u8| {
        let chain = json!({"chain_id": first["chain_id"], "depth": depth, "hops": hops});
        let ev = input["payload"]["event_id"].as_str().unwrap().to_string();
        let db = hub.app.db.clone();
        async move {
            sqlx::query("UPDATE events SET chain = $2 WHERE event_id = $1")
                .bind(ev.parse::<Uuid>().unwrap())
                .bind(chain)
                .execute(&db)
                .await
                .unwrap();
        }
    };
    set(3, 5).await;
    let r = fast(
        &mut w,
        &tb,
        "hqc_ask",
        json!({"text": "q", "session": "personal/third"}),
    )
    .await;
    assert_eq!(code(&r), "limit_exceeded");
    let r = fast(
        &mut w,
        &tb,
        "hqc_send",
        json!({"text": "s", "session": "personal/third"}),
    )
    .await;
    assert!(r.get("result").is_some(), "{r}");
    set(1, 20).await;
    let r = fast(
        &mut w,
        &tb,
        "hqc_send",
        json!({"text": "s", "session": "personal/third"}),
    )
    .await;
    assert_eq!(code(&r), "limit_exceeded");
    let r = fast(
        &mut w,
        &tb,
        "hqc_ask",
        json!({"text": "q", "session": "personal/asker"}),
    )
    .await;
    assert_eq!(code(&r), "limit_exceeded");

    // B answers A; then a human's turn starts a new chain.
    w.send("event", json!({"event": final_answer(&b, &input, "done")}))
        .await;
    let f = frames(&mut w, 2).await;
    let r = pick(&f, "mcp.result");
    assert_eq!(r["payload"]["result"]["reply"], "done");
    w.reply(&r["id"], "ack", json!({})).await;
    hub.post(
        &format!("/api/sessions/{b}/input"),
        json!({"text": "carry on"}),
    )
    .await;
    let human = w.expect("session.input").await;
    ack_input(&mut w, &human).await;
    hub.wait_session(&b, "B's turn", |v| v["state"] == "running")
        .await;
    let r = fast(
        &mut w,
        &tb,
        "hqc_send",
        json!({"text": "s", "session": "personal/asker"}),
    )
    .await;
    assert!(r.get("result").is_some(), "{r}");
    let last = chain_of(hub.events(&a).await);
    assert_ne!(last["chain_id"], first["chain_id"]);
    assert_eq!((&last["depth"], &last["hops"]), (&json!(0), &json!(1)));
}

/// SPEC §7.1, §20: the hops limit is the hub's `HQC_PEER_HOPS_PER_CHAIN`: at five, a send from a
/// turn whose chain has four hops goes, and one from a chain of five is refused, naming five.
#[tokio::test]
async fn the_hops_limit_is_the_hub_s_setting() {
    let hub = TestHub::start_limited(hqc_hub::config::Limits {
        peer_hops_per_chain: 5,
        ..Default::default()
    })
    .await;
    let (_, t) = hub.enroll("one").await;
    let (mut w, _) = FakeWorker::online(&hub, &t, WS_PATH).await;
    let (a, ta) = started(&hub, &mut w, "Asker", None).await;
    let (b, tb) = started(&hub, &mut w, "Helper", None).await;
    let (c, _) = started(&hub, &mut w, "Third", None).await;
    for s in [&a, &b, &c] {
        hub.buffer_sends(s).await;
    }
    // A asks B; B's turn runs on that question, so B's sends continue its chain.
    let (_, input) = ask_same_worker(
        &mut w,
        &ta,
        json!({"text": "q", "session": "personal/helper"}),
    )
    .await;
    ack_input(&mut w, &input).await;
    hub.wait_session(&b, "B's turn", |v| v["state"] == "running")
        .await;
    let set = |hops: i32| {
        let ev = input["payload"]["event_id"].as_str().unwrap().to_string();
        let db = hub.app.db.clone();
        async move {
            sqlx::query(
                "UPDATE events SET chain = jsonb_set(chain, '{hops}', to_jsonb($2::int))
                 WHERE event_id = $1",
            )
            .bind(ev.parse::<Uuid>().unwrap())
            .bind(hops)
            .execute(&db)
            .await
            .unwrap();
        }
    };
    let send = json!({"text": "s", "session": "personal/third"});
    set(4).await;
    let r = fast(&mut w, &tb, "hqc_send", send.clone()).await;
    assert!(r.get("result").is_some(), "{r}");
    set(5).await;
    let r = fast(&mut w, &tb, "hqc_send", send).await;
    assert_eq!(code(&r), "limit_exceeded");
    assert!(
        r["error"]["message"]
            .as_str()
            .unwrap()
            .contains("at most 5 messages"),
        "{r}"
    );
}

/// SPEC §10.1: `hqc_ask` whose call's id an open request of another kind holds is refused at
/// once, and its question is not delivered: the message is stored before the request opens, so
/// the id is checked first.
#[tokio::test]
async fn an_ask_whose_id_another_open_request_holds_is_refused_before_its_message_is_sent() {
    let hub = TestHub::start().await;
    let (_, t) = hub.enroll("one").await;
    let (mut w, _) = FakeWorker::online(&hub, &t, WS_PATH).await;
    let (a, ta) = started(&hub, &mut w, "Asker", None).await;
    let (b, _) = started(&hub, &mut w, "Helper", None).await;
    let rid = Uuid::now_v7().to_string();
    assert!(hqc_hub::db::open_request(
        &hub.app.db,
        "approval",
        a.parse().unwrap(),
        &rid,
        &json!({}),
        None,
        None,
    )
    .await
    .unwrap());
    let id = call_with(
        &mut w,
        &ta,
        "hqc_ask",
        json!({"text": "hi", "session": "personal/helper"}),
        &rid,
    )
    .await;
    let r = w.expect("mcp.result").await;
    assert_eq!(r["id"], id.as_str(), "{r}");
    assert_eq!(code(&r["payload"]), "unavailable", "{r}");
    assert_eq!(
        r["payload"]["error"]["message"],
        hqc_hub::db::REQUEST_ID_TAKEN
    );
    w.expect_silence(Duration::from_millis(300)).await;
    assert!(
        !hub.events(&b)
            .await
            .iter()
            .any(|e| e["type"] == "peer.message"),
        "the helper got the question"
    );
    assert_eq!(
        count(
            &hub,
            "SELECT count(*) FROM pending_requests WHERE session_id = $1 AND kind = 'ask'",
            &a
        )
        .await,
        0
    );
    hub.finish().await;
}
