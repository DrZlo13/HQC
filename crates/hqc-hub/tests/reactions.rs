//! SPEC 0.303, 0.306, 0.360: the owner's reaction to a piece of a text of the feed. `POST /input`
//! takes `reaction` next to the text and stores it in the `user.message` payload, with the meaning
//! and `quiet` of the entry of the owner's list of reactions (`PATCH /api/me`); a reaction marked
//! `quiet` goes to a Claude Code worker as such (written into the history without a turn) and
//! without the buffered `send` messages of other sessions in front of it.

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

/// The hub stores a valid reaction next to `text`, and refuses an emoji out of the owner's list, a
/// `seq` that is no event of this session, and a quote without a letter or a digit.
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
    // A user message of this session: any event of it takes a reaction.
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
            "an emoji out of the list",
            json!({"text": "> x\n\n🔥", "reaction": reaction("🔥", &seq)}),
        ),
        (
            "an emoji of two",
            json!({"text": "> x\n\n👍👍", "reaction": reaction("👍👍", &seq)}),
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
    let mut expected = reaction("👍", &seq);
    expected["meaning"] = json!("Done");
    expected["quiet"] = json!(false);
    assert_eq!(stored["reaction"], expected, "{r}");
    assert_eq!(stored["human"], true);
    assert_eq!(stored["text"], "> the second half\n\n👍");
    let si = w.expect("session.input").await;
    // It answers no question of the agent (SPEC 0.399).
    assert!(si["payload"].get("answers_question").is_none(), "{si}");
    w.reply(
        &si["id"],
        "ack",
        json!({"event_id": r["event"]["event_id"]}),
    )
    .await;
    // The owner's own message takes one too.
    let (s, r) = react(&hub, &sid, "👍", &user["event"]["seq"]).await;
    assert_eq!(s, 201, "{r}");
    assert_eq!(
        r["event"]["payload"]["reaction"]["seq"],
        user["event"]["seq"]
    );
    let si = w.expect("session.input").await;
    w.reply(
        &si["id"],
        "ack",
        json!({"event_id": r["event"]["event_id"]}),
    )
    .await;
    // A piece of a file of the event: the file's id is kept as the client gives it.
    let file = Uuid::now_v7();
    let mut on_file = reaction("👍", &user["event"]["seq"]);
    on_file["artifact_id"] = json!(file);
    let (s, r) = hub
        .post(
            &format!("/api/sessions/{sid}/input"),
            json!({"text": "> the second half\n\n👍", "reaction": on_file}),
        )
        .await;
    assert_eq!(s, 201, "{r}");
    assert_eq!(
        r["event"]["payload"]["reaction"]["artifact_id"],
        json!(file)
    );
    assert!(hub
        .events(&sid)
        .await
        .iter()
        .any(|e| e["payload"]["reaction"]["artifact_id"] == json!(file)));
    let si = w.expect("session.input").await;
    w.reply(
        &si["id"],
        "ack",
        json!({"event_id": r["event"]["event_id"]}),
    )
    .await;
    // A message without one carries no `reaction` key at all.
    let (s, plain) = hub
        .post(&format!("/api/sessions/{sid}/input"), json!({"text": "ok"}))
        .await;
    assert_eq!(s, 201, "{plain}");
    assert!(plain["event"]["payload"].get("reaction").is_none());
    hub.finish().await;
}

