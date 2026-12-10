//! Visits (SPEC §6): the time a user last opened a session's chat or sent it a message, per
//! user, with `visited_at` in the session object and its summary. `PUT .../visit` needs only
//! read access and moves the time on every call; the input route moves it too. An agent's
//! events and the other users' visits do not.

mod common;

use chrono::{DateTime, Utc};
use common::*;
use serde_json::{json, Value};

const WS_PATH: &str = "/Users/home-mac/work/hqc";

fn at(v: &Value) -> Option<DateTime<Utc>> {
    v.get("visited_at")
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
            title: Some("Visited"),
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
async fn a_visit_is_the_users_and_reaches_the_session_and_its_summary() {
    let hub = TestHub::start().await;
    let db = &hub.app.db;
    let me = hqc_hub::db::ensure_user(db, &hub.email).await.unwrap();
    let project = me.personal_project_id.unwrap();
    let sid = session_of(&hub, me.id, project).await;
    let other = session_of(&hub, me.id, project).await;
    let before = hub.session(&sid).await;
    assert!(before.get("visited_at").is_none(), "{before}");

    // Another user's visit, earlier than mine: it must not show up as mine.
    let stranger = hqc_hub::db::ensure_user(db, "stranger-visit@example.com")
        .await
        .unwrap();
    hqc_hub::db::set_visit(db, stranger.id, sid.parse().unwrap())
        .await
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;

    let mut c = FakeClient::connect(&hub).await;
    c.send(json!({"type": "subscribe_summary"})).await;
    c.until("summary").await;

    let (s, v) = hub
        .put(&format!("/api/sessions/{sid}/visit"), json!({}))
        .await;
    assert_eq!(s, 200, "{v}");
    let first = at(&v).expect("visited_at");
    let line = summary_until(&mut c, &sid, |l| l.get("visited_at").is_some()).await;
    assert_eq!(at(&line), Some(first));
    // The session object carries it; the session row is not written.
    let now = hub.session(&sid).await;
    assert_eq!(at(&now), Some(first));
    assert_eq!(now["updated_at"], before["updated_at"]);
    // Another session of the user is not touched.
    assert!(hub.session(&other).await.get("visited_at").is_none());

    // Every visit moves the time, unlike a mark.
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    let (s, v) = hub
        .put(&format!("/api/sessions/{sid}/visit"), json!({}))
        .await;
    assert_eq!(s, 200);
    assert!(at(&v).unwrap() > first, "{v}");

    // Per user: another user's visit of this session is not mine, and mine is not theirs.
    let their_project = hqc_hub::db::create_project(db, stranger.id, "Theirs", "")
        .await
        .unwrap();
    let theirs = session_of(&hub, stranger.id, their_project.id).await;
    let (s, _) = hub
        .put(&format!("/api/sessions/{theirs}/visit"), json!({}))
        .await;
    assert_eq!(s, 404);
    let mine = at(&hub.session(&sid).await).unwrap();
    hqc_hub::db::set_visit(db, stranger.id, sid.parse().unwrap())
        .await
        .unwrap();
    assert_eq!(at(&hub.session(&sid).await), Some(mine));

    // Deleting the session drops its visits.
    assert_eq!(hub.delete(&format!("/api/sessions/{sid}")).await, 204);
    let left: i64 =
        sqlx::query_scalar("SELECT count(*) FROM session_visits WHERE session_id = $1::uuid")
            .bind(&sid)
            .fetch_one(db)
            .await
            .unwrap();
    assert_eq!(left, 0);
    hub.finish().await;
}

#[tokio::test]
async fn a_message_of_the_user_is_a_visit_and_an_event_of_the_agent_is_not() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("visits").await;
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
    // The summary the stored message brings has the time already.
    let line = summary_until(&mut c, &sid, |l| l["last_seq"].as_i64() >= Some(1)).await;
    let first = at(&line).expect("a message is a visit");
    assert_eq!(at(&hub.session(&sid).await), Some(first));
    assert!(hub.session(&other).await.get("visited_at").is_none());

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

    // An event of the agent moves `updated_at`, not the visit.
    let updated = hub.session(&sid).await["updated_at"].clone();
    w.event(agent_event(
        &sid,
        "agent.message",
        json!({"text": "done", "final": true}),
    ))
    .await;
    let line = summary_until(&mut c, &sid, |l| l["updated_at"] != updated).await;
    assert_eq!(at(&line), Some(second));
    assert_eq!(at(&hub.session(&sid).await), Some(second));
    hub.finish().await;
}
