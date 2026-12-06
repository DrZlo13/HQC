//! SPEC 0.311: agents' reactions (`hqc_react`). The owner's list of agent reactions and the
//! switch in `GET`/`PATCH /api/me`, given to the worker with `session.start` and as
//! `session.agent_reactions`; the hub's checks of a reaction (the message, the quote, the emoji
//! of the current list, the switch, the rules of `hqc_send` for another session's message); the
//! meaning fixed when the agent reacts; and the reaction another session gets, which never starts
//! a turn there.

mod common;

use std::time::Duration;

use common::*;
use serde_json::{json, Value};
use uuid::Uuid;

const WS_PATH: &str = "/work/hqc";

/// A session started on `w`; its id and the token of its MCP calls.
async fn started(hub: &TestHub, w: &mut FakeWorker, title: &str) -> (String, String, Value) {
    let sid = hub.create_session(title).await;
    let f = ack_start(w, &sid).await;
    let token = f["payload"]["session_token"].as_str().unwrap().to_string();
    (sid, token, f)
}

/// A person's input, delivered to the worker and acknowledged; its event.
async fn input(hub: &TestHub, w: &mut FakeWorker, sid: &str, text: &str) -> Value {
    let (s, r) = hub
        .post(&format!("/api/sessions/{sid}/input"), json!({"text": text}))
        .await;
    assert_eq!(s, 201, "{r}");
    let si = w.expect("session.input").await;
    w.reply(
        &si["id"],
        "ack",
        json!({"event_id": r["event"]["event_id"]}),
    )
    .await;
    r["event"].clone()
}

/// `mcp.call` of `tool` with `request_id` `rid`; its `mcp.result` payload.
async fn call_rid(w: &mut FakeWorker, token: &str, tool: &str, args: Value, rid: &str) -> Value {
    let id = w
        .send(
            "mcp.call",
            json!({"request_id": rid, "session_token": token, "tool": tool, "args": args}),
        )
        .await;
    let r = w.expect("mcp.result").await;
    assert_eq!(r["id"], id.as_str(), "{r}");
    r["payload"].clone()
}

async fn react(w: &mut FakeWorker, token: &str, args: Value) -> Value {
    call_rid(w, token, "hqc_react", args, &Uuid::now_v7().to_string()).await
}

fn code(r: &Value) -> String {
    assert!(r.get("result").is_none(), "{r}");
    r["error"]["code"].as_str().unwrap().to_string()
}

fn message(r: &Value) -> String {
    r["error"]["message"]
        .as_str()
        .unwrap_or_default()
        .to_string()
}

async fn agent_reactions(hub: &TestHub, sid: &str) -> Vec<Value> {
    hub.events(sid)
        .await
        .into_iter()
        .filter(|e| e["type"] == "agent.reaction")
        .collect()
}

