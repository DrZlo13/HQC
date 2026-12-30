//! SPEC §6 `POST /api/sessions/{id}/fork`, §5.3 `session.start.fork`: a session forked before
//! a message of its user.

mod common;

use common::*;
use serde_json::{json, Value};

const WS_PATH: &str = "/Users/home-mac/work/hqc";

/// A person's input, delivered to the worker and acknowledged; its event.
async fn input(hub: &TestHub, w: &mut FakeWorker, sid: &str, text: &str) -> Value {
    let (s, r) = hub
        .post(&format!("/api/sessions/{sid}/input"), json!({"text": text}))
        .await;
    assert_eq!(s, 201, "{r}");
    let eid = r["event"]["event_id"].clone();
    let si = w.expect("session.input").await;
    w.reply(&si["id"], "ack", json!({"event_id": eid})).await;
    r["event"].clone()
}

async fn reply(w: &mut FakeWorker, sid: &str, text: &str) -> Value {
    let ev = agent_event(sid, "agent.message", json!({"text": text, "final": true}));
    w.event(ev.clone()).await;
    ev
}

#[tokio::test]
async fn a_fork_before_a_message_starts_from_the_conversation_up_to_it() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("Words").await;
    let start = ack_start(&mut w, &sid).await;
    let m1 = input(&hub, &mut w, &sid, "Remember APPLE.").await;
    let a1 = reply(&mut w, &sid, "OK, APPLE.").await;
    let m2 = input(&hub, &mut w, &sid, "Remember BANANA.").await;
    let a2 = reply(&mut w, &sid, "OK, BANANA.").await;

    // Before the second message: the conversation up to the first reply.
    let (s, f) = hub
        .post(
            &format!("/api/sessions/{sid}/fork"),
            json!({"event_id": m2["event_id"]}),
        )
        .await;
    assert_eq!(s, 201, "{f}");
    let fid = f["id"].as_str().unwrap().to_string();
    assert_ne!(fid, sid);
    assert_eq!(f["title"], "Words (fork)");
    assert_eq!(f["unread"], 0);
    let fs = ack_start(&mut w, &fid).await;
    let runtime = start["payload"]["runtime_session_id"]
        .as_str()
        .map(str::to_string)
        .unwrap_or(sid.clone());
    assert_eq!(
        fs["payload"]["fork"],
        json!({"runtime_session_id": runtime, "at_event_ids": [a1["event_id"]]})
    );
    assert_eq!(fs["payload"]["mode"], "new");
    assert_eq!(
        fs["payload"]["workspace_path"],
        start["payload"]["workspace_path"]
    );

    let events = hub.events(&fid).await;
    let shown: Vec<(String, Value)> = events
        .iter()
        .map(|e| {
            (
                e["type"].as_str().unwrap().to_string(),
                e["payload"]["text"].clone(),
            )
        })
        .collect();
    assert_eq!(
        shown,
        [
            ("system".to_string(), json!("Session created")),
            ("user.message".into(), json!("Remember APPLE.")),
            ("agent.message".into(), json!("OK, APPLE.")),
            ("system".into(), events[3]["payload"]["text"].clone()),
        ]
    );
    assert_eq!(events[3]["payload"]["code"], "forked_from");
    assert!(events[3]["payload"]["text"]
        .as_str()
        .unwrap()
        .starts_with("Forked from personal/words before the message of "));
    // New ids, in order, and no input to deliver.
    let seqs: Vec<i64> = events.iter().map(|e| e["seq"].as_i64().unwrap()).collect();
    assert_eq!(seqs, [1, 2, 3, 4]);
    assert_ne!(events[1]["event_id"], m1["event_id"]);
    assert_ne!(events[2]["event_id"], a1["event_id"]);
    w.expect_silence(std::time::Duration::from_millis(300))
        .await;
    // The source is as it was.
    assert_eq!(hub.events(&sid).await.len(), 5);

    // Before the first message: nothing to fork, a new conversation.
    let (s, f) = hub
        .post(
            &format!("/api/sessions/{sid}/fork"),
            json!({"event_id": m1["event_id"]}),
        )
        .await;
    assert_eq!(s, 201, "{f}");
    let fid = f["id"].as_str().unwrap().to_string();
    let fs = ack_start(&mut w, &fid).await;
    assert!(fs["payload"].get("fork").is_none(), "{fs}");
    let types: Vec<Value> = hub
        .events(&fid)
        .await
        .iter()
        .map(|e| e["type"].clone())
        .collect();
    assert_eq!(types, [json!("system")]);

    // Not a person's message of this session: not found.
    for e in [a2["event_id"].clone(), json!(uuid::Uuid::now_v7())] {
        let (s, _) = hub
            .post(&format!("/api/sessions/{sid}/fork"), json!({"event_id": e}))
            .await;
        assert_eq!(s, 404);
    }
    hub.finish().await;
}

/// SPEC §15: a fork's copy gets its search words without the answer waiting for them, and adds
/// none to `search_vocab` (the source's are there).
#[tokio::test]
async fn a_forks_copy_is_indexed_later_and_adds_no_words_to_the_vocabulary() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("Words").await;
    ack_start(&mut w, &sid).await;
    input(&hub, &mut w, &sid, "Remember PINEAPPLE.").await;
    reply(&mut w, &sid, "OK, PINEAPPLE.").await;
    let m2 = input(&hub, &mut w, &sid, "Remember BANANA.").await;
    // The source's events put the word into the vocabulary; take it out to see a copy add it.
    let db = &hub.app.db;
    let vocab = "SELECT count(*) FROM search_vocab WHERE word LIKE 'pineappl%'";
    let words = || async {
        sqlx::query_scalar::<_, i64>(vocab)
            .fetch_one(db)
            .await
            .unwrap()
    };
    assert!(words().await > 0);
    sqlx::query("DELETE FROM search_vocab WHERE word LIKE 'pineappl%'")
        .execute(db)
        .await
        .unwrap();

    let fid = fork(&hub, &sid, &m2).await;
    let fork_id = uuid::Uuid::parse_str(&fid).unwrap();
    // Both copied texts with the word come into the index.
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        let found: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM events
             WHERE session_id = $1 AND search_words @@ to_tsquery('hqc', 'pineapple')",
        )
        .bind(fork_id)
        .fetch_one(db)
        .await
        .unwrap();
        if found == 2 {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "indexed: {found}");
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(words().await, 0);
    hub.finish().await;
}

