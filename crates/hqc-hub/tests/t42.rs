//! T42 (SPEC §7, §7.1): replies that come back as a send. While A waits on an ask to B, an
//! `hqc_send` from B to A from B's turn on the question goes with the reply (its text after
//! the final message, its files with the reply's files) instead of A's send buffer; a send
//! from B outside that turn, after the reply, or from another session is buffered as before;
//! a repeat acts once; an ask that closes without a reply buffers what was joined to it.
//! SPEC 0.302: an ask may join the target's running turn (`joined` ack), and then only the
//! target's first send to the asker answers it; an ask of a turn of its own that timed out gets
//! the reply that comes later as a message.

mod common;

use std::time::Duration;

use common::*;
use serde_json::{json, Value};
use uuid::Uuid;

const WS_PATH: &str = "/Users/home-mac/work/hqc";
const OTHER_PATH: &str = "/Users/home-mac/work/other";
const SEPARATOR: &str = hqc_hub::peers::JOINED_SEPARATOR;

/// Two workers of one owner: A (`personal/asker`) on the first; B (`personal/helper`) and C
/// (`personal/third`) on the second. Returns the workers, their tokens and the sessions with
/// their session tokens.
struct Setup {
    w1: FakeWorker,
    w2: FakeWorker,
    t1: String,
    t2: String,
    a: (String, String),
    b: (String, String),
    c: (String, String),
}

async fn setup(hub: &TestHub) -> Setup {
    let (_, t1) = hub.enroll("one").await;
    let (_, t2) = hub.enroll("two").await;
    let (mut w1, _) = FakeWorker::online(hub, &t1, WS_PATH).await;
    let (mut w2, _) = FakeWorker::online(hub, &t2, OTHER_PATH).await;
    let (_, list) = hub.get("/api/workspaces").await;
    let ws_of = |path: &str| -> String {
        list["workspaces"]
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["path"] == path)
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let a = started(hub, &mut w1, "Asker", &ws_of(WS_PATH)).await;
    let b = started(hub, &mut w2, "Helper", &ws_of(OTHER_PATH)).await;
    let c = started(hub, &mut w2, "Third", &ws_of(OTHER_PATH)).await;
    Setup {
        w1,
        w2,
        t1,
        t2,
        a,
        b,
        c,
    }
}

async fn started(hub: &TestHub, w: &mut FakeWorker, title: &str, ws: &str) -> (String, String) {
    let pid = hub.personal_project().await;
    let (s, v) = hub
        .post(
            &format!("/api/projects/{pid}/sessions"),
            json!({"title": title, "workspace_id": ws}),
        )
        .await;
    assert_eq!(s, 201, "{v}");
    let sid = v["id"].as_str().unwrap().to_string();
    let f = ack_start(w, &sid).await;
    (sid, f["payload"]["session_token"].as_str().unwrap().into())
}

/// `PUT /worker/artifacts` for `session` with worker token `token`: the artifact's id.
async fn upload(hub: &TestHub, token: &str, session: &str, name: &str, body: &[u8]) -> String {
    let r = hub
        .http
        .put(format!("{}/worker/artifacts", hub.base))
        .bearer_auth(token)
        .header("x-hqc-session-id", session)
        .header("x-hqc-artifact-name", hqc_hub::artifacts::pct(name))
        .body(body.to_vec())
        .send()
        .await
        .unwrap();
    assert!(r.status().is_success(), "{}", r.status());
    let v: Value = r.json().await.unwrap();
    v["id"].as_str().unwrap().to_string()
}

/// What `GET /worker/artifacts/{id}` gives worker token `token`: status and body.
async fn download(hub: &TestHub, token: &str, id: &str) -> (u16, Vec<u8>) {
    let r = hub
        .http
        .get(format!("{}/worker/artifacts/{id}", hub.base))
        .bearer_auth(token)
        .send()
        .await
        .unwrap();
    let s = r.status().as_u16();
    (s, r.bytes().await.unwrap().to_vec())
}

async fn call(w: &mut FakeWorker, token: &str, tool: &str, args: Value, rid: &str) -> String {
    w.send(
        "mcp.call",
        json!({"request_id": rid, "session_token": token, "tool": tool, "args": args}),
    )
    .await
}

/// A fast call's `mcp.result` payload.
async fn fast(w: &mut FakeWorker, token: &str, tool: &str, args: Value, rid: &str) -> Value {
    let id = call(w, token, tool, args, rid).await;
    let r = w.expect("mcp.result").await;
    assert_eq!(r["id"], id.as_str(), "{r}");
    r["payload"].clone()
}

async fn ack_input(w: &mut FakeWorker, input: &Value) {
    w.reply(
        &input["id"],
        "ack",
        json!({"event_id": input["payload"]["event_id"]}),
    )
    .await;
}

/// A asks B `text`: the call's `request_id` and B's `session.input` (not acked).
async fn ask(s: &mut Setup, args: Value) -> (String, Value) {
    let rid = Uuid::now_v7().to_string();
    let id = call(&mut s.w1, &s.a.1, "hqc_ask", args, &rid).await;
    let ack = s.w1.expect("ack").await;
    assert_eq!(ack["id"], id.as_str());
    let input = s.w2.expect("session.input").await;
    assert_eq!(input["payload"]["peer"]["mode"], "ask");
    (rid, input)
}

fn final_answer(session: &str, input: &Value, text: &str) -> Value {
    agent_event(
        session,
        "agent.message",
        json!({"text": text, "final": true, "in_reply_to": input["payload"]["event_id"]}),
    )
}

/// `peer_prefix` texts of A's next input.
async fn a_buffer(hub: &TestHub, s: &mut Setup) -> Vec<String> {
    let a = &s.a.0;
    hub.post(&format!("/api/sessions/{a}/input"), json!({"text": "next"}))
        .await;
    let input = s.w1.expect("session.input").await;
    input["payload"]["peer_prefix"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["text"].as_str().unwrap().to_string())
        .collect()
}