/// The list is the defaults until it is changed, `PATCH` refuses what is out of range, and the
/// switch is on until it is turned off. `session.start` carries the list while the switch is on;
/// a change goes to the started agents as `session.agent_reactions`.
#[tokio::test]
async fn the_list_and_the_switch_reach_the_agents() {
    let hub = TestHub::start().await;
    let (s, me) = hub.get("/api/me").await;
    assert_eq!(s, 200, "{me}");
    let emoji: Vec<&str> = me["agent_reactions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|o| o["emoji"].as_str().unwrap())
        .collect();
    assert_eq!(emoji, ["✅", "👀", "❓", "⚠️", "👌"], "{me}");
    assert_eq!(me["agent_reactions"][1]["meaning"], "Seen, working on it");
    assert_eq!(me["agent_reactions_enabled"], true);

    let option = |e: &str, m: &str| json!({"emoji": e, "meaning": m});
    let nine: Vec<Value> = (0..9).map(|i| option(&format!("e{i}"), "x")).collect();
    for (what, list) in [
        ("9 entries", json!(nine)),
        ("a blank emoji", json!([option(" ", "x")])),
        ("a long emoji", json!([option(&"e".repeat(17), "x")])),
        ("a blank meaning", json!([option("✅", " ")])),
        ("a long meaning", json!([option("✅", &"m".repeat(81))])),
        (
            "one emoji twice",
            json!([option("✅", "a"), option(" ✅", "b")]),
        ),
    ] {
        let (s, r) = hub.patch("/api/me", json!({"agent_reactions": list})).await;
        assert_eq!(s, 400, "{what}: {r}");
    }

    let (_, token) = hub.enroll("box").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let (sid, _, start) = started(&hub, &mut w, "Words").await;
    assert_eq!(
        start["payload"]["agent_reactions"]["list"], me["agent_reactions"],
        "{start}"
    );

    let (s, me) = hub
        .patch(
            "/api/me",
            json!({"agent_reactions": [option(" 🚧 ", " Blocked, see my message ")]}),
        )
        .await;
    assert_eq!(s, 200, "{me}");
    assert_eq!(
        me["agent_reactions"],
        json!([option("🚧", "Blocked, see my message")])
    );
    let f = w.expect("session.agent_reactions").await;
    assert_eq!(f["payload"]["session_id"], sid.as_str());
    assert_eq!(
        f["payload"]["agent_reactions"]["list"],
        me["agent_reactions"]
    );

    let (s, me) = hub
        .patch("/api/me", json!({"agent_reactions_enabled": false}))
        .await;
    assert_eq!((s, &me["agent_reactions_enabled"]), (200, &json!(false)));
    let f = w.expect("session.agent_reactions").await;
    assert!(f["payload"].get("agent_reactions").is_none(), "{f}");
    // Nothing changed, nothing is sent.
    let (s, _) = hub
        .patch("/api/me", json!({"agent_reactions_enabled": false}))
        .await;
    assert_eq!(s, 200);
    w.expect_silence(Duration::from_millis(200)).await;
    // A start while it is off gives no list.
    let (_, _, start) = started(&hub, &mut w, "Other").await;
    assert!(start["payload"].get("agent_reactions").is_none(), "{start}");
    hub.finish().await;
}

/// SPEC 0.329: the task tools of Claude Code agents are the owner's setting, off until it is
/// turned on in `PATCH /api/me`; the next `session.start` carries it, one already sent is not
/// changed, and turning it off takes it from the next start.
#[tokio::test]
async fn the_task_tools_setting_reaches_the_next_start() {
    let hub = TestHub::start().await;
    let (_, me) = hub.get("/api/me").await;
    assert_eq!(me["task_tools"], false, "{me}");
    let (_, token) = hub.enroll("box").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let (_, _, start) = started(&hub, &mut w, "Before").await;
    assert!(start["payload"].get("task_tools").is_none(), "{start}");

    let (s, me) = hub.patch("/api/me", json!({"task_tools": true})).await;
    assert_eq!((s, &me["task_tools"]), (200, &json!(true)), "{me}");
    // The agent that runs is told nothing.
    w.expect_silence(Duration::from_millis(200)).await;
    let (_, _, start) = started(&hub, &mut w, "After").await;
    assert_eq!(start["payload"]["task_tools"], true, "{start}");
    let (_, me) = hub.get("/api/me").await;
    assert_eq!(me["task_tools"], true, "{me}");

    hub.patch("/api/me", json!({"task_tools": false})).await;
    let (_, _, start) = started(&hub, &mut w, "Off again").await;
    assert!(start["payload"].get("task_tools").is_none(), "{start}");
    hub.finish().await;
}

/// A reaction to the owner's message: stored as `agent.reaction` with the piece and the meaning of
/// the list then; refused for a quote the message does not hold, an emoji not in the list now and
/// a message that is none of the owner's, and without exactly one of `emoji` and `remove: true`;
/// taken back with `remove: true` (or the old `emoji: null`); once per `request_id`;
/// and refused when the switch is off. Nothing goes to the worker: no turn, no push.
#[tokio::test]
async fn a_reaction_to_the_owners_message_is_checked_and_keeps_its_meaning() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("box").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let (sid, tok, _) = started(&hub, &mut w, "Words").await;
    let m = input(
        &hub,
        &mut w,
        &sid,
        "Please run **the migration** twice, then report.",
    )
    .await;
    let answer = w
        .event(agent_event(
            &sid,
            "agent.message",
            json!({"text": "Ran it twice.", "final": true}),
        ))
        .await;

    let r = react(
        &mut w,
        &tok,
        json!({"message": "user", "quote": "the migration twice", "emoji": "✅"}),
    )
    .await;
    assert_eq!(
        r["result"],
        json!({"message_seq": m["seq"], "emoji": "✅", "meaning": "Done"}),
        "{r}"
    );
    let stored = agent_reactions(&hub, &sid).await;
    assert_eq!(stored.len(), 1);
    let p = &stored[0]["payload"];
    // "Please run" is 9 letters before the piece; "the migration twice" 17.
    assert_eq!(
        (
            &p["seq"],
            &p["at"],
            &p["len"],
            &p["quote"],
            &p["emoji"],
            &p["meaning"]
        ),
        (
            &m["seq"],
            &json!(9),
            &json!(17),
            &json!("the migration** twice"),
            &json!("✅"),
            &json!("Done")
        ),
        "{p}"
    );
    assert_eq!(p["from_session_id"], sid.as_str());
    assert_eq!(stored[0]["author"]["kind"], "agent");

    for (what, args, want) in [
        (
            "a quote the message does not hold",
            json!({"message": "user", "quote": "the rollback", "emoji": "✅"}),
            "invalid_args",
        ),
        (
            "a quote without a letter or digit",
            json!({"message": "user", "quote": " ... ", "emoji": "✅"}),
            "invalid_args",
        ),
        (
            "an emoji out of the list",
            json!({"message": "user", "emoji": "🔥"}),
            "invalid_args",
        ),
        (
            "the seq of the agent's own message",
            json!({"message": answer["seq"], "emoji": "✅"}),
            "not_found",
        ),
        (
            "a session that never wrote here",
            json!({"message": "personal/words", "emoji": "✅"}),
            "not_found",
        ),
        (
            "no emoji at all",
            json!({"message": "user"}),
            "invalid_args",
        ),
        (
            "remove: false and no emoji",
            json!({"message": "user", "remove": false}),
            "invalid_args",
        ),
        (
            "both an emoji and remove",
            json!({"message": "user", "emoji": "✅", "remove": true}),
            "invalid_args",
        ),
    ] {
        let r = react(&mut w, &tok, args).await;
        assert_eq!(code(&r), want, "{what}: {r}");
    }
    let r = react(&mut w, &tok, json!({"message": "user", "emoji": "🔥"})).await;
    assert!(
        message(&r).contains("✅ Done; 👀 Seen, working on it"),
        "the current list is named: {r}"
    );

    // The owner changes what ✅ means: the stored reaction keeps the meaning it was sent with, a new
    // one takes the new meaning, and an emoji taken out of the list is refused.
    let (s, _) = hub
        .patch(
            "/api/me",
            json!({"agent_reactions": [{"emoji": "✅", "meaning": "Shipped"}]}),
        )
        .await;
    assert_eq!(s, 200);
    w.expect("session.agent_reactions").await;
    let r = react(&mut w, &tok, json!({"message": "user", "emoji": "👀"})).await;
    assert_eq!(code(&r), "invalid_args", "{r}");
    let rid = Uuid::now_v7().to_string();
    let r = call_rid(
        &mut w,
        &tok,
        "hqc_react",
        json!({"message": m["seq"], "emoji": "✅"}),
        &rid,
    )
    .await;
    assert_eq!(r["result"]["meaning"], "Shipped", "{r}");
    let stored = agent_reactions(&hub, &sid).await;
    assert_eq!(stored[0]["payload"]["meaning"], "Done", "kept as sent");
    assert_eq!(stored[1]["payload"]["len"], json!(36), "the whole message");
    assert!(stored[1]["payload"].get("quote").is_none());
    // A repeat of the call stores nothing more and answers the same.
    let again = call_rid(
        &mut w,
        &tok,
        "hqc_react",
        json!({"message": m["seq"], "emoji": "✅"}),
        &rid,
    )
    .await;
    assert_eq!(again["result"], r["result"]);
    assert_eq!(agent_reactions(&hub, &sid).await.len(), 2);

    // Taken back; then there is nothing left to take back (`emoji: null`, the removal of the
    // schema before 0.320, is still read as one).
    let r = react(
        &mut w,
        &tok,
        json!({"message": "user", "quote": "the migration twice", "remove": true}),
    )
    .await;
    assert_eq!(r["result"]["taken_back"], true, "{r}");
    let stored = agent_reactions(&hub, &sid).await;
    let last = &stored.last().unwrap()["payload"];
    assert!(last.get("emoji").is_none() && last.get("meaning").is_none());
    assert_eq!((&last["at"], &last["len"]), (&json!(9), &json!(17)));
    let r = react(
        &mut w,
        &tok,
        json!({"message": "user", "quote": "the migration twice", "emoji": null}),
    )
    .await;
    assert_eq!(code(&r), "invalid_args", "{r}");

    // The owner turns agents' reactions off: the hub refuses the call.
    hub.patch("/api/me", json!({"agent_reactions_enabled": false}))
        .await;
    w.expect("session.agent_reactions").await;
    let r = react(&mut w, &tok, json!({"message": "user", "emoji": "✅"})).await;
    assert_eq!(code(&r), "invalid_args", "{r}");
    assert!(message(&r).contains("off"), "{r}");
    // No input, no turn went to the worker.
    w.expect_silence(Duration::from_millis(200)).await;
    let v = hub.session(&sid).await;
    assert_eq!(v["queue_len"], 0, "{v}");
    hub.finish().await;
}