/// SPEC 0.179: a fork leaves out the answer the runtime took back with a `retraction`, and the
/// retraction itself.
#[tokio::test]
async fn a_fork_leaves_out_a_retracted_answer() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("Words").await;
    ack_start(&mut w, &sid).await;
    input(&hub, &mut w, &sid, "Remember APPLE.").await;
    let refused = reply(&mut w, &sid, "I can't help with that.").await;
    w.event(agent_event(
        &sid,
        "retraction",
        json!({"event_ids": [refused["event_id"]]}),
    ))
    .await;
    reply(&mut w, &sid, "OK, APPLE.").await;
    let m2 = input(&hub, &mut w, &sid, "Remember BANANA.").await;

    let fid = fork(&hub, &sid, &m2).await;
    ack_start(&mut w, &fid).await;
    let shown: Vec<(Value, Value)> = hub
        .events(&fid)
        .await
        .iter()
        .map(|e| (e["type"].clone(), e["payload"]["text"].clone()))
        .collect();
    assert_eq!(
        shown[..3],
        [
            (json!("system"), json!("Session created")),
            (json!("user.message"), json!("Remember APPLE.")),
            (json!("agent.message"), json!("OK, APPLE.")),
        ]
    );
    assert_eq!(shown.len(), 4, "{shown:?}");
    hub.finish().await;
}

/// The runtime session id a `session.start` names.
fn runtime_of(start: &Value) -> String {
    start["payload"]["runtime_session_id"]
        .as_str()
        .unwrap()
        .to_string()
}

async fn fork(hub: &TestHub, sid: &str, at: &Value) -> String {
    let (s, f) = hub
        .post(
            &format!("/api/sessions/{sid}/fork"),
            json!({"event_id": at["event_id"]}),
        )
        .await;
    assert_eq!(s, 201, "{f}");
    f["id"].as_str().unwrap().to_string()
}

/// SPEC §6: a fork before a message that came while the agent's text was being written keeps
/// the answer the client shows above it: the newest cut and the last copied event.
#[tokio::test]
async fn a_fork_before_a_message_written_during_the_answer_keeps_the_answer() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("Words").await;
    ack_start(&mut w, &sid).await;
    let m1 = input(&hub, &mut w, &sid, "Remember APPLE.").await;
    w.event(agent_event(&sid, "agent.delta", json!({"text": "OK"})))
        .await;
    let (s, r) = hub
        .post(
            &format!("/api/sessions/{sid}/input"),
            json!({"text": "And BANANA."}),
        )
        .await;
    assert_eq!(s, 201, "{r}");
    let m2 = r["event"].clone();
    assert_eq!(m2["payload"]["during_text"], true);
    let si = w.expect("session.input").await;
    w.reply(
        &si["id"],
        "ack",
        json!({"event_id": m2["event_id"], "joined": true}),
    )
    .await;
    let a1 = agent_event(
        &sid,
        "agent.message",
        json!({"text": "OK, APPLE.", "final": true, "in_reply_to": m1["event_id"]}),
    );
    w.event(a1.clone()).await;

    let f = fork(&hub, &sid, &m2).await;
    let fs = ack_start(&mut w, &f).await;
    assert_eq!(
        fs["payload"]["fork"]["at_event_ids"],
        json!([a1["event_id"]])
    );
    let texts: Vec<Value> = hub
        .events(&f)
        .await
        .iter()
        .map(|e| e["payload"]["text"].clone())
        .collect();
    assert_eq!(
        &texts[1..3],
        [json!("Remember APPLE."), json!("OK, APPLE.")]
    );
    assert!(!texts.contains(&json!("And BANANA.")), "{texts:?}");
    hub.finish().await;
}

/// SPEC 0.232, §6: a side question asked between the message and the answer stands under that
/// answer's text as well, and is no event the fork's answer is looked for among: the fork
/// keeps the answer all the same.
#[tokio::test]
async fn a_side_question_between_a_message_and_its_answer_above_it_is_skipped() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("Words").await;
    ack_start(&mut w, &sid).await;
    let m1 = input(&hub, &mut w, &sid, "Remember APPLE.").await;
    w.event(agent_event(&sid, "agent.delta", json!({"text": "OK"})))
        .await;
    let (s, r) = hub
        .post(
            &format!("/api/sessions/{sid}/input"),
            json!({"text": "And BANANA."}),
        )
        .await;
    assert_eq!(s, 201, "{r}");
    let m2 = r["event"].clone();
    let si = w.expect("session.input").await;
    w.reply(
        &si["id"],
        "ack",
        json!({"event_id": m2["event_id"], "joined": true}),
    )
    .await;
    let (s, q) = hub
        .post(
            &format!("/api/sessions/{sid}/side_question"),
            json!({"text": "What now?"}),
        )
        .await;
    assert_eq!(s, 201, "{q}");
    assert_eq!(q["event"]["payload"]["during_text"], true);
    w.expect("session.side_question").await;
    let a1 = agent_event(
        &sid,
        "agent.message",
        json!({"text": "OK, APPLE.", "final": true, "in_reply_to": m1["event_id"]}),
    );
    w.event(a1.clone()).await;

    let f = fork(&hub, &sid, &m2).await;
    let fs = ack_start(&mut w, &f).await;
    assert_eq!(
        fs["payload"]["fork"]["at_event_ids"],
        json!([a1["event_id"]])
    );
    hub.finish().await;
}

/// SPEC §6: a message the agent took after some of its work (`joined_after`) stands behind the
/// last answer up to that work: a fork before it cuts there and keeps the events up to it.
#[tokio::test]
async fn a_fork_before_a_message_the_agent_took_after_its_work_cuts_at_the_last_answer_before_it() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("Words").await;
    ack_start(&mut w, &sid).await;
    let m1 = input(&hub, &mut w, &sid, "Remember APPLE.").await;
    // m2 is sent while the agent works; it makes a text, a call and a result before it takes it.
    let (s, r) = hub
        .post(
            &format!("/api/sessions/{sid}/input"),
            json!({"text": "And BANANA."}),
        )
        .await;
    assert_eq!(s, 201, "{r}");
    let m2 = r["event"].clone();
    let si = w.expect("session.input").await;
    let a1 = agent_event(
        &sid,
        "agent.message",
        json!({"text": "Looking.", "final": false, "in_reply_to": m1["event_id"]}),
    );
    w.event(a1.clone()).await;
    w.event(agent_event(
        &sid,
        "tool.call",
        json!({"call_id": "toolu_01", "tool": "Bash", "args_preview": "ls"}),
    ))
    .await;
    w.event(agent_event(
        &sid,
        "tool.result",
        json!({"call_id": "toolu_01", "result_preview": "x", "error": false}),
    ))
    .await;
    w.reply(
        &si["id"],
        "ack",
        json!({"event_id": m2["event_id"], "joined": true}),
    )
    .await;
    reply(&mut w, &sid, "OK, APPLE and BANANA.").await;

    let f = fork(&hub, &sid, &m2).await;
    let fs = ack_start(&mut w, &f).await;
    assert_eq!(
        fs["payload"]["fork"]["at_event_ids"],
        json!([a1["event_id"]])
    );
    let types: Vec<(String, Value)> = hub
        .events(&f)
        .await
        .iter()
        .map(|e| {
            (
                e["type"].as_str().unwrap().to_string(),
                e["payload"]["text"].clone(),
            )
        })
        .collect();
    assert!(
        types.contains(&("agent.message".to_string(), json!("Looking."))),
        "{types:?}"
    );
    assert!(
        !types
            .iter()
            .any(|(_, t)| t == "OK, APPLE and BANANA." || t == "And BANANA."),
        "{types:?}"
    );
    hub.finish().await;
}