#[tokio::test]
async fn a_send_from_the_answering_turn_joins_the_reply_with_its_files() {
    let hub = TestHub::start().await;
    let mut s = setup(&hub).await;
    hub.buffer_sends(&s.a.0).await;
    let (b, tb) = s.b.clone();
    let (_, tc) = s.c.clone();
    let (rid, input) = ask(
        &mut s,
        json!({"text": "Fix the file", "session": "personal/helper"}),
    )
    .await;
    ack_input(&mut s.w2, &input).await;

    // Another session's send to A meanwhile: buffered as before.
    let r = fast(
        &mut s.w2,
        &tc,
        "hqc_send",
        json!({"text": "from C", "session": "personal/asker"}),
        &Uuid::now_v7().to_string(),
    )
    .await;
    assert_eq!(r["result"]["delivery"], "buffered", "{r}");

    // B's turn on the question: an hqc_attach, then a send to A with a file.
    let png = upload(&hub, &s.t2, &b, "shot.png", b"\x89PNG").await;
    fast(
        &mut s.w2,
        &tb,
        "hqc_attach",
        json!({"artifact_id": png}),
        &Uuid::now_v7().to_string(),
    )
    .await;
    let fixed = upload(&hub, &s.t2, &b, "fixed.txt", b"fixed").await;
    let send_rid = Uuid::now_v7().to_string();
    let send = json!({"text": "Here is the fixed file", "session": "personal/asker",
                      "artifact_ids": [fixed]});
    let r = fast(&mut s.w2, &tb, "hqc_send", send.clone(), &send_rid).await;
    let seq_in_a = r["result"]["message_seq"].clone();
    assert!(seq_in_a.is_i64(), "{r}");
    assert_eq!(
        r["result"],
        json!({"to": "personal/asker", "delivery": "with_reply", "message_seq": seq_in_a})
    );
    // A repeat acts once and answers the same.
    let again = fast(&mut s.w2, &tb, "hqc_send", send, &send_rid).await;
    assert_eq!(again["result"], r["result"]);
    s.w1.expect_silence(Duration::from_millis(200)).await;
    let a_msgs: Vec<Value> = hub
        .events(&s.a.0)
        .await
        .into_iter()
        .filter(|e| e["type"] == "peer.message")
        .collect();
    assert_eq!(a_msgs.len(), 2, "C's and B's, once each");
    assert!(a_msgs.iter().all(|m| m.get("delivery").is_none()));

    s.w2.event(final_answer(&b, &input, "Done.")).await;
    let r = s.w1.expect("mcp.result").await;
    assert_eq!(
        r["payload"],
        json!({"request_id": rid, "result": {
            "from": "personal/helper",
            "reply": format!("Done.{SEPARATOR}Here is the fixed file"),
            "files": [
                {"artifact_id": png, "name": "shot.png", "kind": "image"},
                {"artifact_id": fixed, "name": "fixed.txt", "kind": "text"},
            ],
            "message_seq": 2,
        }})
    );
    s.w1.reply(&r["id"], "ack", json!({})).await;
    assert_eq!(
        download(&hub, &s.t1, &fixed).await,
        (200, b"fixed".to_vec())
    );

    // A's buffer has C's message only: B's went with the reply.
    assert_eq!(a_buffer(&hub, &mut s).await, ["from C"]);
}

#[tokio::test]
async fn sends_outside_the_answering_turn_are_buffered() {
    let hub = TestHub::start().await;
    let mut s = setup(&hub).await;
    hub.buffer_sends(&s.a.0).await;
    let (b, tb) = s.b.clone();

    // B is in a turn on the user's input when the question comes; a send from that turn is
    // not part of the reply, although the ask is open.
    hub.post(&format!("/api/sessions/{b}/input"), json!({"text": "work"}))
        .await;
    let user = s.w2.expect("session.input").await;
    ack_input(&mut s.w2, &user).await;
    let (_, input) = ask(
        &mut s,
        json!({"text": "Status?", "session": "personal/helper"}),
    )
    .await;
    let r = fast(
        &mut s.w2,
        &tb,
        "hqc_send",
        json!({"text": "from the user's turn", "session": "personal/asker"}),
        &Uuid::now_v7().to_string(),
    )
    .await;
    assert_eq!(r["result"]["delivery"], "buffered", "{r}");
    // The same with the turn named by the worker.
    let id =
        s.w2.send(
            "mcp.call",
            json!({"request_id": Uuid::now_v7().to_string(), "session_token": tb,
                   "tool": "hqc_send", "turn_input": user["payload"]["event_id"],
                   "args": {"text": "named turn", "session": "personal/asker"}}),
        )
        .await;
    let r = s.w2.expect("mcp.result").await;
    assert_eq!(r["id"], id.as_str());
    assert_eq!(r["payload"]["result"]["delivery"], "buffered", "{r}");

    // The answering turn ends first; a send after the reply is a normal send.
    ack_input(&mut s.w2, &input).await;
    s.w2.event(final_answer(&b, &input, "Green.")).await;
    let r = s.w1.expect("mcp.result").await;
    assert_eq!(
        r["payload"]["result"],
        json!({"from": "personal/helper", "reply": "Green.", "message_seq": 3})
    );
    s.w1.reply(&r["id"], "ack", json!({})).await;
    let r = fast(
        &mut s.w2,
        &tb,
        "hqc_send",
        json!({"text": "after the reply", "session": "personal/asker"}),
        &Uuid::now_v7().to_string(),
    )
    .await;
    assert_eq!(r["result"]["delivery"], "buffered", "{r}");

    assert_eq!(
        a_buffer(&hub, &mut s).await,
        ["from the user's turn", "named turn", "after the reply"]
    );
}

#[tokio::test]
async fn an_ask_that_gets_no_reply_buffers_its_joined_sends() {
    let hub = TestHub::start().await;
    let mut s = setup(&hub).await;
    let (_, tb) = s.b.clone();
    let (rid, input) = ask(
        &mut s,
        json!({"text": "quick?", "session": "personal/helper", "timeout_s": 1}),
    )
    .await;
    ack_input(&mut s.w2, &input).await;
    let r = fast(
        &mut s.w2,
        &tb,
        "hqc_send",
        json!({"text": "partial answer", "session": "personal/asker"}),
        &Uuid::now_v7().to_string(),
    )
    .await;
    assert_eq!(r["result"]["delivery"], "with_reply", "{r}");
    let r = s.w1.expect("mcp.result").await;
    assert_eq!(r["payload"]["request_id"], rid.as_str());
    assert_eq!(r["payload"]["error"]["code"], "timeout");
    s.w1.reply(&r["id"], "ack", json!({})).await;
    assert_eq!(a_buffer(&hub, &mut s).await, ["partial answer"]);
}