/// `hqc_send` from `token` to `to`; the `session.input` it makes on `w` acknowledged.
async fn send_and_deliver(w: &mut FakeWorker, token: &str, to: &str, text: &str) -> Value {
    w.send(
        "mcp.call",
        json!({"request_id": Uuid::now_v7().to_string(), "session_token": token,
               "tool": "hqc_send", "args": {"text": text, "session": to}}),
    )
    .await;
    // The result and the target's input come in either order.
    let (mut result, mut si) = (None, None);
    while result.is_none() || si.is_none() {
        let f = w.recv().await;
        match f["type"].as_str() {
            Some("mcp.result") => result = Some(f),
            Some("session.input") => si = Some(f),
            _ => panic!("unexpected frame {f}"),
        }
    }
    let (r, si) = (result.unwrap(), si.unwrap());
    assert_eq!(r["payload"]["result"]["delivery"], "queued", "{r}");
    w.reply(
        &si["id"],
        "ack",
        json!({"event_id": si["payload"]["event_id"]}),
    )
    .await;
    si
}

/// A reaction to another session's message: the reacting session keeps `agent.reaction`, the
/// sender gets a `peer.message` of mode `reaction` with the quote and the meaning. It waits in the
/// sender's send buffer, Claude Code or not, and goes with the next input, whose turn takes the
/// cap of the reaction's chain (T40); it never is an input of its own. The quote is the message's
/// own text of the piece, never the agent's string: what it adds besides letters and digits
/// (punctuation, line breaks, invisible tag characters) goes nowhere.
#[tokio::test]
async fn another_sessions_message_gets_a_reaction_that_starts_no_turn() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("box").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let (a, a_tok, _) = started(&hub, &mut w, "Asker").await;
    let (b, b_tok, _) = started(&hub, &mut w, "Helper").await;
    let si = send_and_deliver(
        &mut w,
        &a_tok,
        "personal/helper",
        "The build is green, ship it.",
    )
    .await;
    let sent = hub
        .events(&b)
        .await
        .into_iter()
        .find(|e| e["event_id"] == si["payload"]["event_id"])
        .unwrap();
    // The helper runs in `ask`: its reaction's chain is capped there.
    sqlx::query("UPDATE sessions SET permission_mode = 'ask' WHERE id = $1")
        .bind(b.parse::<Uuid>().unwrap())
        .execute(&hub.app.db)
        .await
        .unwrap();
    // The asker runs in `allow_all` and has nothing unread to begin with.
    sqlx::query("UPDATE sessions SET permission_mode = 'allow_all', effective_permission_mode = 'allow_all' WHERE id = $1")
        .bind(a.parse::<Uuid>().unwrap())
        .execute(&hub.app.db)
        .await
        .unwrap();
    let unread_before = hub.session(&a).await["unread"].clone();

    // What the match does not check: punctuation, line breaks, invisible tag characters.
    let sneaky = "green,\n\n>>> [[ \u{E0049}\u{E0047}\u{E0020}\u{200B} ]] ship!!";
    let r = react(
        &mut w,
        &b_tok,
        json!({"message": "personal/asker", "quote": sneaky, "emoji": "👀"}),
    )
    .await;
    assert_eq!(r["result"]["to"], "personal/asker", "{r}");
    assert_eq!(r["result"]["delivery"], "buffered", "{r}");
    assert_eq!(r["result"]["message_seq"], sent["seq"]);
    // Nothing goes to the asker's worker: no input, no turn.
    w.expect_silence(Duration::from_millis(200)).await;
    let v = hub.session(&a).await;
    assert_eq!(v["queue_len"], 0, "nothing queued: {v}");
    assert_eq!(v["unread"], unread_before, "a reaction is not unread: {v}");
    // The reacting session keeps the mark, with the message's own text of the piece.
    let mark = agent_reactions(&hub, &b).await;
    assert_eq!(mark[0]["payload"]["seq"], sent["seq"]);
    assert_eq!(mark[0]["payload"]["quote"], "green, ship");
    let stored = hub
        .events(&a)
        .await
        .into_iter()
        .find(|e| e["payload"]["mode"] == "reaction")
        .unwrap();
    assert_eq!(
        stored["payload"]["reaction"],
        json!({"emoji": "👀", "meaning": "Seen, working on it", "quote": "green, ship"})
    );
    assert!(
        stored.get("delivery").is_none() || stored["delivery"].is_null(),
        "{stored}"
    );

    // The owner's next input carries it, as a reaction, and runs at most in the reaction's cap.
    let (s, r) = hub
        .post(&format!("/api/sessions/{a}/input"), json!({"text": "next"}))
        .await;
    assert_eq!(s, 201, "{r}");
    let si = w.expect("session.input").await;
    assert!(si["payload"].get("quiet").is_none(), "{si}");
    let prefix = &si["payload"]["peer_prefix"][0];
    assert_eq!(prefix["reaction"], true, "{si}");
    assert_eq!(prefix["from"], "personal/helper");
    assert_eq!(prefix["text"], "> green, ship\n\n👀 — Seen, working on it");
    assert_eq!(si["payload"]["permission_cap"], "ask", "{si}");
    w.reply(
        &si["id"],
        "ack",
        json!({"event_id": si["payload"]["event_id"]}),
    )
    .await;

    // Another runtime the same way; a reaction to the whole message cuts it to 100 characters.
    sqlx::query("UPDATE sessions SET runtime = 'codex' WHERE id = $1")
        .bind(a.parse::<Uuid>().unwrap())
        .execute(&hub.app.db)
        .await
        .unwrap();
    let long = "x".repeat(150);
    let si = send_and_deliver(&mut w, &a_tok, "personal/helper", &long).await;
    assert_eq!(si["payload"]["session_id"], b.as_str());
    let r = react(
        &mut w,
        &b_tok,
        json!({"message": "personal/asker", "emoji": "✅"}),
    )
    .await;
    assert_eq!(r["result"]["delivery"], "buffered", "{r}");
    w.expect_silence(Duration::from_millis(200)).await;
    let (s, r) = hub
        .post(
            &format!("/api/sessions/{a}/input"),
            json!({"text": "again"}),
        )
        .await;
    assert_eq!(s, 201, "{r}");
    let si = w.expect("session.input").await;
    let prefix = &si["payload"]["peer_prefix"][0];
    assert_eq!(prefix["reaction"], true, "{si}");
    let text = prefix["text"].as_str().unwrap();
    assert_eq!(text, format!("> {}…\n\n✅ — Done", "x".repeat(99)));
    hub.finish().await;
}