/// SPEC 0.221: a fork leaves out `usage` and `status`, so its `seq` are not the source's. Its copy
/// of a message the agent took after some of its work names that place in the fork's own `seq`
/// (the copy of the result), and a fork of the fork before the copy cuts where a fork of the
/// source would, not at an answer after it.
#[tokio::test]
async fn a_forks_copy_of_a_joined_message_keeps_its_place_in_the_forks_seq() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("Words").await;
    ack_start(&mut w, &sid).await;
    // A turn before, whose `usage` and `status` no fork copies.
    input(&hub, &mut w, &sid, "Hello.").await;
    let hello = reply(&mut w, &sid, "Hello.").await;
    w.event(agent_event(
        &sid,
        "usage",
        json!({"input_tokens": 1, "output_tokens": 1}),
    ))
    .await;
    w.event(agent_event(&sid, "status", json!({"state": "idle"})))
        .await;
    let m1 = input(&hub, &mut w, &sid, "Remember APPLE.").await;
    let (s, r) = hub
        .post(
            &format!("/api/sessions/{sid}/input"),
            json!({"text": "And BANANA."}),
        )
        .await;
    assert_eq!(s, 201, "{r}");
    let m2 = r["event"].clone();
    let si = w.expect("session.input").await;
    let a1 = agent_event(
        &sid,
        "agent.message",
        json!({"text": "Looking.", "final": false, "in_reply_to": m1["event_id"]}),
    );
    w.event(a1.clone()).await;
    w.event(agent_event(
        &sid,
        "tool.call",
        json!({"call_id": "toolu_01", "tool": "Bash", "args_preview": "ls"}),
    ))
    .await;
    w.event(agent_event(
        &sid,
        "tool.result",
        json!({"call_id": "toolu_01", "result_preview": "x", "error": false}),
    ))
    .await;
    w.reply(
        &si["id"],
        "ack",
        json!({"event_id": m2["event_id"], "joined": true}),
    )
    .await;
    reply(&mut w, &sid, "OK, APPLE and BANANA.").await;
    let m3 = input(&hub, &mut w, &sid, "And CHERRY.").await;

    // The fork before CHERRY: BANANA's copy stands behind the copy of the result.
    let f = fork(&hub, &sid, &m3).await;
    ack_start(&mut w, &f).await;
    let copied = hub.events(&f).await;
    let banana = copied
        .iter()
        .find(|e| e["payload"]["text"] == "And BANANA.")
        .unwrap()
        .clone();
    let result = copied.iter().find(|e| e["type"] == "tool.result").unwrap();
    assert_eq!(
        banana["payload"]["joined_after"], result["seq"],
        "{copied:?}"
    );

    // A fork of the fork before BANANA's copy cuts at "Looking.", not at the answer after it.
    let ff = fork(&hub, &f, &banana).await;
    let ffs = ack_start(&mut w, &ff).await;
    assert_eq!(
        ffs["payload"]["fork"]["at_event_ids"],
        json!([a1["event_id"], hello["event_id"]])
    );
    hub.finish().await;
}

/// SPEC §6: an answer to the message itself is no answer shown above it, so a fork before the
/// message neither cuts at it nor copies it.
#[tokio::test]
async fn a_fork_before_a_message_written_during_the_answer_leaves_out_its_own_answer() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("Words").await;
    ack_start(&mut w, &sid).await;
    input(&hub, &mut w, &sid, "Remember APPLE.").await;
    let a0 = reply(&mut w, &sid, "OK, APPLE.").await;
    input(&hub, &mut w, &sid, "Remember BANANA.").await;
    w.event(agent_event(&sid, "agent.delta", json!({"text": "OK"})))
        .await;
    let (s, r) = hub
        .post(
            &format!("/api/sessions/{sid}/input"),
            json!({"text": "And CHERRY."}),
        )
        .await;
    assert_eq!(s, 201, "{r}");
    let m2 = r["event"].clone();
    assert_eq!(m2["payload"]["during_text"], true);
    let si = w.expect("session.input").await;
    w.reply(
        &si["id"],
        "ack",
        json!({"event_id": m2["event_id"], "joined": true}),
    )
    .await;
    w.event(agent_event(
        &sid,
        "agent.message",
        json!({"text": "OK, CHERRY.", "final": true, "in_reply_to": m2["event_id"]}),
    ))
    .await;

    let f = fork(&hub, &sid, &m2).await;
    let fs = ack_start(&mut w, &f).await;
    assert_eq!(
        fs["payload"]["fork"]["at_event_ids"],
        json!([a0["event_id"]])
    );
    let texts: Vec<Value> = hub
        .events(&f)
        .await
        .iter()
        .map(|e| e["payload"]["text"].clone())
        .collect();
    assert!(texts.contains(&json!("Remember BANANA.")), "{texts:?}");
    assert!(!texts.contains(&json!("OK, CHERRY.")), "{texts:?}");
    hub.finish().await;
}