/// B is in a turn on a person's input: that input's `session.input`, acked, B running.
async fn busy(hub: &TestHub, s: &mut Setup) -> Value {
    let b = s.b.0.clone();
    hub.post(&format!("/api/sessions/{b}/input"), json!({"text": "work"}))
        .await;
    let user = s.w2.expect("session.input").await;
    ack_input(&mut s.w2, &user).await;
    hub.wait_session(&b, "running", |v| v["state"] == "running")
        .await;
    user
}

/// B takes the question into its running turn: the ack is `joined`.
async fn join(s: &mut Setup, input: &Value) {
    s.w2.reply(
        &input["id"],
        "ack",
        json!({"event_id": input["payload"]["event_id"], "joined": true}),
    )
    .await;
}

/// The `seq` in B of the question `input`.
async fn question_seq(hub: &TestHub, b: &str, input: &Value) -> Value {
    hub.events(b)
        .await
        .into_iter()
        .find(|e| e["event_id"] == input["payload"]["event_id"])
        .unwrap()["seq"]
        .clone()
}

/// A `joined` ack on an `hqc_ask` (SPEC 0.302): the question is kept as joined and no turn
/// opens for it.
#[tokio::test]
async fn an_ask_acked_as_joined_is_kept_and_opens_no_turn() {
    let hub = TestHub::start().await;
    let mut s = setup(&hub).await;
    let b = s.b.0.clone();
    let (_, input) = ask(
        &mut s,
        json!({"text": "Fix the file", "session": "personal/helper"}),
    )
    .await;
    let event_id = input["payload"]["event_id"].clone();
    join(&mut s, &input).await;
    // The hub reads a worker's frames in order: once this one is acked, so is the ack.
    s.w2.send(
        "session.state",
        json!({"session_id": b, "process_state": "running", "locked_by": "hqc"}),
    )
    .await;
    s.w2.expect("ack").await;
    let v = hub.session(&b).await;
    assert_eq!(v["state"], "idle", "{v}");
    let events = hub.events(&b).await;
    let m = events.iter().find(|e| e["event_id"] == event_id).unwrap();
    assert_eq!(m["type"], "peer.message", "{m}");
    assert_eq!(m["delivery"], "delivered");
    assert_eq!(m["payload"]["joined"], true, "{m}");
}

/// The first send of the target to the asker is the reply to an ask that joined its turn: the
/// asker gets it at once, with the send's files, and the turn's final message answers nothing
/// more.
#[tokio::test]
async fn a_send_from_the_target_answers_a_joined_ask_at_once() {
    let hub = TestHub::start().await;
    let mut s = setup(&hub).await;
    hub.buffer_sends(&s.a.0).await;
    let (b, tb) = s.b.clone();
    let user = busy(&hub, &mut s).await;
    let (rid, input) = ask(
        &mut s,
        json!({"text": "Fix the file", "session": "personal/helper"}),
    )
    .await;
    join(&mut s, &input).await;
    s.w1.expect_silence(Duration::from_millis(200)).await;

    // What the turn handed over with `hqc_attach` is not part of this reply: the header of a
    // joined ask says to return files in `files` of `hqc_send`.
    let png = upload(&hub, &s.t2, &b, "shot.png", b"\x89PNG").await;
    fast(
        &mut s.w2,
        &tb,
        "hqc_attach",
        json!({"artifact_id": png}),
        &Uuid::now_v7().to_string(),
    )
    .await;
    let fixed = upload(&hub, &s.t2, &b, "fixed.txt", b"fixed").await;
    let send_rid = Uuid::now_v7().to_string();
    let send = json!({"text": "Here is the fixed file", "session": "personal/asker",
                      "artifact_ids": [fixed]});
    let r = fast(&mut s.w2, &tb, "hqc_send", send.clone(), &send_rid).await;
    let seq_in_a = r["result"]["message_seq"].clone();
    assert_eq!(
        r["result"],
        json!({"to": "personal/asker", "delivery": "with_reply", "message_seq": seq_in_a})
    );
    let reply = s.w1.expect("mcp.result").await;
    assert_eq!(
        reply["payload"],
        json!({"request_id": rid, "result": {
            "from": "personal/helper",
            "reply": "Here is the fixed file",
            "files": [{"artifact_id": fixed, "name": "fixed.txt", "kind": "text"}],
            "message_seq": question_seq(&hub, &b, &input).await,
        }})
    );
    s.w1.reply(&reply["id"], "ack", json!({})).await;
    assert_eq!(
        download(&hub, &s.t1, &fixed).await,
        (200, b"fixed".to_vec())
    );
    assert_ne!(download(&hub, &s.t1, &png).await.0, 200);

    // A repeat of the send acts once and answers the same.
    let again = fast(&mut s.w2, &tb, "hqc_send", send, &send_rid).await;
    assert_eq!(again["result"], r["result"]);
    // The message stands in A as any send that goes with a reply, once, and is not queued.
    let a_msgs: Vec<Value> = hub
        .events(&s.a.0)
        .await
        .into_iter()
        .filter(|e| e["type"] == "peer.message")
        .collect();
    assert_eq!(a_msgs.len(), 1, "{a_msgs:?}");
    assert!(a_msgs[0].get("delivery").is_none(), "{}", a_msgs[0]);
    // Marked as the reply of the ask, for the feed to show it once.
    assert_eq!(
        a_msgs[0]["payload"]["reply_to_ask"],
        rid.as_str(),
        "{}",
        a_msgs[0]
    );
    // The turn's final message has no ask to answer, and no message is forwarded.
    s.w2.event(final_answer(&b, &user, "Done.")).await;
    s.w1.expect_silence(Duration::from_millis(300)).await;
    assert!(a_buffer(&hub, &mut s).await.is_empty());
}

/// The timeout says the reply comes later as a message.
#[tokio::test]
async fn the_timeout_says_the_reply_comes_later() {
    let hub = TestHub::start().await;
    let mut s = setup(&hub).await;
    let (rid, _) = ask(
        &mut s,
        json!({"text": "quick?", "session": "personal/helper", "timeout_s": 1}),
    )
    .await;
    let r = s.w1.expect("mcp.result").await;
    assert_eq!(r["payload"]["request_id"], rid.as_str());
    assert_eq!(
        r["payload"]["error"],
        json!({"code": "timeout", "message": "no reply from personal/helper in time; a reply that comes later reaches you as a message from personal/helper"})
    );
}

