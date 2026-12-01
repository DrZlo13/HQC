//! SPEC 0.303: the owner's reaction to a piece of an agent's message. `POST /input` takes
//! `reaction` next to the text and stores it in the `user.message` payload; the 👌 reaction goes
//! to a Claude Code worker with `quiet` (written into the history without a turn) and without
//! the buffered `send` messages of other sessions in front of it.

mod common;

use common::*;
use serde_json::{json, Value};
use uuid::Uuid;

const WS_PATH: &str = "/Users/home-mac/work/hqc";

/// A session started on `w`; its id and the token of its MCP calls.
async fn started(hub: &TestHub, w: &mut FakeWorker, title: &str) -> (String, String) {
    let sid = hub.create_session(title).await;
    let f = ack_start(w, &sid).await;
    (sid, f["payload"]["session_token"].as_str().unwrap().into())
}

/// The stored `agent.message` of session `sid`, as the hub stored it.
async fn answer(w: &mut FakeWorker, sid: &str, text: &str) -> Value {
    w.event(agent_event(
        sid,
        "agent.message",
        json!({"text": text, "final": true}),
    ))
    .await
}

fn reaction(emoji: &str, seq: &Value) -> Value {
    json!({"emoji": emoji, "seq": seq, "quote": "the second half", "at": 7, "len": 13})
}

async fn react(hub: &TestHub, sid: &str, emoji: &str, seq: &Value) -> (u16, Value) {
    hub.post(
        &format!("/api/sessions/{sid}/input"),
        json!({"text": format!("> the second half\n\n{emoji}"), "reaction": reaction(emoji, seq)}),
    )
    .await
}

/// The hub stores a valid reaction next to `text`, and refuses an emoji out of the five, a `seq`
/// that is no `agent.message` of this session, and a quote without a letter or a digit.
#[tokio::test]
async fn a_reaction_is_stored_when_it_is_valid_and_refused_when_it_is_not() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let (sid, _) = started(&hub, &mut w, "Words").await;
    let (other, _) = started(&hub, &mut w, "Other").await;
    let mine = answer(&mut w, &sid, "The first half and the second half.").await;
    // Past the last `seq` of this session, so only the other session has an event there.
    for _ in 0..3 {
        answer(&mut w, &other, "Another session's answer.").await;
    }
    let theirs = answer(&mut w, &other, "Another session's last answer.").await;
    let seq = mine["seq"].clone();
    // A user message of this session: its `seq` is no `agent.message`.
    let (s, user) = hub
        .post(&format!("/api/sessions/{sid}/input"), json!({"text": "hi"}))
        .await;
    assert_eq!(s, 201, "{user}");
    let si = w.expect("session.input").await;
    w.reply(
        &si["id"],
        "ack",
        json!({"event_id": user["event"]["event_id"]}),
    )
    .await;

    for (what, body) in [
        (
            "an emoji out of the five",
            json!({"text": "> x\n\n🔥", "reaction": reaction("🔥", &seq)}),
        ),
        (
            "an emoji of two",
            json!({"text": "> x\n\n👍👍", "reaction": reaction("👍👍", &seq)}),
        ),
        (
            "the seq of a user message",
            json!({"text": "> x\n\n👍", "reaction": reaction("👍", &user["event"]["seq"])}),
        ),
        (
            "the seq of another session's agent message",
            json!({"text": "> x\n\n👍", "reaction": reaction("👍", &theirs["seq"])}),
        ),
        (
            "a seq nothing has",
            json!({"text": "> x\n\n👍", "reaction": reaction("👍", &json!(9999))}),
        ),
        (
            "a quote with no letter or digit",
            json!({"text": "> ...\n\n👍",
                   "reaction": {"emoji": "👍", "seq": seq, "quote": " ... ", "at": 0, "len": 0}}),
        ),
    ] {
        let (s, r) = hub.post(&format!("/api/sessions/{sid}/input"), body).await;
        assert_eq!(s, 400, "{what}: {r}");
    }
    // Nothing was stored, nothing went to the worker.
    assert!(!hub
        .events(&sid)
        .await
        .iter()
        .any(|e| e["payload"].get("reaction").is_some()));
    w.expect_silence(std::time::Duration::from_millis(200))
        .await;

    let (s, r) = react(&hub, &sid, "👍", &seq).await;
    assert_eq!(s, 201, "{r}");
    let stored = &r["event"]["payload"];
    assert_eq!(stored["reaction"], reaction("👍", &seq), "{r}");
    assert_eq!(stored["human"], true);
    assert_eq!(stored["text"], "> the second half\n\n👍");
    // A message without one carries no `reaction` key at all.
    let si = w.expect("session.input").await;
    w.reply(
        &si["id"],
        "ack",
        json!({"event_id": r["event"]["event_id"]}),
    )
    .await;
    let (s, plain) = hub
        .post(&format!("/api/sessions/{sid}/input"), json!({"text": "ok"}))
        .await;
    assert_eq!(s, 201, "{plain}");
    assert!(plain["event"]["payload"].get("reaction").is_none());
    hub.finish().await;
}