/// SPEC §6: a message that came while a turn ran and waited for a turn of its own stands after
/// the turn it waited through; a fork before it keeps that turn: its calls and its answer, the
/// newest cut.
#[tokio::test]
async fn a_fork_before_a_message_that_waited_for_its_turn_keeps_the_turn_it_waited_through() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("Words").await;
    ack_start(&mut w, &sid).await;
    let m1 = input(&hub, &mut w, &sid, "Run the tests.").await;
    w.event(agent_event(
        &sid,
        "tool.call",
        json!({"call_id": "c1", "tool": "Bash", "args_preview": "{\"command\":\"make test\"}"}),
    ))
    .await;
    // A slash command written meanwhile waits for the end of the turn (SPEC §17.2).
    let (s, r) = hub
        .post(
            &format!("/api/sessions/{sid}/input"),
            json!({"text": "/cost"}),
        )
        .await;
    assert_eq!(s, 201, "{r}");
    let m2 = r["event"].clone();
    let si = w.expect("session.input").await;
    w.event(agent_event(
        &sid,
        "tool.result",
        json!({"call_id": "c1", "result_preview": "ok", "error": false}),
    ))
    .await;
    let a1 = agent_event(
        &sid,
        "agent.message",
        json!({"text": "Tests pass.", "final": true, "in_reply_to": m1["event_id"]}),
    );
    w.event(a1.clone()).await;
    w.event(agent_event(
        &sid,
        "status",
        json!({"state": "idle", "in_reply_to": m1["event_id"]}),
    ))
    .await;
    w.reply(&si["id"], "ack", json!({"event_id": m2["event_id"]}))
        .await;
    w.event(agent_event(
        &sid,
        "agent.message",
        json!({"text": "Total cost: $0.01", "final": true, "in_reply_to": m2["event_id"]}),
    ))
    .await;

    let f = fork(&hub, &sid, &m2).await;
    let fs = ack_start(&mut w, &f).await;
    assert_eq!(
        fs["payload"]["fork"]["at_event_ids"],
        json!([a1["event_id"]])
    );
    let shown: Vec<(Value, Value)> = hub
        .events(&f)
        .await
        .iter()
        .map(|e| (e["type"].clone(), e["payload"]["text"].clone()))
        .collect();
    assert_eq!(
        &shown[1..5],
        [
            (json!("user.message"), json!("Run the tests.")),
            (json!("tool.call"), Value::Null),
            (json!("tool.result"), Value::Null),
            (json!("agent.message"), json!("Tests pass.")),
        ]
    );
    assert_eq!(shown.len(), 6, "{shown:?}");
    hub.finish().await;
}

/// SPEC §6: a message written during the agent's text that the agent took only after that turn
/// stands after the turn, as any message that waited does; a fork before it keeps the whole
/// turn, not only the text being written when it came.
#[tokio::test]
async fn a_fork_before_a_message_written_during_the_text_that_waited_keeps_the_whole_turn() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("Words").await;
    ack_start(&mut w, &sid).await;
    let m1 = input(&hub, &mut w, &sid, "Run the tests.").await;
    w.event(agent_event(
        &sid,
        "agent.delta",
        json!({"text": "Let me run them."}),
    ))
    .await;
    let (s, r) = hub
        .post(
            &format!("/api/sessions/{sid}/input"),
            json!({"text": "And the linter."}),
        )
        .await;
    assert_eq!(s, 201, "{r}");
    let m2 = r["event"].clone();
    assert_eq!(m2["payload"]["during_text"], true);
    // The worker holds it to the end of the turn.
    let si = w.expect("session.input").await;
    let said = agent_event(
        &sid,
        "agent.message",
        json!({"text": "Let me run them.", "final": false}),
    );
    w.event(said.clone()).await;
    w.event(agent_event(
        &sid,
        "tool.call",
        json!({"call_id": "c1", "tool": "Bash", "args_preview": "{\"command\":\"make test\"}"}),
    ))
    .await;
    w.event(agent_event(
        &sid,
        "tool.result",
        json!({"call_id": "c1", "result_preview": "ok", "error": false}),
    ))
    .await;
    let a1 = agent_event(
        &sid,
        "agent.message",
        json!({"text": "Tests pass.", "final": true, "in_reply_to": m1["event_id"]}),
    );
    w.event(a1.clone()).await;
    w.event(agent_event(
        &sid,
        "status",
        json!({"state": "idle", "in_reply_to": m1["event_id"]}),
    ))
    .await;
    w.reply(&si["id"], "ack", json!({"event_id": m2["event_id"]}))
        .await;
    w.event(agent_event(
        &sid,
        "tool.call",
        json!({"call_id": "c2", "tool": "Bash", "args_preview": "{\"command\":\"make lint\"}"}),
    ))
    .await;
    w.event(agent_event(
        &sid,
        "agent.message",
        json!({"text": "Lint is clean.", "final": true, "in_reply_to": m2["event_id"]}),
    ))
    .await;

    let f = fork(&hub, &sid, &m2).await;
    let fs = ack_start(&mut w, &f).await;
    assert_eq!(
        fs["payload"]["fork"]["at_event_ids"],
        json!([a1["event_id"], said["event_id"]])
    );
    let shown: Vec<(Value, Value)> = hub
        .events(&f)
        .await
        .iter()
        .map(|e| (e["type"].clone(), e["payload"]["text"].clone()))
        .collect();
    assert_eq!(
        &shown[1..6],
        [
            (json!("user.message"), json!("Run the tests.")),
            (json!("agent.message"), json!("Let me run them.")),
            (json!("tool.call"), Value::Null),
            (json!("tool.result"), Value::Null),
            (json!("agent.message"), json!("Tests pass.")),
        ]
    );
    assert_eq!(shown.len(), 7, "{shown:?}");
    hub.finish().await;
}

/// A fork of a fork: before a message of its copied history it cuts in the transcript that
/// history was first written in, by the ids the runtime gave it, even with the fork between
/// never run and the first session deleted; before a message after its own turns, in its own
/// transcript.
#[tokio::test]
async fn a_fork_of_a_fork_cuts_where_the_records_are() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let a = hub.create_session("Words").await;
    let start = ack_start(&mut w, &a).await;
    input(&hub, &mut w, &a, "Remember APPLE.").await;
    let a1 = reply(&mut w, &a, "OK, APPLE.").await;
    input(&hub, &mut w, &a, "Remember BANANA.").await;
    reply(&mut w, &a, "OK, BANANA.").await;
    let m3 = input(&hub, &mut w, &a, "Remember CHERRY.").await;

    // The first fork, before CHERRY; it never runs a turn.
    let f1 = fork(&hub, &a, &m3).await;
    let s1 = ack_start(&mut w, &f1).await;
    let copied = hub.events(&f1).await;
    let banana = copied
        .iter()
        .find(|e| e["payload"]["text"] == "Remember BANANA.")
        .unwrap()
        .clone();
    assert_eq!(
        s1["payload"]["fork"]["runtime_session_id"],
        runtime_of(&start)
    );

    // A fork of it before BANANA, a copied message: A's transcript, A's record of APPLE's
    // answer, also once A is deleted (its transcript stays on the worker, SPEC §17.4).
    assert_eq!(hub.delete(&format!("/api/sessions/{a}")).await, 204);
    w.expect("session.kill").await;
    let f2 = fork(&hub, &f1, &banana).await;
    let s2 = ack_start(&mut w, &f2).await;
    assert_eq!(
        s2["payload"]["fork"],
        json!({"runtime_session_id": runtime_of(&start), "at_event_ids": [a1["event_id"]]})
    );
    let texts: Vec<Value> = hub
        .events(&f2)
        .await
        .iter()
        .map(|e| e["payload"]["text"].clone())
        .collect();
    assert_eq!(
        &texts[1..3],
        [json!("Remember APPLE."), json!("OK, APPLE.")]
    );

    // The second fork runs a turn of its own; a fork of it after that turn cuts in its own
    // transcript, at its own answer only.
    input(&hub, &mut w, &f2, "Remember DATE.").await;
    let own = reply(&mut w, &f2, "OK, DATE.").await;
    let m = input(&hub, &mut w, &f2, "Remember ELDER.").await;
    let f3 = fork(&hub, &f2, &m).await;
    let s3 = ack_start(&mut w, &f3).await;
    assert_eq!(
        s3["payload"]["fork"],
        json!({"runtime_session_id": runtime_of(&s2), "at_event_ids": [own["event_id"]]})
    );
    // Its note names the fork it was made from, not the copied `forked_from` of that fork.
    let middle = hub.session(&f2).await["slug"].as_str().unwrap().to_string();
    let text = sent_text(&hub, &mut w, &f3, "Remember FIG.").await;
    assert!(
        text.as_str().unwrap().starts_with(&format!(
            "[hqc fork] Forked from personal/{middle} before the message of "
        )),
        "{text}"
    );
    hub.finish().await;
}