/// The `session.input` A gets for the late reply `text` to ask `rid`, acked.
async fn late_reply(s: &mut Setup, rid: &str, text: &str) -> Value {
    let f = s.w1.expect("session.input").await;
    assert_eq!(f["payload"]["peer"]["mode"], "send", "{f}");
    assert_eq!(f["payload"]["peer"]["from"], "personal/helper", "{f}");
    assert_eq!(
        f["payload"]["text"],
        format!(
            "[hqc] Late reply to your hqc_ask (request_id={rid}), which timed out before the \
             answer came:\n\n{text}"
        )
    );
    ack_input(&mut s.w1, &f).await;
    f
}

/// The question of a timed-out ask runs as a turn of its own: the final message that answers it
/// is forwarded to the asker as a message, once.
#[tokio::test]
async fn a_late_final_is_forwarded_once_as_a_message() {
    let hub = TestHub::start().await;
    let mut s = setup(&hub).await;
    let b = s.b.0.clone();
    let (rid, input) = ask(
        &mut s,
        json!({"text": "slow?", "session": "personal/helper", "timeout_s": 1}),
    )
    .await;
    let r = s.w1.expect("mcp.result").await;
    assert_eq!(r["payload"]["error"]["code"], "timeout");
    s.w1.reply(&r["id"], "ack", json!({})).await;
    ack_input(&mut s.w2, &input).await;
    s.w2.event(final_answer(&b, &input, "Done.")).await;
    late_reply(&mut s, &rid, "Done.").await;
    // The reply is the message; the ask waits for no more.
    s.w2.event(final_answer(&b, &input, "Again.")).await;
    s.w1.expect_silence(Duration::from_millis(300)).await;
}

/// A joined ask that timed out is not answered by anything the target does afterwards: its
/// `hqc_send` to the asker is a send like any other (no `reply_to_ask`), and no final message of
/// its turns is forwarded as a late reply, also one that names the question.
#[tokio::test]
async fn a_late_joined_ask_gets_the_targets_send_as_an_ordinary_message() {
    let hub = TestHub::start().await;
    let mut s = setup(&hub).await;
    let (a, b, tb) = (s.a.0.clone(), s.b.0.clone(), s.b.1.clone());
    let user = busy(&hub, &mut s).await;
    let (rid, input) = ask(
        &mut s,
        json!({"text": "slow?", "session": "personal/helper", "timeout_s": 1}),
    )
    .await;
    let r = s.w1.expect("mcp.result").await;
    assert_eq!(r["payload"]["error"]["code"], "timeout");
    s.w1.reply(&r["id"], "ack", json!({})).await;
    join(&mut s, &input).await;
    s.w2.event(final_answer(&b, &user, "Done.")).await;
    s.w2.event(final_answer(&b, &input, "Done, naming the question."))
        .await;
    s.w1.expect_silence(Duration::from_millis(300)).await;
    let r = fast(
        &mut s.w2,
        &tb,
        "hqc_send",
        json!({"text": "Here it is", "session": "personal/asker"}),
        &Uuid::now_v7().to_string(),
    )
    .await;
    assert_eq!(r["result"]["delivery"], "queued", "{r}");
    let f = s.w1.expect("session.input").await;
    assert_eq!(f["payload"]["text"], "Here it is");
    let sends: Vec<Value> = hub
        .events(&a)
        .await
        .into_iter()
        .filter(|e| e["type"] == "peer.message")
        .collect();
    assert_eq!(sends.len(), 1, "{sends:?}");
    assert!(
        sends[0]["payload"].get("reply_to_ask").is_none(),
        "{}",
        sends[0]
    );
    assert!(!late_marked(&hub, &rid).await);
}

/// Whether the ask `rid` still waits for a late reply (`payload.late`).
async fn late_marked(hub: &TestHub, rid: &str) -> bool {
    sqlx::query_scalar(
        "SELECT payload ? 'late' FROM pending_requests WHERE kind = 'ask' AND request_id = $1",
    )
    .bind(rid)
    .fetch_one(&hub.app.db)
    .await
    .unwrap()
}
/// `session.state` of a running agent in `mode`, the frame acked.
async fn report_mode(w: &mut FakeWorker, sid: &str, mode: &str) {
    let id = w
        .send(
            "session.state",
            json!({"session_id": sid, "process_state": "running", "locked_by": "hqc",
                   "permission_mode": mode}),
        )
        .await;
    loop {
        let f = w.recv().await;
        if f["type"] == "ack" && f["id"] == id.as_str() {
            return;
        }
    }
}

/// A send of a third session to the asker is not the reply to an ask of the target: it is
/// buffered as any send, and the target's own send answers the ask without it.
#[tokio::test]
async fn a_send_from_a_third_session_does_not_answer_a_joined_ask() {
    let hub = TestHub::start().await;
    let mut s = setup(&hub).await;
    hub.buffer_sends(&s.a.0).await;
    let (b, tb) = s.b.clone();
    let (_, tc) = s.c.clone();
    busy(&hub, &mut s).await;
    let (rid, input) = ask(
        &mut s,
        json!({"text": "Status?", "session": "personal/helper"}),
    )
    .await;
    join(&mut s, &input).await;
    let r = fast(
        &mut s.w2,
        &tc,
        "hqc_send",
        json!({"text": "from C", "session": "personal/asker"}),
        &Uuid::now_v7().to_string(),
    )
    .await;
    assert_eq!(r["result"]["delivery"], "buffered", "{r}");
    s.w1.expect_silence(Duration::from_millis(200)).await;
    fast(
        &mut s.w2,
        &tb,
        "hqc_send",
        json!({"text": "Green.", "session": "personal/asker"}),
        &Uuid::now_v7().to_string(),
    )
    .await;
    let r = s.w1.expect("mcp.result").await;
    assert_eq!(
        r["payload"],
        json!({"request_id": rid, "result": {
            "from": "personal/helper",
            "reply": "Green.",
            "message_seq": question_seq(&hub, &b, &input).await,
        }})
    );
    assert_eq!(a_buffer(&hub, &mut s).await, ["from C"]);
}

