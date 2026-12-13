//! Input times (SPEC §6): the time a user last sent a session a message through the input route,
//! per user, as `input_at` in the session object and its summary. Opening the chat, an agent's
//! events and the other users' inputs do not move it.

mod common;

use chrono::{DateTime, Utc};
use common::*;
use serde_json::{json, Value};

const WS_PATH: &str = "/Users/home-mac/work/hqc";

fn at(v: &Value) -> Option<DateTime<Utc>> {
    v.get("input_at")
        .and_then(Value::as_str)
        .map(|s| s.parse().unwrap())
}

/// A session of `owner` in `project` with no workspace and no worker: nothing but the test
/// writes its row.
async fn session_of(hub: &TestHub, owner: uuid::Uuid, project: uuid::Uuid) -> String {
    hqc_hub::db::create_session(
        &hub.app.db,
        hqc_hub::db::NewSession {
            project_id: project,
            owner_id: owner,
            workspace_id: None,
            worker_id: None,
            cwd: ".",
            title: Some("Written to"),
            model: None,
            auto_approve: false,
            permission_mode: None,
        },
    )
    .await
    .unwrap()
    .to_string()
}

async fn summary_until(c: &mut FakeClient, sid: &str, f: impl Fn(&Value) -> bool) -> Value {
    loop {
        let u = c.until("session.summary").await;
        if u["session"]["session_id"] == sid && f(&u["session"]) {
            return u["session"].clone();
        }
    }
}

#[tokio::test]
async fn an_input_time_is_the_users_and_opening_the_chat_does_not_move_it() {
    let hub = TestHub::start().await;
    let db = &hub.app.db;
    let me = hqc_hub::db::ensure_user(db, &hub.email).await.unwrap();
    let project = me.personal_project_id.unwrap();
    let sid = session_of(&hub, me.id, project).await;
    let other = session_of(&hub, me.id, project).await;
    assert!(hub.session(&sid).await.get("input_at").is_none());

    // Another user's input to this session is not mine.
    let stranger = hqc_hub::db::ensure_user(db, "stranger-input@example.com")
        .await
        .unwrap();
    hqc_hub::db::note_input(db, stranger.id, sid.parse().unwrap())
        .await
        .unwrap();
    assert!(hub.session(&sid).await.get("input_at").is_none());

    // What a client does when it opens the chat: it reads the session and its events and moves
    // the read cursor. None of it is an input.
    let (s, _) = hub.get(&format!("/api/sessions/{sid}/events")).await;
    assert_eq!(s, 200);
    let (s, v) = hub
        .put(
            &format!("/api/sessions/{sid}/read_cursor"),
            json!({"last_read_seq": 0}),
        )
        .await;
    assert_eq!(s, 200, "{v}");
    assert!(hub.session(&sid).await.get("input_at").is_none());

    // Mine is in the session object and its summary; another session of mine is not touched.
    let mut c = FakeClient::connect(&hub).await;
    c.send(json!({"type": "subscribe_summary"})).await;
    c.until("summary").await;
    let mine = hqc_hub::db::note_input(db, me.id, sid.parse().unwrap())
        .await
        .unwrap();
    hub.app.session_changed(sid.parse().unwrap());
    let line = summary_until(&mut c, &sid, |l| l.get("input_at").is_some()).await;
    assert_eq!(at(&line), Some(mine));
    assert_eq!(at(&hub.session(&sid).await), Some(mine));
    assert!(hub.session(&other).await.get("input_at").is_none());
    // A later input of the other user leaves mine.
    hqc_hub::db::note_input(db, stranger.id, sid.parse().unwrap())
        .await
        .unwrap();
    assert_eq!(at(&hub.session(&sid).await), Some(mine));

    // Deleting the session drops its input times.
    assert_eq!(hub.delete(&format!("/api/sessions/{sid}")).await, 204);
    let left: i64 =
        sqlx::query_scalar("SELECT count(*) FROM session_inputs WHERE session_id = $1::uuid")
            .bind(&sid)
            .fetch_one(db)
            .await
            .unwrap();
    assert_eq!(left, 0);
    hub.finish().await;
}