/// SPEC 0.330, 0.360: a reaction takes any event of its session: a thinking, a task notification,
/// the result of an `Agent` or `Task` call, and the events that were refused before (a `Bash`
/// result, a call itself, another `system` code, a result whose call is another session's).
#[tokio::test]
async fn a_reaction_takes_any_event_of_its_session() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let (sid, _) = started(&hub, &mut w, "Reports").await;
    let thinking = w
        .event(agent_event(
            &sid,
            "agent.thinking",
            json!({"text": "The second half of the glaze needs a longer soak."}),
        ))
        .await;
    let note = w
        .event(agent_event(
            &sid,
            "system",
            json!({"code": "task_notification", "text": "The second half is done.", "level": "info"}),
        ))
        .await;
    let other_system = w
        .event(agent_event(
            &sid,
            "system",
            json!({"code": "context_compacted", "text": "The second half is compacted.", "level": "info"}),
        ))
        .await;
    let mut results = Vec::new();
    for (call_id, tool) in [
        ("toolu_a", "Agent"),
        ("toolu_t", "Task"),
        ("toolu_b", "Bash"),
    ] {
        let call = w
            .event(agent_event(
                &sid,
                "tool.call",
                json!({"call_id": call_id, "tool": tool, "args_preview": "{}"}),
            ))
            .await;
        let result = w
            .event(agent_event(
                &sid,
                "tool.result",
                json!({"call_id": call_id, "result_preview": "The second half.", "error": false}),
            ))
            .await;
        results.push((call, result));
    }
    // A result whose call is another session's.
    let (other, _) = started(&hub, &mut w, "Other").await;
    w.event(agent_event(
        &other,
        "tool.call",
        json!({"call_id": "toolu_x", "tool": "Agent", "args_preview": "{}"}),
    ))
    .await;
    let foreign = w
        .event(agent_event(
            &sid,
            "tool.result",
            json!({"call_id": "toolu_x", "result_preview": "The second half.", "error": false}),
        ))
        .await;

    for (what, seq) in [
        ("a thinking", &thinking["seq"]),
        ("a task notification", &note["seq"]),
        ("an Agent result", &results[0].1["seq"]),
        ("a Task result", &results[1].1["seq"]),
        ("a Bash result", &results[2].1["seq"]),
        ("an Agent call itself", &results[0].0["seq"]),
        ("another system code", &other_system["seq"]),
        ("a result of another session's Agent call", &foreign["seq"]),
    ] {
        let (s, r) = react(&hub, &sid, "👍", seq).await;
        assert_eq!(s, 201, "{what}: {r}");
        assert_eq!(r["event"]["payload"]["reaction"]["seq"], *seq);
        let si = w.expect("session.input").await;
        w.reply(
            &si["id"],
            "ack",
            json!({"event_id": r["event"]["event_id"]}),
        )
        .await;
    }
    hub.finish().await;
}