/// After `/clear` the runtime goes on in another transcript (SPEC §8.1): a fork before a
/// message of the conversation before it cuts the transcript that conversation was written in,
/// one after the first answer after it the new one, and one before that answer starts a new
/// conversation.
#[tokio::test]
async fn a_fork_before_a_clear_cuts_the_transcript_before_it() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("Words").await;
    let start = ack_start(&mut w, &sid).await;
    input(&hub, &mut w, &sid, "Remember APPLE.").await;
    let a1 = reply(&mut w, &sid, "OK, APPLE.").await;
    let m2 = input(&hub, &mut w, &sid, "/clear").await;
    // The worker's line of `conversation_reset`, sent before the new transcript's state.
    let mut line = agent_event(
        &sid,
        "system",
        json!({"code": "conversation_cleared", "text": "Conversation cleared"}),
    );
    line["author"] = json!({"kind": "system"});
    w.event(line).await;
    // `/clear`'s own result ends its turn: no answer of the agent.
    w.event(agent_event(
        &sid,
        "status",
        json!({"state": "idle", "in_reply_to": m2["event_id"]}),
    ))
    .await;
    let cleared = uuid::Uuid::new_v4().to_string();
    for runtime in [runtime_of(&start), cleared.clone(), cleared.clone()] {
        w.send(
            "session.state",
            json!({"session_id": sid, "process_state": "running", "locked_by": "hqc",
                "runtime_session_id": runtime}),
        )
        .await;
        w.expect("ack").await;
    }
    let m3 = input(&hub, &mut w, &sid, "What did I say?").await;
    let a2 = reply(&mut w, &sid, "Nothing to remember.").await;
    let m4 = input(&hub, &mut w, &sid, "And now?").await;

    let f = fork(&hub, &sid, &m2).await;
    let fs = ack_start(&mut w, &f).await;
    assert_eq!(
        fs["payload"]["fork"],
        json!({"runtime_session_id": runtime_of(&start), "at_event_ids": [a1["event_id"]]})
    );
    // Before the first answer after `/clear` the agent's context was empty: a new conversation.
    let f = fork(&hub, &sid, &m3).await;
    let fs = ack_start(&mut w, &f).await;
    assert!(fs["payload"]["fork"].is_null(), "{fs}");
    let f = fork(&hub, &sid, &m4).await;
    let fs = ack_start(&mut w, &f).await;
    assert_eq!(
        fs["payload"]["fork"],
        json!({"runtime_session_id": cleared, "at_event_ids": [a2["event_id"]]})
    );
    hub.finish().await;
}

/// The text the worker gets for a person's input, acknowledged.
async fn sent_text(hub: &TestHub, w: &mut FakeWorker, sid: &str, text: &str) -> Value {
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
    si["payload"]["text"].clone()
}

/// SPEC §6: the agent of a fork with copied history is told it is a copy with the first input
/// after the cut, also when that input is sent again after a reconnect; the feed keeps the
/// text as typed, and a later input, the source and a fork before the first message get none.
#[tokio::test]
async fn the_first_input_of_a_fork_tells_its_agent_it_is_a_copy() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("Words").await;
    ack_start(&mut w, &sid).await;
    let m1 = input(&hub, &mut w, &sid, "Remember APPLE.").await;
    reply(&mut w, &sid, "OK, APPLE.").await;
    let m2 = input(&hub, &mut w, &sid, "Remember BANANA.").await;
    reply(&mut w, &sid, "OK, BANANA.").await;

    let f = fork(&hub, &sid, &m2).await;
    ack_start(&mut w, &f).await;
    // The source's inputs go as typed.
    assert_eq!(
        sent_text(&hub, &mut w, &sid, "Remember CHERRY.").await,
        "Remember CHERRY."
    );

    let own = format!(
        "personal/{}",
        hub.session(&f).await["slug"].as_str().unwrap()
    );
    let (s, r) = hub
        .post(
            &format!("/api/sessions/{f}/input"),
            json!({"text": "the typed text"}),
        )
        .await;
    assert_eq!(s, 201, "{r}");
    let eid = r["event"]["event_id"].clone();
    let si = w.expect("session.input").await;
    assert_eq!(si["payload"]["event_id"], eid);
    let text = si["payload"]["text"].as_str().unwrap().to_string();
    assert!(
        text.starts_with("[hqc fork] Forked from personal/words before the message of "),
        "{text}"
    );
    assert!(
        text.contains(&format!("; this session is {own}, separate from it")),
        "{text}"
    );
    assert!(text.ends_with("\n\nthe typed text"), "{text}");

    // Not acknowledged: sent again after a reconnect, with the note again.
    w.close().await;
    hub.wait_session(&f, "worker_offline", |v| v["state"] == "worker_offline")
        .await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    ack_start(&mut w, &f).await;
    let again = w.expect("session.input").await;
    assert_eq!(again["payload"]["event_id"], eid);
    assert_eq!(again["payload"]["text"], text.as_str());
    w.reply(&again["id"], "ack", json!({"event_id": eid})).await;

    // The feed shows what was typed.
    let events = hub.events(&f).await;
    let stored = events.iter().find(|e| e["event_id"] == eid).unwrap();
    assert_eq!(stored["payload"]["text"], "the typed text");

    // The fork's next input goes as typed.
    reply(&mut w, &f, "OK.").await;
    assert_eq!(sent_text(&hub, &mut w, &f, "And then?").await, "And then?");

    // A fork before the first message has no copied history and no note.
    let f0 = fork(&hub, &sid, &m1).await;
    ack_start(&mut w, &f0).await;
    assert_eq!(sent_text(&hub, &mut w, &f0, "Hello.").await, "Hello.");
    hub.finish().await;
}