/// Two asks of one asker joined the turn: the first send of the target answers the oldest, the
/// second send the other.
#[tokio::test]
async fn two_joined_asks_are_answered_one_per_send() {
    let hub = TestHub::start().await;
    let mut s = setup(&hub).await;
    hub.buffer_sends(&s.a.0).await;
    let tb = s.b.1.clone();
    busy(&hub, &mut s).await;
    let (first, q1) = ask(
        &mut s,
        json!({"text": "One?", "session": "personal/helper"}),
    )
    .await;
    join(&mut s, &q1).await;
    let (second, q2) = ask(
        &mut s,
        json!({"text": "Two?", "session": "personal/helper"}),
    )
    .await;
    join(&mut s, &q2).await;
    for (rid, text) in [(&first, "Answer one"), (&second, "Answer two")] {
        fast(
            &mut s.w2,
            &tb,
            "hqc_send",
            json!({"text": text, "session": "personal/asker"}),
            &Uuid::now_v7().to_string(),
        )
        .await;
        let r = s.w1.expect("mcp.result").await;
        assert_eq!(r["payload"]["request_id"], rid.as_str(), "{r}");
        assert_eq!(r["payload"]["result"]["reply"], text, "{r}");
        s.w1.reply(&r["id"], "ack", json!({})).await;
    }
}
/// A late reply carries the chain the target's own `hqc_send` would (T39): the target in Ask
/// answering an asker in Allow all does not get its text run in Allow all.
#[tokio::test]
async fn a_late_reply_is_capped_by_the_target_not_the_asker() {
    let hub = TestHub::start().await;
    let mut s = setup(&hub).await;
    let (a, b) = (s.a.0.clone(), s.b.0.clone());
    report_mode(&mut s.w1, &a, "allow_all").await;
    report_mode(&mut s.w2, &b, "ask").await;
    let (rid, input) = ask(
        &mut s,
        json!({"text": "slow?", "session": "personal/helper", "timeout_s": 1}),
    )
    .await;
    assert_eq!(input["payload"]["permission_cap"], "allow_all", "{input}");
    let r = s.w1.expect("mcp.result").await;
    assert_eq!(r["payload"]["error"]["code"], "timeout");
    s.w1.reply(&r["id"], "ack", json!({})).await;
    ack_input(&mut s.w2, &input).await;
    s.w2.event(final_answer(&b, &input, "Done.")).await;
    let f = late_reply(&mut s, &rid, "Done.").await;
    assert_eq!(f["payload"]["permission_cap"], "ask", "{f}");
}

/// A late reply to an asker that does not wake on a send waits in its send buffer, once.
#[tokio::test]
async fn a_late_reply_to_a_buffering_asker_is_buffered_once() {
    let hub = TestHub::start().await;
    let mut s = setup(&hub).await;
    hub.buffer_sends(&s.a.0).await;
    let b = s.b.0.clone();
    let (rid, input) = ask(
        &mut s,
        json!({"text": "slow?", "session": "personal/helper", "timeout_s": 1}),
    )
    .await;
    let r = s.w1.expect("mcp.result").await;
    assert_eq!(r["payload"]["error"]["code"], "timeout");
    s.w1.reply(&r["id"], "ack", json!({})).await;
    ack_input(&mut s.w2, &input).await;
    s.w2.event(final_answer(&b, &input, "Done.")).await;
    s.w2.event(final_answer(&b, &input, "Again.")).await;
    s.w1.expect_silence(Duration::from_millis(300)).await;
    assert_eq!(
        a_buffer(&hub, &mut s).await,
        [format!(
            "[hqc] Late reply to your hqc_ask (request_id={rid}), which timed out before the \
             answer came:\n\nDone."
        )]
    );
}

/// An `hqc_ask` the runtime carried into its next turn (SPEC 0.302): the worker sends `status
/// running`, which opens the turn on the hub, and then acks the question `joined`. The ask follows
/// that turn: it does not fail, the turn's final message answers it no more than any, and the
/// target's `hqc_send` to the asker does.
#[tokio::test]
async fn a_carried_ask_follows_the_turn_the_worker_opens() {
    let hub = TestHub::start().await;
    let mut s = setup(&hub).await;
    let (b, tb) = s.b.clone();
    let (rid, input) = ask(
        &mut s,
        json!({"text": "Status?", "session": "personal/helper"}),
    )
    .await;
    s.w2.send(
        "session.state",
        json!({"session_id": b, "process_state": "running", "locked_by": "hqc"}),
    )
    .await;
    s.w2.expect("ack").await;
    s.w2.event(agent_event(&b, "status", json!({"state": "running"})))
        .await;
    join(&mut s, &input).await;
    hub.wait_session(&b, "running", |v| v["state"] == "running")
        .await;
    s.w1.expect_silence(Duration::from_millis(300)).await;
    // The turn's final message names the input carried after the ask: it answers nothing.
    let other = json!({"payload": {"event_id": Uuid::now_v7().to_string()}});
    s.w2.event(final_answer(&b, &other, "Not for you.")).await;
    // The CLI carried only the ask: the turn ends naming it, and the ask stays open.
    s.w2.event(agent_event(
        &b,
        "status",
        json!({"state": "idle", "in_reply_to": input["payload"]["event_id"]}),
    ))
    .await;
    s.w1.expect_silence(Duration::from_millis(300)).await;
    fast(
        &mut s.w2,
        &tb,
        "hqc_send",
        json!({"text": "Green.", "session": "personal/asker"}),
        &Uuid::now_v7().to_string(),
    )
    .await;
    let r = s.w1.expect("mcp.result").await;
    assert_eq!(
        r["payload"],
        json!({"request_id": rid, "result": {
            "from": "personal/helper",
            "reply": "Green.",
            "message_seq": question_seq(&hub, &b, &input).await,
        }})
    );
}
/// Archiving the target kills its process and closes its turn, and no turn of it answers any ask
/// after that: both an ask of a turn of its own, whose input is not the last one delivered (a
/// person's message and another ask joined after it), and an ask that joined the turn fail at
/// once, and the final message a later run of the session writes answers neither.
#[tokio::test]
async fn archiving_the_target_fails_every_ask_on_it() {
    let hub = TestHub::start().await;
    let mut s = setup(&hub).await;
    let b = s.b.0.clone();
    let (own, q1) = ask(
        &mut s,
        json!({"text": "Status?", "session": "personal/helper"}),
    )
    .await;
    ack_input(&mut s.w2, &q1).await;
    hub.wait_session(&b, "running", |v| v["state"] == "running")
        .await;
    hub.post(
        &format!("/api/sessions/{b}/input"),
        json!({"text": "and this"}),
    )
    .await;
    let y = s.w2.expect("session.input").await;
    join(&mut s, &y).await;
    let (joined, q2) = ask(
        &mut s,
        json!({"text": "And?", "session": "personal/helper"}),
    )
    .await;
    join(&mut s, &q2).await;
    // The hub reads the acks before it serves the next request on the same worker.
    s.w2.send(
        "session.state",
        json!({"session_id": b, "process_state": "running", "locked_by": "hqc"}),
    )
    .await;
    s.w2.expect("ack").await;
    hub.post(&format!("/api/sessions/{b}/archive"), json!({}))
        .await;
    let mut failed = Vec::new();
    for _ in 0..2 {
        let r = s.w1.expect("mcp.result").await;
        assert_eq!(r["payload"]["error"]["code"], "unavailable", "{r}");
        assert_eq!(
            r["payload"]["error"]["message"], "personal/helper was archived before it answered",
            "{r}"
        );
        failed.push(r["payload"]["request_id"].as_str().unwrap().to_string());
        s.w1.reply(&r["id"], "ack", json!({})).await;
    }
    failed.sort();
    let mut expected = vec![own, joined];
    expected.sort();
    assert_eq!(failed, expected);
    hub.post(&format!("/api/sessions/{b}/unarchive"), json!({}))
        .await;
    // The kill the archive sent comes first on the worker's socket.
    s.w2.expect("session.kill").await;
    s.w2.event(final_answer(&b, &q1, "Unrelated.")).await;
    s.w1.expect_silence(Duration::from_millis(300)).await;
}

