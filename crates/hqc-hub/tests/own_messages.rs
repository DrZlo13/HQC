//! `GET /api/sessions/{id}/own_messages` (SPEC §6, 0.389): what the owner wrote in a session,
//! without the rest of its history.

mod common;

use common::*;
use hqc_hub::db::{self, Inserted, NewEvent};
use serde_json::{json, Value};
use uuid::Uuid;

/// A session of `owner` in `project` with no workspace and no worker: nothing but the test
/// writes its events.
async fn session_of(hub: &TestHub, owner: Uuid, project: Uuid) -> Uuid {
    db::create_session(
        &hub.app.db,
        db::NewSession {
            project_id: project,
            owner_id: owner,
            workspace_id: None,
            worker_id: None,
            cwd: ".",
            title: Some("Long one"),
            model: None,
            auto_approve: false,
            permission_mode: None,
        },
    )
    .await
    .unwrap()
}

/// Stores an event of session `sid` and returns its `seq`.
async fn store(
    hub: &TestHub,
    sid: Uuid,
    author: &str,
    kind: &str,
    payload: Value,
    chain: Option<Value>,
    delivery: Option<&str>,
) -> i64 {
    let e = NewEvent {
        event_id: Uuid::now_v7(),
        session_id: sid,
        ts: chrono::Utc::now(),
        author: json!({"kind": author, "id": Uuid::nil()}),
        kind: kind.into(),
        payload,
        chain,
        client_op_id: None,
        delivery: delivery.map(str::to_owned),
        delivered_at: None,
    };
    match db::insert_event(&hub.app.db, &e).await.unwrap() {
        Inserted::New(row) => row.seq,
        other => panic!("{other:?}"),
    }
}

/// A `user.message` in the owner's name, as the hub stores it.
async fn message(hub: &TestHub, sid: Uuid, payload: Value) -> i64 {
    store(
        hub,
        sid,
        "user",
        "user.message",
        payload,
        None,
        Some("delivered"),
    )
    .await
}

async fn own(hub: &TestHub, sid: Uuid, query: &str) -> Vec<Value> {
    let (s, v) = hub
        .get(&format!("/api/sessions/{sid}/own_messages{query}"))
        .await;
    assert_eq!(s, 200, "{v}");
    v["messages"].as_array().unwrap().clone()
}

fn seqs(messages: &[Value]) -> Vec<i64> {
    messages
        .iter()
        .map(|m| m["seq"].as_i64().unwrap())
        .collect()
}

#[tokio::test]
async fn only_what_the_owner_wrote_is_listed() {
    let hub = TestHub::start().await;
    let me = db::ensure_user(&hub.app.db, &hub.email).await.unwrap();
    let sid = session_of(&hub, me.id, me.personal_project_id.unwrap()).await;
    let id = Uuid::now_v7();

    let typed = message(&hub, sid, json!({"text": "Run the tests", "human": true})).await;
    // Typed in VS Code, or before the hub marked what is typed `human`.
    let unmarked = message(&hub, sid, json!({"text": "Fix the parser"})).await;
    // The owner's own words, whatever they start with.
    let quoted = message(
        &hub,
        sid,
        json!({"text": "[hqc] what is this?", "human": true}),
    )
    .await;
    // A room's messages have no `delivery`.
    let room = store(
        &hub,
        sid,
        "user",
        "user.message",
        json!({"text": "Both of you: go on", "human": true}),
        None,
        None,
    )
    .await;

    // The agent's, another session's, a room's.
    let text = json!({"text": "Done", "final": true});
    store(&hub, sid, "agent", "agent.message", text, None, None).await;
    let peer =
        json!({"text": "From a session", "mode": "send", "from": "p/a", "from_session_id": id});
    store(
        &hub,
        sid,
        "agent",
        "peer.message",
        peer,
        None,
        Some("delivered"),
    )
    .await;
    // In the owner's name, not the owner's words: a reaction, a schedule's run, a trigger's, the
    // hub's notes, a move an agent asked for (its chain, from before `moved`; `moved`).
    for p in [
        json!({"text": "> Done\n\n👍", "human": true,
               "reaction": {"emoji": "👍", "seq": 5, "quote": "Done", "at": 0, "len": 4}}),
        json!({"text": "Morning report", "schedule_id": id}),
        json!({"text": "Check the queue", "trigger_id": id}),
        json!({"text": "[hqc] You were paused", "resume": true}),
        json!({"text": "You moved to /w, project p; continue the task.", "moved": {"wake": true}}),
        // Only files: nothing to read in a map of texts.
        json!({"text": "", "artifact_ids": [id], "human": true}),
    ] {
        message(&hub, sid, p).await;
    }
    let chain = json!({"chain_id": id, "depth": 1, "hops": 1});
    let moved = json!({"text": "You moved to /w, project p; continue the task."});
    store(
        &hub,
        sid,
        "user",
        "user.message",
        moved,
        Some(chain),
        Some("delivered"),
    )
    .await;
    // Taken back.
    let back = json!({"text": "Never mind", "human": true});
    store(
        &hub,
        sid,
        "user",
        "user.message",
        back,
        None,
        Some("withdrawn"),
    )
    .await;

    let all = own(&hub, sid, "").await;
    assert_eq!(seqs(&all), [typed, unmarked, quoted, room], "{all:?}");
    assert_eq!(all[0]["text"], "Run the tests");
    assert!(all[0]["ts"].is_string());
    assert!(all[0].get("cut").is_none());

    // Only what came after the ones a client has.
    let later = own(&hub, sid, &format!("?after_seq={unmarked}")).await;
    assert_eq!(seqs(&later), [quoted, room]);
    hub.finish().await;
}