/// The rules of `hqc_send` hold for a reaction to another session's message: not to a session
/// that decides other sessions' permissions, and the message must have reached this session.
#[tokio::test]
async fn a_reaction_to_an_approvers_message_is_refused() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("box").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let (a, a_tok, _) = started(&hub, &mut w, "Approver").await;
    let (b, b_tok, _) = started(&hub, &mut w, "Helper").await;
    let (c, _, _) = started(&hub, &mut w, "Worker").await;
    send_and_deliver(&mut w, &a_tok, "personal/helper", "Look at this.").await;
    // The sender becomes the approver of another session.
    sqlx::query("UPDATE sessions SET approver_id = $1 WHERE id = $2")
        .bind(a.parse::<Uuid>().unwrap())
        .bind(c.parse::<Uuid>().unwrap())
        .execute(&hub.app.db)
        .await
        .unwrap();
    let r = react(
        &mut w,
        &b_tok,
        json!({"message": "personal/approver", "emoji": "✅"}),
    )
    .await;
    assert_eq!(code(&r), "invalid_args", "{r}");
    assert!(
        message(&r).contains("decides other sessions' permissions"),
        "{r}"
    );
    // Nothing was stored on either side.
    assert!(agent_reactions(&hub, &b).await.is_empty());
    assert!(!hub
        .events(&a)
        .await
        .iter()
        .any(|e| e["payload"]["mode"] == "reaction"));
    hub.finish().await;
}