/// SPEC 0.303: 👌 goes with `quiet` and without the buffered messages of other sessions, which
/// wait for the next input; 👍 goes as any input, with them. The quiet ack opens no turn.
#[tokio::test]
async fn an_ok_hand_goes_quiet_and_leaves_the_buffered_sends_for_the_next_input() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let (_, a_token) = started(&hub, &mut w, "Asker").await;
    let (b, _) = started(&hub, &mut w, "Helper").await;
    hub.buffer_sends(&b).await;
    let mine = answer(&mut w, &b, "The first half and the second half.").await;
    let seq = mine["seq"].clone();
    w.send(
        "mcp.call",
        json!({"request_id": Uuid::now_v7().to_string(), "session_token": a_token,
               "tool": "hqc_send", "args": {"text": "FYI", "session": "personal/helper"}}),
    )
    .await;
    let r = w.expect("mcp.result").await;
    assert_eq!(r["payload"]["result"]["delivery"], "buffered", "{r}");

    let (s, r) = react(&hub, &b, "👌", &seq).await;
    assert_eq!(s, 201, "{r}");
    let ok = r["event"]["event_id"].clone();
    let si = w.expect("session.input").await;
    assert_eq!(si["payload"]["quiet"], true, "{si}");
    assert_eq!(si["payload"]["peer_prefix"], json!([]), "{si}");
    assert_eq!(si["payload"]["text"], "> the second half\n\n👌");
    w.reply(&si["id"], "ack", json!({"event_id": ok, "quiet": true}))
        .await;
    let ev = hub
        .wait_events(&b, "the quiet ack", |es| {
            es.iter()
                .any(|e| e["event_id"] == ok && e["payload"]["quiet"] == true)
        })
        .await;
    let stored = ev.iter().find(|e| e["event_id"] == ok).unwrap();
    assert_eq!(stored["delivery"], "delivered", "{stored}");
    assert_eq!(stored["payload"]["reaction"]["emoji"], "👌", "{stored}");
    // No turn: the session is idle, nothing waits.
    let v = hub.session(&b).await;
    assert_eq!(
        (v["queue_len"].as_u64(), v["state"].as_str()),
        (Some(0), Some("idle")),
        "{v}"
    );

    // 👍 is an ordinary input: no `quiet`, and the buffered send goes in front of it.
    let (s, r) = react(&hub, &b, "👍", &seq).await;
    assert_eq!(s, 201, "{r}");
    let si = w.expect("session.input").await;
    assert!(si["payload"].get("quiet").is_none(), "{si}");
    assert_eq!(si["payload"]["peer_prefix"][0]["text"], "FYI", "{si}");
    hub.finish().await;
}

/// SPEC 0.303: a runtime that cannot write quietly gets the 👌 as an ordinary input.
#[tokio::test]
async fn an_ok_hand_is_an_ordinary_input_for_another_runtime() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let (sid, _) = started(&hub, &mut w, "Words").await;
    let mine = answer(&mut w, &sid, "The first half and the second half.").await;
    sqlx::query("UPDATE sessions SET runtime = 'acp' WHERE id = $1")
        .bind(sid.parse::<Uuid>().unwrap())
        .execute(&hub.app.db)
        .await
        .unwrap();
    let (s, r) = react(&hub, &sid, "👌", &mine["seq"]).await;
    assert_eq!(s, 201, "{r}");
    let si = w.expect("session.input").await;
    assert!(si["payload"].get("quiet").is_none(), "{si}");
    hub.finish().await;
}