/// SPEC §6: a slash command first in a fork goes as typed, and a failed first input does not
/// count: the next input carries the note. A file path is no command: it carries the note itself.
#[tokio::test]
async fn a_command_or_a_failed_input_leaves_the_note_to_the_next_input() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("Words").await;
    ack_start(&mut w, &sid).await;
    input(&hub, &mut w, &sid, "Remember APPLE.").await;
    reply(&mut w, &sid, "OK, APPLE.").await;
    let m2 = input(&hub, &mut w, &sid, "Remember BANANA.").await;
    let note = "[hqc fork] Forked from personal/words before the message of ";

    let f = fork(&hub, &sid, &m2).await;
    ack_start(&mut w, &f).await;
    assert_eq!(sent_text(&hub, &mut w, &f, "/compact").await, "/compact");
    let text = sent_text(&hub, &mut w, &f, "Go on.").await;
    assert!(text.as_str().unwrap().starts_with(note), "{text}");

    let f = fork(&hub, &sid, &m2).await;
    ack_start(&mut w, &f).await;
    let text = sent_text(&hub, &mut w, &f, "/Users/me/part.stl").await;
    assert!(text.as_str().unwrap().starts_with(note), "{text}");
    assert_eq!(sent_text(&hub, &mut w, &f, "Go on.").await, "Go on.");

    let f = fork(&hub, &sid, &m2).await;
    ack_start(&mut w, &f).await;
    let (s, r) = hub
        .post(
            &format!("/api/sessions/{f}/input"),
            json!({"text": "Go on."}),
        )
        .await;
    assert_eq!(s, 201, "{r}");
    let si = w.expect("session.input").await;
    assert!(
        si["payload"]["text"].as_str().unwrap().starts_with(note),
        "{si}"
    );
    w.reply(
        &si["id"],
        "error",
        json!({"code": "internal", "message": "the inbox is gone", "retryable": false}),
    )
    .await;
    hub.wait_events(&f, "input_rejected", |e| {
        e.iter().any(|e| e["payload"]["code"] == "input_rejected")
    })
    .await;
    let text = sent_text(&hub, &mut w, &f, "Go on, then.").await;
    assert!(text.as_str().unwrap().starts_with(note), "{text}");
    hub.finish().await;
}

/// SPEC 0.231: Q1 was typed during a turn that a Stop ended and Q2 reaches the worker once that
/// turn is over; the worker acks both `quiet`, written into the agent's history without a turn
/// after that turn's last answer. A fork's agent never gets them (its transcript is cut at an
/// `agent.message`), so the copy does not show them: before M, the input typed after them, and
/// before Q2 itself (Q1 stands after the stopped turn's answer too); a fork cut at the answer of
/// M's turn keeps both.
#[tokio::test]
async fn a_fork_leaves_out_the_quiet_messages_its_agent_never_got() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("Words").await;
    ack_start(&mut w, &sid).await;
    let a = input(&hub, &mut w, &sid, "Run the tests.").await;
    // Q1 is typed during the turn; Q2 goes to the worker after Q1's ack, once the stopped
    // turn is over.
    let mut quiet = Vec::new();
    for text in ["Q1 first", "Q2 second"] {
        let (s, r) = hub
            .post(&format!("/api/sessions/{sid}/input"), json!({"text": text}))
            .await;
        assert_eq!(s, 201, "{r}");
        quiet.push(r["event"].clone());
        if quiet.len() == 1 {
            // One input is in flight at a time: its ack lets the next one go.
            let si = w.expect("session.input").await;
            w.event(agent_event(
                &sid,
                "agent.message",
                json!({"text": "Stopped.", "final": true, "interrupted": true,
                       "in_reply_to": a["event_id"]}),
            ))
            .await;
            w.event(agent_event(
                &sid,
                "status",
                json!({"state": "idle", "in_reply_to": a["event_id"]}),
            ))
            .await;
            w.reply(
                &si["id"],
                "ack",
                json!({"event_id": quiet[0]["event_id"], "quiet": true}),
            )
            .await;
        }
    }
    let si = w.expect("session.input").await;
    w.reply(
        &si["id"],
        "ack",
        json!({"event_id": quiet[1]["event_id"], "quiet": true}),
    )
    .await;
    let m = input(&hub, &mut w, &sid, "Now M.").await;
    let am = agent_event(
        &sid,
        "agent.message",
        json!({"text": "M done.", "final": true, "in_reply_to": m["event_id"]}),
    );
    w.event(am.clone()).await;
    w.event(agent_event(
        &sid,
        "status",
        json!({"state": "idle", "in_reply_to": m["event_id"]}),
    ))
    .await;
    let n = input(&hub, &mut w, &sid, "Then N.").await;

    let texts = |evs: Vec<Value>| -> Vec<String> {
        evs.iter()
            .filter(|e| e["type"] == "user.message")
            .map(|e| e["payload"]["text"].as_str().unwrap().to_string())
            .collect()
    };
    let f = fork(&hub, &sid, &m).await;
    ack_start(&mut w, &f).await;
    assert_eq!(texts(hub.events(&f).await), ["Run the tests."]);
    let f = fork(&hub, &sid, &quiet[1]).await;
    ack_start(&mut w, &f).await;
    assert_eq!(texts(hub.events(&f).await), ["Run the tests."]);
    let f = fork(&hub, &sid, &n).await;
    ack_start(&mut w, &f).await;
    assert_eq!(
        texts(hub.events(&f).await),
        ["Run the tests.", "Q1 first", "Q2 second", "Now M."]
    );
    hub.finish().await;
}