#[tokio::test]
async fn a_message_of_the_user_moves_its_input_time_and_an_event_of_the_agent_does_not() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("inputs").await;
    ack_start(&mut w, &sid).await;
    // A session of the same user that no worker holds: it takes no `session.start`.
    let me = hqc_hub::db::ensure_user(&hub.app.db, &hub.email)
        .await
        .unwrap();
    let other = session_of(&hub, me.id, me.personal_project_id.unwrap()).await;

    let mut c = FakeClient::connect(&hub).await;
    c.send(json!({"type": "subscribe_summary"})).await;
    c.until("summary").await;

    let (s, v) = hub
        .post(
            &format!("/api/sessions/{sid}/input"),
            json!({"text": "hello"}),
        )
        .await;
    assert_eq!(s, 201, "{v}");
    let seq = v["event"]["seq"].as_i64();
    assert!(seq.is_some(), "{v}");
    // The summary the stored message brings has the time already. Seq 1 is the session's
    // `session_created`: a summary built before the message carries it too.
    let line = summary_until(&mut c, &sid, |l| l["last_seq"].as_i64() >= seq).await;
    let first = at(&line).expect("a message sets the input time");
    assert_eq!(at(&hub.session(&sid).await), Some(first));
    assert!(hub.session(&other).await.get("input_at").is_none());

    // A later message moves it; a repeat of the same operation id is no new message.
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    let (s, _) = hub
        .post(
            &format!("/api/sessions/{sid}/input"),
            json!({"text": "again", "client_op_id": "op-1"}),
        )
        .await;
    assert_eq!(s, 201);
    let second = at(&hub.session(&sid).await).unwrap();
    assert!(second > first);
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    let (s, _) = hub
        .post(
            &format!("/api/sessions/{sid}/input"),
            json!({"text": "again", "client_op_id": "op-1"}),
        )
        .await;
    assert_eq!(s, 200);
    assert_eq!(at(&hub.session(&sid).await), Some(second));

    // The worker was handed the messages; an agent event is answered with an ack only after
    // they are read.
    while w
        .recv_within(std::time::Duration::from_millis(300))
        .await
        .is_some()
    {}

    // An event of the agent moves `updated_at`, not the input time. Summaries built before the
    // second message may still wait in the socket with the first time, so the one awaited is the
    // first that carries the agent's event.
    let before = hub.session(&sid).await;
    let last_seq = before["last_seq"].as_i64().unwrap();
    w.event(agent_event(
        &sid,
        "agent.message",
        json!({"text": "done", "final": true}),
    ))
    .await;
    let line = summary_until(&mut c, &sid, |l| l["last_seq"].as_i64() > Some(last_seq)).await;
    assert_ne!(line["updated_at"], before["updated_at"], "{line}");
    assert_eq!(at(&line), Some(second), "{line}");
    assert_eq!(at(&hub.session(&sid).await), Some(second));
    hub.finish().await;
}

/// A session made for the user counts as an input of theirs, however it is made: in the client,
/// a room, a fork, an agent's `hqc_spawn`. The session object a creation answers and the
/// summary of its first event carry the time.
#[tokio::test]
async fn a_new_session_has_the_input_time_of_its_making() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let pid = hub.personal_project().await;
    let mut c = FakeClient::connect(&hub).await;
    c.send(json!({"type": "subscribe_summary"})).await;
    c.until("summary").await;

    // Made in the client.
    let (s, v) = hub
        .post(
            &format!("/api/projects/{pid}/sessions"),
            json!({"title": "Made"}),
        )
        .await;
    assert_eq!(s, 201, "{v}");
    let made = v["id"].as_str().unwrap().to_string();
    let at_made = at(&v).expect("a new session has the input time");
    // No notice of the session comes before its `session_created`: the first summary is its.
    let line = summary_until(&mut c, &made, |_| true).await;
    assert_eq!(at(&line), Some(at_made), "{line}");
    let start = ack_start(&mut w, &made).await;
    let token = start["payload"]["session_token"].as_str().unwrap();

    // Spawned by its agent.
    let id = w
        .send(
            "mcp.call",
            json!({"request_id": "spawn-1", "session_token": token, "tool": "hqc_spawn",
                   "args": {"project": "personal", "prompt": "Count the files."}}),
        )
        .await;
    let r = loop {
        let f = w.recv().await;
        if f["type"] == "mcp.result" && f["id"] == id.as_str() {
            break f["payload"].clone();
        }
    };
    assert!(r.get("error").is_none(), "{r}");
    let address = r["result"]["address"].as_str().expect("spawned");
    let slug = address.rsplit('/').next().unwrap();
    let spawned: uuid::Uuid = sqlx::query_scalar("SELECT id FROM sessions WHERE slug = $1")
        .bind(slug)
        .fetch_one(&hub.app.db)
        .await
        .unwrap();
    let at_spawned = at(&hub.session(&spawned.to_string()).await).expect("a spawned one has it");
    assert!(at_spawned > at_made);

    // A room, and a fork before the user's message.
    let (s, room) = hub
        .post(
            &format!("/api/projects/{pid}/rooms"),
            json!({"mode": "conversation", "agents": [{"model": "opus"}, {"model": "sonnet"}]}),
        )
        .await;
    assert_eq!(s, 201, "{room}");
    assert!(at(&room).is_some(), "{room}");
    let (s, list) = hub.get(&format!("/api/projects/{pid}/sessions")).await;
    assert_eq!(s, 200, "{list}");
    let agents: Vec<&Value> = list["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|x| x["room_id"] == room["id"])
        .collect();
    assert_eq!(agents.len(), 2, "{list}");
    for a in agents {
        assert!(
            at(a).is_some(),
            "an agent's session of the room has it: {a}"
        );
    }
    let (s, m) = hub
        .post(
            &format!("/api/sessions/{made}/input"),
            json!({"text": "hello"}),
        )
        .await;
    assert_eq!(s, 201, "{m}");
    let (s, f) = hub
        .post(
            &format!("/api/sessions/{made}/fork"),
            json!({"event_id": m["event"]["event_id"]}),
        )
        .await;
    assert_eq!(s, 201, "{f}");
    let at_fork = at(&f).expect("a fork has it");
    assert!(at_fork > at(&hub.session(&made).await).unwrap());
    hub.finish().await;
}