/// No final message answers an ask whose question joined a turn, also one that names the
/// question (a carried turn can): the ask stays open, and the target's `hqc_send` to the asker
/// answers it.
#[tokio::test]
async fn no_final_message_answers_a_joined_ask() {
    let hub = TestHub::start().await;
    let mut s = setup(&hub).await;
    let (b, tb) = s.b.clone();
    let user = busy(&hub, &mut s).await;
    let (rid, input) = ask(
        &mut s,
        json!({"text": "Status?", "session": "personal/helper"}),
    )
    .await;
    join(&mut s, &input).await;
    s.w2.event(final_answer(&b, &user, "Done.")).await;
    s.w2.event(final_answer(&b, &input, "Done, naming the question."))
        .await;
    // The end of a turn that names the ask (a carried turn can) fails nothing either.
    s.w2.event(agent_event(
        &b,
        "status",
        json!({"state": "idle", "in_reply_to": input["payload"]["event_id"]}),
    ))
    .await;
    s.w1.expect_silence(Duration::from_millis(300)).await;
    fast(
        &mut s.w2,
        &tb,
        "hqc_send",
        json!({"text": "Green.", "session": "personal/asker"}),
        &Uuid::now_v7().to_string(),
    )
    .await;
    let r = s.w1.expect("mcp.result").await;
    assert_eq!(r["payload"]["request_id"], rid.as_str(), "{r}");
    assert_eq!(r["payload"]["result"]["reply"], "Green.", "{r}");
}