/// A long text comes cut, in characters; the event at its `seq` has all of it.
#[tokio::test]
async fn a_long_text_is_cut_and_its_event_has_it_whole() {
    let hub = TestHub::start().await;
    let me = db::ensure_user(&hub.app.db, &hub.email).await.unwrap();
    let sid = session_of(&hub, me.id, me.personal_project_id.unwrap()).await;
    let max = hqc_proto::api::OWN_MESSAGE_CHARS as usize;
    let fits = "я".repeat(max);
    let long = format!("{fits}й");
    message(&hub, sid, json!({"text": fits, "human": true})).await;
    let seq = message(&hub, sid, json!({"text": long, "human": true})).await;

    let all = own(&hub, sid, "").await;
    assert_eq!(all[0]["text"], json!(fits));
    assert!(all[0].get("cut").is_none());
    assert_eq!(
        (&all[1]["text"], &all[1]["cut"]),
        (&json!(fits), &json!(true))
    );

    let path = format!("/api/sessions/{sid}/events?after_seq={}&limit=1", seq - 1);
    let (s, v) = hub.get(&path).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["events"][0]["payload"]["text"], json!(long));
    hub.finish().await;
}

#[tokio::test]
async fn another_users_session_is_not_found() {
    let hub = TestHub::start().await;
    let other = db::ensure_user(&hub.app.db, "stranger-own@example.com")
        .await
        .unwrap();
    let sid = session_of(&hub, other.id, other.personal_project_id.unwrap()).await;
    message(&hub, sid, json!({"text": "Private", "human": true})).await;
    for id in [sid, Uuid::now_v7()] {
        let (s, v) = hub.get(&format!("/api/sessions/{id}/own_messages")).await;
        assert_eq!(s, 404, "{v}");
    }
    hub.finish().await;
}

/// The query can use the partial index of migration `0086`: with sequential scans off, and the
/// index of every event of a session dropped for the check, the plan names it.
#[tokio::test]
async fn the_query_uses_its_index() {
    let hub = TestHub::start().await;
    let mut tx = hub.app.db.begin().await.unwrap();
    for q in [
        "SET LOCAL enable_seqscan = off",
        "ALTER TABLE events DROP CONSTRAINT events_session_id_seq_key",
    ] {
        sqlx::query(q).execute(&mut *tx).await.unwrap();
    }
    let plan: Vec<String> = sqlx::query_scalar(&format!("EXPLAIN {}", db::OWN_MESSAGES))
        .bind(Uuid::now_v7())
        .bind(0_i64)
        .bind(hqc_proto::api::OWN_MESSAGE_CHARS)
        .fetch_all(&mut *tx)
        .await
        .unwrap();
    let plan = plan.join("\n");
    assert!(plan.contains("events_user_messages"), "{plan}");
}