/// Migration 0079 starts each row at the user's last message the input route stored: not a
/// message of the hub or a schedule written for the user (no `human`), not an agent's event, not
/// a fork's copy of the source's messages (`origin_id`), not one of a user who is gone.
#[tokio::test]
async fn the_migration_starts_at_the_users_last_message_of_the_input_route() {
    const SEED: &str = r#"
        INSERT INTO users (id, email, display_name) VALUES
            ('0199f3a2-7c10-7000-8000-0000000000aa', '{email}', 'me');
        INSERT INTO projects (id, owner_id, name, slug, is_personal) VALUES
            ('0199f3a2-7c10-7000-8000-0000000000d1', '0199f3a2-7c10-7000-8000-0000000000aa',
             'Personal', 'personal', true);
        UPDATE users SET personal_project_id = '0199f3a2-7c10-7000-8000-0000000000d1';
        INSERT INTO sessions (id, project_id, owner_id, title, slug, last_seq) VALUES
            ('0199f3a2-7c10-7000-8000-000000000001', '0199f3a2-7c10-7000-8000-0000000000d1',
             '0199f3a2-7c10-7000-8000-0000000000aa', 'Written to', 'written-to', 5),
            ('0199f3a2-7c10-7000-8000-000000000002', '0199f3a2-7c10-7000-8000-0000000000d1',
             '0199f3a2-7c10-7000-8000-0000000000aa', 'A fork', 'a-fork', 1),
            ('0199f3a2-7c10-7000-8000-000000000003', '0199f3a2-7c10-7000-8000-0000000000d1',
             '0199f3a2-7c10-7000-8000-0000000000aa', 'Scheduled', 'scheduled', 1);
        INSERT INTO events (event_id, session_id, seq, ts, author, type, payload, origin_id) VALUES
            ('0199f3a2-7c10-7000-8000-000000000101', '0199f3a2-7c10-7000-8000-000000000001',
             1, '2026-10-01T10:00:00Z', '{"kind":"user","id":"0199f3a2-7c10-7000-8000-0000000000aa"}',
             'user.message', '{"text":"first","artifact_ids":[],"human":true}', NULL),
            ('0199f3a2-7c10-7000-8000-000000000102', '0199f3a2-7c10-7000-8000-000000000001',
             2, '2026-10-01T11:00:00Z', '{"kind":"user","id":"0199f3a2-7c10-7000-8000-0000000000aa"}',
             'user.message', '{"text":"second","artifact_ids":[],"human":true}', NULL),
            ('0199f3a2-7c10-7000-8000-000000000103', '0199f3a2-7c10-7000-8000-000000000001',
             3, '2026-10-01T12:00:00Z', '{"kind":"agent"}',
             'agent.message', '{"text":"done","final":true}', NULL),
            ('0199f3a2-7c10-7000-8000-000000000104', '0199f3a2-7c10-7000-8000-000000000001',
             4, '2026-10-01T13:00:00Z', '{"kind":"user","id":"0199f3a2-7c10-7000-8000-0000000000aa"}',
             'user.message', '{"text":"a note of the hub","artifact_ids":[]}', NULL),
            ('0199f3a2-7c10-7000-8000-000000000105', '0199f3a2-7c10-7000-8000-000000000001',
             5, '2026-10-01T14:00:00Z', '{"kind":"user","id":"0199f3a2-7c10-7000-8000-0000000000ff"}',
             'user.message', '{"text":"of a user who is gone","artifact_ids":[],"human":true}', NULL),
            ('0199f3a2-7c10-7000-8000-000000000201', '0199f3a2-7c10-7000-8000-000000000002',
             1, '2026-10-01T15:00:00Z', '{"kind":"user","id":"0199f3a2-7c10-7000-8000-0000000000aa"}',
             'user.message', '{"text":"copied","artifact_ids":[],"human":true}',
             '0199f3a2-7c10-7000-8000-000000000102'),
            ('0199f3a2-7c10-7000-8000-000000000301', '0199f3a2-7c10-7000-8000-000000000003',
             1, '2026-10-01T16:00:00Z', '{"kind":"user","id":"0199f3a2-7c10-7000-8000-0000000000aa"}',
             'user.message', '{"text":"a schedule fired","artifact_ids":[]}', NULL);
    "#;
    let hub = TestHub::start_upgrading(79, SEED).await;
    let rows: Vec<(uuid::Uuid, uuid::Uuid, DateTime<Utc>)> =
        sqlx::query_as("SELECT user_id, session_id, at FROM session_inputs")
            .fetch_all(&hub.app.db)
            .await
            .unwrap();
    assert_eq!(
        rows,
        vec![(
            "0199f3a2-7c10-7000-8000-0000000000aa".parse().unwrap(),
            "0199f3a2-7c10-7000-8000-000000000001".parse().unwrap(),
            "2026-10-01T11:00:00Z".parse().unwrap(),
        )]
    );
    hub.finish().await;
}