/// A turn that a Stop ended, with the messages typed during it written quiet: the input that
/// started the turn, the quiet ones (acked after `between` ran), the stopped turn's answer.
/// `between` runs after the stopped turn's end and before the acks of the quiet messages: what the
/// CLI did meanwhile.
async fn stopped_turn_with_quiet(
    hub: &TestHub,
    w: &mut FakeWorker,
    sid: &str,
    texts: &[&str],
    between: impl AsyncFnOnce(&mut FakeWorker),
) -> (Value, Vec<Value>, Value) {
    let a = input(hub, w, sid, "Run the tests.").await;
    let mut posted = Vec::new();
    for text in texts {
        let (st, r) = hub
            .post(&format!("/api/sessions/{sid}/input"), json!({"text": text}))
            .await;
        assert_eq!(st, 201, "{r}");
        posted.push(r["event"].clone());
    }
    // One input is in flight at a time: the first goes out now, the rest after each ack.
    let mut frame = Some(w.expect("session.input").await);
    let stopped = agent_event(
        sid,
        "agent.message",
        json!({"text": "Stopped.", "final": true, "interrupted": true,
               "in_reply_to": a["event_id"]}),
    );
    w.event(stopped.clone()).await;
    // A fork copies no `usage` and no `status`: the numbers of the copy are not the source's.
    w.event(agent_event(
        sid,
        "usage",
        json!({"input_tokens": 1, "output_tokens": 1}),
    ))
    .await;
    w.event(agent_event(
        sid,
        "status",
        json!({"state": "idle", "in_reply_to": a["event_id"]}),
    ))
    .await;
    between(w).await;
    for q in &posted {
        let si = match frame.take() {
            Some(f) => f,
            None => w.expect("session.input").await,
        };
        w.reply(
            &si["id"],
            "ack",
            json!({"event_id": q["event_id"], "quiet": true}),
        )
        .await;
    }
    (a, posted, stopped)
}

fn user_texts(evs: Vec<Value>) -> Vec<String> {
    evs.iter()
        .filter(|e| e["type"] == "user.message")
        .map(|e| e["payload"]["text"].as_str().unwrap().to_string())
        .collect()
}

/// SPEC 0.231: the CLI ran a turn of its own (a stored `agent.message`) between the stopped
/// turn's end and the ack of a quiet message: Claude Code recorded the message after that turn's
/// answer, and a fork before the next message cuts at that answer, so the copy leaves it out
/// (`joined_after` is the end of the own turn, not the stopped turn's).
#[tokio::test]
async fn a_fork_leaves_out_a_quiet_message_recorded_after_a_turn_of_the_cli_s_own() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("Words").await;
    ack_start(&mut w, &sid).await;
    let own = agent_event(
        &sid,
        "agent.message",
        json!({"text": "A task finished.", "final": true}),
    );
    let own2 = own.clone();
    stopped_turn_with_quiet(&hub, &mut w, &sid, &["Q1 first"], async |w| {
        w.event(own2).await;
        w.event(agent_event(&sid, "status", json!({"state": "idle"})))
            .await;
    })
    .await;
    let m = input(&hub, &mut w, &sid, "Now M.").await;
    reply(&mut w, &sid, "M done.").await;

    let f = fork(&hub, &sid, &m).await;
    let fs = ack_start(&mut w, &f).await;
    assert_eq!(
        fs["payload"]["fork"]["at_event_ids"][0], own["event_id"],
        "{fs}"
    );
    assert_eq!(user_texts(hub.events(&f).await), ["Run the tests."]);
    hub.finish().await;
}

/// SPEC 0.231: a fork of a copy cuts by the copy's own events: `joined_after` of a quiet message
/// is carried into the copy's `seq` (the copy has no `usage` and no `status`). A fork before a
/// copied message after the stopped turn's answer leaves it out; one before a later message, which
/// cuts at an answer after it, keeps it, as the source's numbers alone would not say.
#[tokio::test]
async fn a_fork_of_a_copy_leaves_out_a_quiet_message_by_the_copys_own_place() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("Words").await;
    ack_start(&mut w, &sid).await;
    stopped_turn_with_quiet(&hub, &mut w, &sid, &["Q1 first"], async |_| {}).await;
    input(&hub, &mut w, &sid, "Now M.").await;
    reply(&mut w, &sid, "M done.").await;
    input(&hub, &mut w, &sid, "Then N.").await;
    reply(&mut w, &sid, "N done.").await;
    let p = input(&hub, &mut w, &sid, "Then P.").await;

    // The first fork keeps Q1: it was recorded before the answer where this fork is cut.
    let f = fork(&hub, &sid, &p).await;
    ack_start(&mut w, &f).await;
    let copied = hub.events(&f).await;
    assert_eq!(
        user_texts(copied.clone()),
        ["Run the tests.", "Q1 first", "Now M.", "Then N."]
    );
    let copy_of = |text: &str| {
        copied
            .iter()
            .find(|e| e["payload"]["text"] == text)
            .unwrap()
            .clone()
    };
    // A fork of the copy before the copied M: Q1 stands after the record where it cuts.
    let ff = fork(&hub, &f, &copy_of("Now M.")).await;
    ack_start(&mut w, &ff).await;
    assert_eq!(user_texts(hub.events(&ff).await), ["Run the tests."]);
    // Before the copied N it cuts at M's answer, after Q1 was recorded: Q1 stays.
    let ff = fork(&hub, &f, &copy_of("Then N.")).await;
    ack_start(&mut w, &ff).await;
    assert_eq!(
        user_texts(hub.events(&ff).await),
        ["Run the tests.", "Q1 first", "Now M."]
    );
    hub.finish().await;
}

/// SPEC 0.221: a `joined_after` a worker stored as sent (a string, a fraction, a number past a
/// bigint) is read as absent: forks of the session cut and copy as without it, not fail.
#[tokio::test]
async fn a_joined_after_that_is_no_integer_is_absent_for_a_fork() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("Words").await;
    ack_start(&mut w, &sid).await;
    let mut inputs = Vec::new();
    for (i, text) in ["one", "two", "three", "four"].into_iter().enumerate() {
        inputs.push(input(&hub, &mut w, &sid, text).await);
        reply(&mut w, &sid, &format!("answer {i}")).await;
    }
    for (m, bad) in inputs.iter().zip([json!("x"), json!(1.5), json!(1e30)]) {
        sqlx::query(
            "UPDATE events SET payload = jsonb_set(payload, '{joined_after}', $2) WHERE event_id = $1",
        )
        .bind(m["event_id"].as_str().unwrap().parse::<uuid::Uuid>().unwrap())
        .bind(bad)
        .execute(&hub.app.db)
        .await
        .unwrap();
    }

    // Before them, between them and after them.
    for at in [&inputs[0], &inputs[1], &inputs[3]] {
        let f = fork(&hub, &sid, at).await;
        ack_start(&mut w, &f).await;
        for e in hub.events(&f).await {
            assert!(
                e["payload"].get("joined_after").is_none(),
                "the copy carries joined_after: {e}"
            );
        }
    }
    let f = fork(&hub, &sid, &inputs[3]).await;
    ack_start(&mut w, &f).await;
    assert_eq!(
        user_texts(hub.events(&f).await),
        ["one", "two", "three"],
        "the inputs with a bad joined_after are copied"
    );
    hub.finish().await;
}