/// SPEC 0.303: a quiet reaction (the default 👌) goes with `quiet` and without the buffered messages of other sessions, which
/// wait for the next input; 👍 goes as any input, with them. The quiet ack opens no turn.
#[tokio::test]
async fn a_quiet_reaction_goes_quiet_and_leaves_the_buffered_sends_for_the_next_input() {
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

/// SPEC 0.303: a runtime that cannot write quietly gets a quiet reaction as an ordinary input.
#[tokio::test]
async fn a_quiet_reaction_is_an_ordinary_input_for_another_runtime() {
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

/// SPEC 0.306: `GET /api/me` gives the five defaults until the list is changed, `PATCH` takes the
/// whole list (trimmed) and refuses what is out of range.
#[tokio::test]
async fn the_reactions_are_the_defaults_until_the_list_is_changed_and_validated_when_it_is() {
    let hub = TestHub::start().await;
    let (s, me) = hub.get("/api/me").await;
    assert_eq!(s, 200, "{me}");
    let emoji: Vec<&str> = me["reactions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|o| o["emoji"].as_str().unwrap())
        .collect();
    assert_eq!(emoji, ["👍", "👎", "✋", "❓", "👌"], "{me}");
    assert_eq!(me["reactions"][0]["meaning"], "Done");
    assert_eq!(
        me["reactions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|o| o["quiet"].as_bool().unwrap())
            .collect::<Vec<_>>(),
        [false, false, false, false, true]
    );

    let (s, me) = hub
        .patch(
            "/api/me",
            json!({"reactions": [{"emoji": " 🤡 ", "meaning": " Clownish ", "quiet": true}]}),
        )
        .await;
    assert_eq!(s, 200, "{me}");
    assert_eq!(
        me["reactions"],
        json!([{"emoji": "🤡", "meaning": "Clownish", "quiet": true}])
    );
    let (_, again) = hub.get("/api/me").await;
    assert_eq!(again["reactions"], me["reactions"], "stored");
    // An empty list is a list: no reactions at all.
    let (s, me) = hub.patch("/api/me", json!({"reactions": []})).await;
    assert_eq!((s, &me["reactions"]), (200, &json!([])), "{me}");

    let option = |e: &str, m: &str| json!({"emoji": e, "meaning": m, "quiet": false});
    let many: Vec<Value> = (0..21).map(|i| option(&format!("e{i}"), "x")).collect();
    for (what, list) in [
        ("21 entries", json!(many)),
        ("a blank emoji", json!([option("  ", "x")])),
        ("a long emoji", json!([option(&"e".repeat(17), "x")])),
        ("a blank meaning", json!([option("🤡", "  ")])),
        ("a long meaning", json!([option("🤡", &"m".repeat(501))])),
        (
            "the same emoji twice",
            json!([option("🤡", "a"), option(" 🤡", "b")]),
        ),
    ] {
        let (s, r) = hub.patch("/api/me", json!({"reactions": list})).await;
        assert_eq!(s, 400, "{what}: {r}");
    }
    let (_, kept) = hub.get("/api/me").await;
    assert_eq!(
        kept["reactions"],
        json!([]),
        "a refused list changes nothing"
    );
    let at_limit: Vec<Value> = (0..20)
        .map(|i| option(&format!("{i:016}"), &"m".repeat(500)))
        .collect();
    let (s, r) = hub.patch("/api/me", json!({"reactions": at_limit})).await;
    assert_eq!(s, 200, "20 entries of 16 and 500 characters: {r}");
    hub.finish().await;
}

/// SPEC 0.306: a reaction of the owner's own list is stored with the meaning and `quiet` of its
/// entry, whatever the client sent; a quiet one goes to the worker as such, one that is not does
/// not, and an emoji the owner took out of the list is refused.
#[tokio::test]
async fn a_reaction_takes_its_meaning_and_quiet_from_the_owners_list() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let (sid, _) = started(&hub, &mut w, "Words").await;
    let mine = answer(&mut w, &sid, "The first half and the second half.").await;
    let seq = mine["seq"].clone();
    let (s, me) = hub
        .patch(
            "/api/me",
            json!({"reactions": [
                {"emoji": "🤡", "meaning": "This is a clown show", "quiet": false},
                {"emoji": "🙈", "meaning": "Seen, no answer", "quiet": true},
            ]}),
        )
        .await;
    assert_eq!(s, 200, "{me}");

    // The client claims `quiet` and another meaning: the list's entry wins.
    let mut lie = reaction("🤡", &seq);
    lie["meaning"] = json!("Done");
    lie["quiet"] = json!(true);
    let (s, r) = hub
        .post(
            &format!("/api/sessions/{sid}/input"),
            json!({"text": "> the second half\n\n🤡 — This is a clown show", "reaction": lie}),
        )
        .await;
    assert_eq!(s, 201, "{r}");
    let stored = &r["event"]["payload"]["reaction"];
    assert_eq!(
        (
            stored["emoji"].as_str(),
            stored["meaning"].as_str(),
            stored["quiet"].as_bool()
        ),
        (Some("🤡"), Some("This is a clown show"), Some(false)),
        "{r}"
    );
    let si = w.expect("session.input").await;
    assert!(si["payload"].get("quiet").is_none(), "{si}");
    w.reply(
        &si["id"],
        "ack",
        json!({"event_id": r["event"]["event_id"]}),
    )
    .await;

    let (s, r) = react(&hub, &sid, "🙈", &seq).await;
    assert_eq!(s, 201, "{r}");
    assert_eq!(r["event"]["payload"]["reaction"]["quiet"], true, "{r}");
    let si = w.expect("session.input").await;
    assert_eq!(si["payload"]["quiet"], true, "{si}");

    // 👍 is not in this list any more.
    let (s, r) = react(&hub, &sid, "👍", &seq).await;
    assert_eq!(s, 400, "{r}");
    hub.finish().await;
}
