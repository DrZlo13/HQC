//! SPEC §7.1, §17.2: the send buffer of other sessions' messages and a person's slash command.

mod common;

use common::*;
use serde_json::{json, Value};
use uuid::Uuid;

const WS_PATH: &str = "/Users/home-mac/work/hqc";

/// A started session in the personal project, created and reported running in `mode`; its
/// id and token.
async fn session(hub: &TestHub, w: &mut FakeWorker, title: &str, mode: &str) -> (String, String) {
    let pid = hub.personal_project().await;
    let (s, v) = hub
        .post(
            &format!("/api/projects/{pid}/sessions"),
            json!({"title": title, "permission_mode": mode}),
        )
        .await;
    assert_eq!(s, 201, "{v}");
    let sid = v["id"].as_str().unwrap().to_string();
    let f = ack_start(w, &sid).await;
    report(w, &sid, json!({"permission_mode": mode})).await;
    (sid, f["payload"]["session_token"].as_str().unwrap().into())
}

/// `session.state` of a running agent with `extra` fields.
async fn report(w: &mut FakeWorker, sid: &str, extra: Value) {
    let mut p = json!({"session_id": sid, "process_state": "running", "locked_by": "hqc"});
    for (k, v) in extra.as_object().unwrap() {
        p[k] = v.clone();
    }
    let id = w.send("session.state", p).await;
    loop {
        let f = w.recv().await;
        if f["type"] == "ack" && f["id"] == id.as_str() {
            return;
        }
    }
}

/// A person's input to `sid`; its `session.input`, delivered.
async fn human_input(hub: &TestHub, w: &mut FakeWorker, sid: &str) -> Value {
    human_text(hub, w, sid, "go").await
}

/// A person's input `text` to `sid`; its `session.input`, delivered.
async fn human_text(hub: &TestHub, w: &mut FakeWorker, sid: &str, text: &str) -> Value {
    let (s, v) = hub
        .post(&format!("/api/sessions/{sid}/input"), json!({"text": text}))
        .await;
    assert_eq!(s, 201, "{v}");
    let input = input_of(w, vec![], sid).await;
    deliver(w, &input).await;
    input
}

async fn deliver(w: &mut FakeWorker, input: &Value) {
    w.reply(
        &input["id"],
        "ack",
        json!({"event_id": input["payload"]["event_id"]}),
    )
    .await;
}

/// Calls `tool` as the session of `token`; the `mcp.result` payload, or `{"ack": true}` for
/// a deferred call, and the frames that came meanwhile.
async fn call(w: &mut FakeWorker, token: &str, tool: &str, args: Value) -> (Value, Vec<Value>) {
    let id = w
        .send(
            "mcp.call",
            json!({"request_id": Uuid::now_v7().to_string(), "session_token": token,
                   "tool": tool, "args": args}),
        )
        .await;
    let mut other = Vec::new();
    loop {
        let f = w.recv().await;
        if f["id"] == id.as_str() && f["type"] == "mcp.result" {
            assert!(f["payload"].get("error").is_none(), "{f}");
            return (f["payload"].clone(), other);
        }
        if f["id"] == id.as_str() && f["type"] == "ack" {
            return (json!({"ack": true}), other);
        }
        other.push(f);
    }
}

/// The `session.input` of session `sid`: among `seen`, or the next one to come.
async fn input_of(w: &mut FakeWorker, seen: Vec<Value>, sid: &str) -> Value {
    if let Some(f) = seen
        .into_iter()
        .find(|f| f["type"] == "session.input" && f["payload"]["session_id"] == sid)
    {
        return f;
    }
    loop {
        let f = w.expect("session.input").await;
        if f["payload"]["session_id"] == sid {
            return f;
        }
    }
}

async fn send(w: &mut FakeWorker, token: &str, to: &str, text: &str) {
    let (r, _) = call(w, token, "hqc_send", json!({"session": to, "text": text})).await;
    assert_eq!(r["result"]["delivery"], "buffered", "{r}");
}

#[tokio::test]
async fn a_slash_command_leaves_the_buffered_send_for_the_next_input() {
    let hub = TestHub::start().await;
    let (_, t) = hub.enroll("one").await;
    let (mut w, _) = FakeWorker::online(&hub, &t, WS_PATH).await;
    let (a, ta) = session(&hub, &mut w, "A", "ask").await;
    let (b, _) = session(&hub, &mut w, "B", "auto").await;
    for s in [&a, &b] {
        hub.buffer_sends(s).await;
    }
    human_input(&hub, &mut w, &a).await;
    human_input(&hub, &mut w, &b).await;
    send(&mut w, &ta, "personal/b", "from ask").await;

    let cmd = human_text(&hub, &mut w, &b, "/compact").await;
    assert_eq!(cmd["payload"]["text"], "/compact", "{cmd}");
    assert_eq!(cmd["payload"]["peer_prefix"], json!([]), "{cmd}");

    // A file path is no command: it takes the buffer.
    let next = human_text(&hub, &mut w, &b, "/Users/me/part.stl").await;
    assert_eq!(
        next["payload"]["peer_prefix"][0]["text"], "from ask",
        "{next}"
    );
    hub.finish().await;
}