/// SPEC 0.303: a copied reaction names the copy's `seq` of the agent message it reacts to (a
/// fork leaves out `usage`, so the `seq` differ); one whose message is not copied loses the
/// `reaction`, and the text stays.
#[tokio::test]
async fn a_forks_copy_of_a_reaction_names_its_message_in_the_forks_seq() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("Words").await;
    ack_start(&mut w, &sid).await;
    input(&hub, &mut w, &sid, "Remember APPLE.").await;
    // A `usage` before the answer: no fork copies it, so the answer's `seq` is not its copy's.
    let usage = w
        .event(agent_event(
            &sid,
            "usage",
            json!({"input_tokens": 1, "output_tokens": 1}),
        ))
        .await;
    let a1 = w
        .event(agent_event(
            &sid,
            "agent.message",
            json!({"text": "OK, APPLE.", "final": true}),
        ))
        .await;
    let react = |seq: &Value| {
        json!({"text": "> APPLE\n\n👍",
               "reaction": {"emoji": "👍", "seq": seq, "quote": "APPLE", "at": 3, "len": 5}})
    };
    let (s, r) = hub
        .post(&format!("/api/sessions/{sid}/input"), react(&a1["seq"]))
        .await;
    assert_eq!(s, 201, "{r}");
    let m2 = r["event"].clone();
    let si = w.expect("session.input").await;
    w.reply(&si["id"], "ack", json!({"event_id": m2["event_id"]}))
        .await;
    reply(&mut w, &sid, "Glad.").await;
    // The reaction of a message no fork copies (a worker may have stored anything).
    let (s, r) = hub
        .post(&format!("/api/sessions/{sid}/input"), react(&a1["seq"]))
        .await;
    assert_eq!(s, 201, "{r}");
    let m3 = r["event"].clone();
    let si = w.expect("session.input").await;
    w.reply(&si["id"], "ack", json!({"event_id": m3["event_id"]}))
        .await;
    sqlx::query(
        "UPDATE events SET payload = jsonb_set(payload, '{reaction,seq}', $2) WHERE event_id = $1",
    )
    .bind(
        m3["event_id"]
            .as_str()
            .unwrap()
            .parse::<uuid::Uuid>()
            .unwrap(),
    )
    .bind(usage["seq"].clone())
    .execute(&hub.app.db)
    .await
    .unwrap();
    let m4 = input(&hub, &mut w, &sid, "And BANANA.").await;

    let f = fork(&hub, &sid, &m4).await;
    ack_start(&mut w, &f).await;
    let copied = hub.events(&f).await;
    let copy_of = |text: &str| {
        copied
            .iter()
            .find(|e| e["payload"]["text"] == text)
            .unwrap_or_else(|| panic!("no {text} in {copied:?}"))
    };
    let a1_copy = copy_of("OK, APPLE.");
    assert_ne!(a1_copy["seq"], a1["seq"], "the test needs differing seq");
    let reactions: Vec<&Value> = copied
        .iter()
        .filter(|e| e["payload"]["text"] == "> APPLE\n\n👍")
        .collect();
    assert_eq!(reactions.len(), 2, "{copied:?}");
    assert_eq!(
        reactions[0]["payload"]["reaction"],
        json!({"emoji": "👍", "meaning": "Done", "quiet": false, "seq": a1_copy["seq"], "quote": "APPLE", "at": 3, "len": 5}),
        "{copied:?}"
    );
    assert!(
        reactions[1]["payload"].get("reaction").is_none(),
        "{copied:?}"
    );
    hub.finish().await;
}

/// SPEC 0.311: a copied agent reaction names the copy's `seq` of the message it is on (a fork
/// leaves out `usage`, so the `seq` differ), and one whose message is not copied is left out.
#[tokio::test]
async fn a_forks_copy_of_an_agent_reaction_names_its_message_in_the_forks_seq() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("box").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("Words").await;
    let start = ack_start(&mut w, &sid).await;
    let session_token = start["payload"]["session_token"]
        .as_str()
        .unwrap()
        .to_string();
    // A `usage` first: no fork copies it, so the message's `seq` is not its copy's.
    let usage = w
        .event(agent_event(
            &sid,
            "usage",
            json!({"input_tokens": 1, "output_tokens": 1}),
        ))
        .await;
    let m1 = input(&hub, &mut w, &sid, "Remember APPLE and PEAR.").await;
    let react = |quote: &str| {
        let rid = uuid::Uuid::now_v7().to_string();
        let args = json!({"message": "user", "quote": quote, "emoji": "✅"});
        (rid, args)
    };
    for quote in ["APPLE", "PEAR"] {
        let (rid, args) = react(quote);
        w.send(
            "mcp.call",
            json!({"request_id": rid, "session_token": session_token, "tool": "hqc_react", "args": args}),
        )
        .await;
        let r = w.expect("mcp.result").await;
        assert_eq!(r["payload"]["result"]["message_seq"], m1["seq"], "{r}");
    }
    reply(&mut w, &sid, "OK.").await;
    // The second reaction made to name a message no fork copies.
    sqlx::query(
        "UPDATE events SET payload = jsonb_set(payload, '{seq}', $2)
         WHERE session_id = $1 AND type = 'agent.reaction' AND payload ->> 'quote' = 'PEAR'",
    )
    .bind(sid.parse::<uuid::Uuid>().unwrap())
    .bind(usage["seq"].clone())
    .execute(&hub.app.db)
    .await
    .unwrap();
    let m2 = input(&hub, &mut w, &sid, "And BANANA.").await;

    let f = fork(&hub, &sid, &m2).await;
    ack_start(&mut w, &f).await;
    let copied = hub.events(&f).await;
    let m1_copy = copied
        .iter()
        .find(|e| e["payload"]["text"] == "Remember APPLE and PEAR.")
        .expect("the message is copied");
    assert_ne!(m1_copy["seq"], m1["seq"], "the test needs differing seq");
    let reactions: Vec<&Value> = copied
        .iter()
        .filter(|e| e["type"] == "agent.reaction")
        .collect();
    assert_eq!(reactions.len(), 1, "{copied:?}");
    let p = &reactions[0]["payload"];
    assert_eq!(
        (&p["seq"], &p["quote"], &p["emoji"], &p["meaning"]),
        (
            &m1_copy["seq"],
            &json!("APPLE"),
            &json!("✅"),
            &json!("Done")
        ),
        "{copied:?}"
    );
    // The copy's `seq` run without a gap.
    let seqs: Vec<i64> = copied.iter().filter_map(|e| e["seq"].as_i64()).collect();
    assert!(seqs.windows(2).all(|w| w[1] == w[0] + 1), "{seqs:?}");
    hub.finish().await;
}