/// The asker is archived while its ask waits for a late reply: the final message that would have
/// answered it stores nothing in the asker, and the ask waits no more.
#[tokio::test]
async fn a_late_reply_is_not_stored_in_an_archived_asker() {
    let hub = TestHub::start().await;
    let mut s = setup(&hub).await;
    let (a, b) = (s.a.0.clone(), s.b.0.clone());
    let (rid, input) = ask(
        &mut s,
        json!({"text": "slow?", "session": "personal/helper", "timeout_s": 1}),
    )
    .await;
    let r = s.w1.expect("mcp.result").await;
    assert_eq!(r["payload"]["error"]["code"], "timeout");
    s.w1.reply(&r["id"], "ack", json!({})).await;
    ack_input(&mut s.w2, &input).await;
    hub.post(&format!("/api/sessions/{a}/archive"), json!({}))
        .await;
    s.w1.expect("session.kill").await;
    s.w2.event(final_answer(&b, &input, "Done.")).await;
    for _ in 0..100 {
        if !late_marked(&hub, &rid).await {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(!late_marked(&hub, &rid).await);
    let stored: Vec<Value> = hub
        .events(&a)
        .await
        .into_iter()
        .filter(|e| e["type"] == "peer.message")
        .collect();
    assert!(stored.is_empty(), "{stored:?}");
}

/// A timeout promises a late reply only while the target can write one: with the target archived
/// or deleted the old words stand and the ask waits for nothing.
#[tokio::test]
async fn a_timeout_with_the_target_archived_or_gone_promises_no_late_reply() {
    for delete in [false, true] {
        let hub = TestHub::start().await;
        let mut s = setup(&hub).await;
        let b = s.b.0.clone();
        let (rid, _) = ask(
            &mut s,
            json!({"text": "slow?", "session": "personal/helper", "timeout_s": 1}),
        )
        .await;
        if delete {
            assert_eq!(hub.delete(&format!("/api/sessions/{b}")).await, 204);
        } else {
            sqlx::query("UPDATE sessions SET archived = true WHERE id = $1")
                .bind(b.parse::<Uuid>().unwrap())
                .execute(&hub.app.db)
                .await
                .unwrap();
        }
        let r = s.w1.expect("mcp.result").await;
        assert_eq!(r["payload"]["request_id"], rid.as_str(), "{r}");
        assert_eq!(
            r["payload"]["error"],
            json!({"code": "timeout", "message": "no reply from personal/helper in time"}),
            "delete: {delete}"
        );
        assert!(!late_marked(&hub, &rid).await, "delete: {delete}");
    }
}

/// A turn on a question that ended without an answer ends the wait for its late reply: a later
/// turn the CLI starts by itself (a background subagent that outlived the Stop) names the same
/// input, and its final message is not forwarded as the reply.
#[tokio::test]
async fn a_stopped_turn_ends_the_wait_for_a_late_reply() {
    let hub = TestHub::start().await;
    let mut s = setup(&hub).await;
    let b = s.b.0.clone();
    let (rid, input) = ask(
        &mut s,
        json!({"text": "slow?", "session": "personal/helper", "timeout_s": 1}),
    )
    .await;
    let r = s.w1.expect("mcp.result").await;
    assert_eq!(r["payload"]["error"]["code"], "timeout");
    s.w1.reply(&r["id"], "ack", json!({})).await;
    ack_input(&mut s.w2, &input).await;
    assert!(late_marked(&hub, &rid).await);
    // The turn is stopped: an interrupted text, then the end naming the question.
    s.w2.event(agent_event(
        &b,
        "agent.message",
        json!({"text": "half", "final": true, "interrupted": true,
               "in_reply_to": input["payload"]["event_id"]}),
    ))
    .await;
    s.w2.event(agent_event(
        &b,
        "status",
        json!({"state": "idle", "in_reply_to": input["payload"]["event_id"]}),
    ))
    .await;
    for _ in 0..100 {
        if !late_marked(&hub, &rid).await {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(!late_marked(&hub, &rid).await);
    s.w2.event(final_answer(
        &b,
        &input,
        "Later, from a turn of the CLI's own.",
    ))
    .await;
    s.w1.expect_silence(Duration::from_millis(300)).await;
}

/// A turn that ends naming a carried ask (the CLI carried only it into its next turn) fails
/// nothing: the ask has no turn of its own, and ends at its timeout, the archive or its send.
#[tokio::test]
async fn a_turn_end_naming_a_carried_ask_does_not_fail_it() {
    let hub = TestHub::start().await;
    let mut s = setup(&hub).await;
    let (b, tb) = s.b.clone();
    let (rid, input) = ask(
        &mut s,
        json!({"text": "Status?", "session": "personal/helper"}),
    )
    .await;
    s.w2.send(
        "session.state",
        json!({"session_id": b, "process_state": "running", "locked_by": "hqc"}),
    )
    .await;
    s.w2.expect("ack").await;
    s.w2.event(agent_event(&b, "status", json!({"state": "running"})))
        .await;
    join(&mut s, &input).await;
    hub.wait_session(&b, "running", |v| v["state"] == "running")
        .await;
    s.w2.event(agent_event(
        &b,
        "status",
        json!({"state": "idle", "in_reply_to": input["payload"]["event_id"]}),
    ))
    .await;
    s.w1.expect_silence(Duration::from_millis(300)).await;
    fast(
        &mut s.w2,
        &tb,
        "hqc_send",
        json!({"text": "Green.", "session": "personal/asker"}),
        &Uuid::now_v7().to_string(),
    )
    .await;
    let r = s.w1.expect("mcp.result").await;
    assert_eq!(r["payload"]["request_id"], rid.as_str(), "{r}");
    assert_eq!(r["payload"]["result"]["reply"], "Green.", "{r}");
}

/// A send from the target's turn on an ask of a turn of its own goes with that ask's reply (T42),
/// not as the reply of an older ask of the same asker that joined an earlier turn and is still
/// open.
#[tokio::test]
async fn a_send_from_a_turn_on_an_own_turn_ask_goes_with_its_reply() {
    let hub = TestHub::start().await;
    let mut s = setup(&hub).await;
    let (b, tb) = s.b.clone();
    let user = busy(&hub, &mut s).await;
    let (joined, q) = ask(
        &mut s,
        json!({"text": "Joined?", "session": "personal/helper"}),
    )
    .await;
    join(&mut s, &q).await;
    s.w2.event(final_answer(&b, &user, "Done.")).await;
    s.w2.event(agent_event(
        &b,
        "status",
        json!({"state": "idle", "in_reply_to": user["payload"]["event_id"]}),
    ))
    .await;
    // A new ask, a turn of its own.
    let (own, p) = ask(
        &mut s,
        json!({"text": "Own?", "session": "personal/helper"}),
    )
    .await;
    ack_input(&mut s.w2, &p).await;
    hub.wait_session(&b, "running", |v| v["state"] == "running")
        .await;
    let r = fast(
        &mut s.w2,
        &tb,
        "hqc_send",
        json!({"text": "Extra", "session": "personal/asker"}),
        &Uuid::now_v7().to_string(),
    )
    .await;
    assert_eq!(r["result"]["delivery"], "with_reply", "{r}");
    s.w1.expect_silence(Duration::from_millis(300)).await;
    s.w2.event(final_answer(&b, &p, "Own answer")).await;
    let r = s.w1.expect("mcp.result").await;
    assert_eq!(r["payload"]["request_id"], own.as_str(), "{r}");
    assert!(
        r["payload"]["result"]["reply"]
            .as_str()
            .unwrap()
            .starts_with("Own answer"),
        "{r}"
    );
    assert_ne!(r["payload"]["request_id"], joined.as_str());
}

/// Archiving the target ends the wait of an ask that timed out: the final message that names its
/// question, after an unarchive, reaches the asker as nothing.
#[tokio::test]
async fn archiving_the_target_ends_the_wait_for_a_late_reply() {
    let hub = TestHub::start().await;
    let mut s = setup(&hub).await;
    let (a, b) = (s.a.0.clone(), s.b.0.clone());
    let (rid, input) = ask(
        &mut s,
        json!({"text": "slow?", "session": "personal/helper", "timeout_s": 1}),
    )
    .await;
    let r = s.w1.expect("mcp.result").await;
    assert_eq!(r["payload"]["error"]["code"], "timeout");
    s.w1.reply(&r["id"], "ack", json!({})).await;
    ack_input(&mut s.w2, &input).await;
    assert!(late_marked(&hub, &rid).await);
    assert_eq!(
        hub.post(&format!("/api/sessions/{b}/archive"), json!({}))
            .await
            .0,
        200
    );
    assert!(!late_marked(&hub, &rid).await);
    hub.post(&format!("/api/sessions/{b}/unarchive"), json!({}))
        .await;
    s.w2.expect("session.kill").await;
    s.w2.event(final_answer(&b, &input, "Done.")).await;
    s.w1.expect_silence(Duration::from_millis(300)).await;
    let stored: Vec<Value> = hub
        .events(&a)
        .await
        .into_iter()
        .filter(|e| e["type"] == "peer.message")
        .collect();
    assert!(stored.is_empty(), "{stored:?}");
}

/// A joined ask that times out has no final message to wait for: it keeps no `late`.
#[tokio::test]
async fn a_joined_ask_that_times_out_waits_for_no_late_reply() {
    let hub = TestHub::start().await;
    let mut s = setup(&hub).await;
    busy(&hub, &mut s).await;
    let (rid, input) = ask(
        &mut s,
        json!({"text": "slow?", "session": "personal/helper", "timeout_s": 1}),
    )
    .await;
    join(&mut s, &input).await;
    let r = s.w1.expect("mcp.result").await;
    assert_eq!(r["payload"]["error"]["code"], "timeout");
    assert!(!late_marked(&hub, &rid).await);
}

/// Runs `sql` with `value` and session `sid` (`$1`, `$2`): a session's column set as the
/// owner's action would.
async fn set_session(hub: &TestHub, sid: &str, sql: &str, value: &str) {
    sqlx::query(sql)
        .bind(value)
        .bind(sid.parse::<Uuid>().unwrap())
        .execute(&hub.app.db)
        .await
        .unwrap();
}

/// A session that takes no message of a session gets no late reply (SPEC 0.302): an approver
/// (SPEC 0.300) or one driven from VS Code (§9.3). An approver's timeout promises none; an asker
/// that became one after the timeout has the final message that answers it late not forwarded.
#[tokio::test]
async fn a_late_reply_does_not_reach_an_asker_that_takes_no_messages() {
    const APPROVER: &str = "UPDATE sessions SET approver_id = $1::uuid WHERE id = $2";
    const VSCODE: &str = "UPDATE sessions SET locked_by = $1 WHERE id = $2";
    for case in ["approver before", "approver after", "vscode after"] {
        let hub = TestHub::start().await;
        let mut s = setup(&hub).await;
        let (a, b, c) = (s.a.0.clone(), s.b.0.clone(), s.c.0.clone());
        // A decides the permission requests of C, which has nothing else to do here.
        if case == "approver before" {
            set_session(&hub, &c, APPROVER, &a).await;
        }
        let (rid, input) = ask(
            &mut s,
            json!({"text": "slow?", "session": "personal/helper", "timeout_s": 1}),
        )
        .await;
        let r = s.w1.expect("mcp.result").await;
        let promised = r["payload"]["error"]["message"]
            .as_str()
            .unwrap()
            .contains("reaches you as a message");
        assert_eq!(promised, case != "approver before", "{case}: {r}");
        assert_eq!(late_marked(&hub, &rid).await, promised, "{case}");
        s.w1.reply(&r["id"], "ack", json!({})).await;
        match case {
            "approver after" => set_session(&hub, &c, APPROVER, &a).await,
            "vscode after" => set_session(&hub, &a, VSCODE, "vscode").await,
            _ => {}
        }
        ack_input(&mut s.w2, &input).await;
        s.w2.event(final_answer(&b, &input, "Done.")).await;
        for _ in 0..100 {
            if !late_marked(&hub, &rid).await {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(!late_marked(&hub, &rid).await, "{case}");
        s.w1.expect_silence(Duration::from_millis(300)).await;
        let stored: Vec<Value> = hub
            .events(&a)
            .await
            .into_iter()
            .filter(|e| e["type"] == "peer.message")
            .collect();
        assert!(stored.is_empty(), "{case}: {stored:?}");
    }
}

/// An approver takes no message of a session (SPEC 0.300), but the reply to its own ask that
/// joined the target's turn is the result of its call (SPEC 0.302): the target's send answers
/// it, and the next send, with no ask to answer, is refused as before.
#[tokio::test]
async fn a_send_answers_an_approvers_joined_ask_and_is_refused_after() {
    let hub = TestHub::start().await;
    let mut s = setup(&hub).await;
    let (a, c) = (s.a.0.clone(), s.c.0.clone());
    let tb = s.b.1.clone();
    set_session(
        &hub,
        &c,
        "UPDATE sessions SET approver_id = $1::uuid WHERE id = $2",
        &a,
    )
    .await;
    busy(&hub, &mut s).await;
    let (rid, input) = ask(
        &mut s,
        json!({"text": "Why do you need it?", "session": "personal/helper"}),
    )
    .await;
    join(&mut s, &input).await;
    // A session the ask is not of is refused, and the ask stays open.
    let r = fast(
        &mut s.w2,
        &s.c.1.clone(),
        "hqc_send",
        json!({"text": "allow me", "session": "personal/asker"}),
        &Uuid::now_v7().to_string(),
    )
    .await;
    assert_eq!(r["error"]["code"], "invalid_args", "{r}");
    let to_a = json!({"text": "To build the docs", "session": "personal/asker"});
    let r = fast(
        &mut s.w2,
        &tb,
        "hqc_send",
        to_a.clone(),
        &Uuid::now_v7().to_string(),
    )
    .await;
    assert_eq!(r["result"]["delivery"], "with_reply", "{r}");
    let reply = s.w1.expect("mcp.result").await;
    assert_eq!(reply["payload"]["request_id"], rid.as_str(), "{reply}");
    assert_eq!(
        reply["payload"]["result"]["reply"], "To build the docs",
        "{reply}"
    );
    s.w1.reply(&reply["id"], "ack", json!({})).await;
    let r = fast(
        &mut s.w2,
        &tb,
        "hqc_send",
        to_a,
        &Uuid::now_v7().to_string(),
    )
    .await;
    assert_eq!(r["error"]["code"], "invalid_args", "{r}");
    assert!(
        r["error"]["message"]
            .as_str()
            .unwrap()
            .contains("takes no messages from sessions"),
        "{r}"
    );
}

/// An approver's ask of a turn of its own is answered by the final message only: a send from
/// that turn does not go with the reply (SPEC 0.302), since a joined send is buffered into the
/// asker when the ask fails, and an approver takes no message of a session (SPEC 0.300).
#[tokio::test]
async fn a_send_from_a_turn_on_an_approvers_ask_does_not_go_with_its_reply() {
    let hub = TestHub::start().await;
    let mut s = setup(&hub).await;
    let (a, c) = (s.a.0.clone(), s.c.0.clone());
    let tb = s.b.1.clone();
    set_session(
        &hub,
        &c,
        "UPDATE sessions SET approver_id = $1::uuid WHERE id = $2",
        &a,
    )
    .await;
    let (rid, input) = ask(
        &mut s,
        json!({"text": "quick?", "session": "personal/helper", "timeout_s": 1}),
    )
    .await;
    ack_input(&mut s.w2, &input).await;
    let r = fast(
        &mut s.w2,
        &tb,
        "hqc_send",
        json!({"text": "partial answer", "session": "personal/asker"}),
        &Uuid::now_v7().to_string(),
    )
    .await;
    assert_eq!(r["error"]["code"], "invalid_args", "{r}");
    let r = s.w1.expect("mcp.result").await;
    assert_eq!(r["payload"]["request_id"], rid.as_str());
    assert_eq!(r["payload"]["error"]["code"], "timeout");
    s.w1.reply(&r["id"], "ack", json!({})).await;
    s.w1.expect_silence(Duration::from_millis(300)).await;
    let stored: Vec<Value> = hub
        .events(&a)
        .await
        .into_iter()
        .filter(|e| e["type"] == "peer.message")
        .collect();
    assert!(stored.is_empty(), "{stored:?}");
}
