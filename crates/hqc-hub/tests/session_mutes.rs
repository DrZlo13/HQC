//! Mutes (SPEC §6, §16): a person mutes a session, per user, with `muted_at` in the session
//! object and its summary; `PUT` and `DELETE .../mute` need only read access and are
//! idempotent. A muted session pushes what asks for something, not its replies.

mod common;

use base64::Engine;
use chrono::{DateTime, Utc};
use common::*;
use serde_json::{json, Value};
use std::time::Duration;

const WS_PATH: &str = "/Users/home-mac/work/hqc";

fn approval_payload(request_id: &str, expires_at: &str) -> Value {
    json!({
        "request_id": request_id,
        "tool": "Bash",
        "description": "cargo test",
        "options": [
            {"id": "allow", "label": "Allow once", "canonical": "once"},
            {"id": "deny", "label": "Deny", "canonical": "deny"}
        ],
        "expires_at": expires_at,
    })
}

fn at(v: &Value) -> Option<DateTime<Utc>> {
    v.get("muted_at")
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
            title: Some("Noisy"),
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
async fn a_muted_session_is_the_users_and_reaches_the_summary() {
    let hub = TestHub::start().await;
    let db = &hub.app.db;
    let me = hqc_hub::db::ensure_user(db, &hub.email).await.unwrap();
    let sid = session_of(&hub, me.id, me.personal_project_id.unwrap()).await;
    let before = hub.session(&sid).await;
    assert!(before.get("muted_at").is_none(), "{before}");

    let mut c = FakeClient::connect(&hub).await;
    c.send(json!({"type": "subscribe_summary"})).await;
    c.until("summary").await;

    let (s, v) = hub
        .put(&format!("/api/sessions/{sid}/mute"), json!({}))
        .await;
    assert_eq!(s, 200, "{v}");
    let first = at(&v).expect("muted_at");
    let line = summary_until(&mut c, &sid, |l| l.get("muted_at").is_some()).await;
    assert_eq!(at(&line), Some(first));
    // The session object carries it; the session row is not written, and a mute is no favorite.
    let now = hub.session(&sid).await;
    assert_eq!(at(&now), Some(first));
    assert_eq!(now["updated_at"], before["updated_at"]);
    assert!(now.get("favorite_at").is_none());

    // Idempotent: a second PUT keeps the first time.
    let (s, v) = hub
        .put(&format!("/api/sessions/{sid}/mute"), json!({}))
        .await;
    assert_eq!((s, at(&v)), (200, Some(first)));

    // Another user's session is not found, either way.
    let stranger = hqc_hub::db::ensure_user(db, "stranger-mute@example.com")
        .await
        .unwrap();
    let their_project = hqc_hub::db::create_project(db, stranger.id, "Theirs", "")
        .await
        .unwrap();
    let theirs = session_of(&hub, stranger.id, their_project.id).await;
    let (s, _) = hub
        .put(&format!("/api/sessions/{theirs}/mute"), json!({}))
        .await;
    assert_eq!(s, 404);
    assert_eq!(
        hub.delete(&format!("/api/sessions/{theirs}/mute")).await,
        404
    );

    // Per user: another user's mute of this session is not mine.
    sqlx::query("INSERT INTO session_mutes (user_id, session_id) VALUES ($1, $2::uuid)")
        .bind(stranger.id)
        .bind(&sid)
        .execute(db)
        .await
        .unwrap();
    assert!(hqc_hub::db::is_muted(db, me.id, sid.parse().unwrap())
        .await
        .unwrap());
    assert!(
        !hqc_hub::db::is_muted(db, uuid::Uuid::new_v4(), sid.parse().unwrap())
            .await
            .unwrap()
    );

    // Off, twice; the summary follows.
    assert_eq!(hub.delete(&format!("/api/sessions/{sid}/mute")).await, 204);
    let line = summary_until(&mut c, &sid, |l| l.get("muted_at").is_none()).await;
    assert!(line.get("muted_at").is_none());
    assert!(hub.session(&sid).await.get("muted_at").is_none());
    assert_eq!(hub.delete(&format!("/api/sessions/{sid}/mute")).await, 204);

    // Deleting the session drops its mutes.
    let (s, _) = hub
        .put(&format!("/api/sessions/{sid}/mute"), json!({}))
        .await;
    assert_eq!(s, 200);
    assert_eq!(hub.delete(&format!("/api/sessions/{sid}")).await, 204);
    let left: i64 =
        sqlx::query_scalar("SELECT count(*) FROM session_mutes WHERE session_id = $1::uuid")
            .bind(&sid)
            .fetch_one(db)
            .await
            .unwrap();
    assert_eq!(left, 0);
    hub.finish().await;
}

/// What was sent so far: the types of the Web Pushes (an Apple push is sealed, so only counted).
fn pushed(hub: &TestHub) -> (Vec<String>, usize) {
    let web = hub
        .push
        .sent
        .lock()
        .unwrap()
        .iter()
        .map(|s| s.1["type"].as_str().unwrap_or_default().to_string())
        .collect();
    (web, hub.apns.sent.lock().unwrap().len())
}

#[tokio::test]
async fn a_muted_session_pushes_its_requests_but_not_its_replies() {
    let hub = TestHub::start().await;
    let (s, _) = hub
        .post(
            "/api/push/subscribe",
            json!({"endpoint": "https://fcm.googleapis.com/fcm/send/sub-m", "expirationTime": null,
                   "keys": {"p256dh": "k", "auth": "a"}}),
        )
        .await;
    assert_eq!(s, 201);
    let (s, _) = hub
        .post(
            "/api/push/apns",
            json!({"token": "cd".repeat(32), "sandbox": true,
                   "key": base64::engine::general_purpose::STANDARD.encode([7u8; 32])}),
        )
        .await;
    assert_eq!(s, 201);
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("muted").await;
    ack_start(&mut w, &sid).await;

    // Not muted: the final reply pushes to both.
    w.event(agent_event(
        &sid,
        "agent.message",
        json!({"text": "first", "final": true}),
    ))
    .await;
    let deadline = tokio::time::Instant::now() + WAIT;
    while pushed(&hub).1 < 1 || pushed(&hub).0.is_empty() {
        assert!(tokio::time::Instant::now() < deadline, "no push");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(pushed(&hub), (vec!["agent.message".into()], 1));

    // Muted: the reply stays quiet, the request does not.
    let (s, _) = hub
        .put(&format!("/api/sessions/{sid}/mute"), json!({}))
        .await;
    assert_eq!(s, 200);
    w.event(agent_event(
        &sid,
        "agent.message",
        json!({"text": "second", "final": true}),
    ))
    .await;
    w.event(agent_event(
        &sid,
        "approval.request",
        approval_payload("req-m", "2099-01-01T00:00:00Z"),
    ))
    .await;
    let deadline = tokio::time::Instant::now() + WAIT;
    while pushed(&hub).1 < 2 || pushed(&hub).0.len() < 2 {
        assert!(tokio::time::Instant::now() < deadline, "no request push");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    let kinds = vec!["agent.message".to_string(), "approval.request".to_string()];
    assert_eq!(pushed(&hub), (kinds, 2));

    // Unmuted: replies push again.
    assert_eq!(hub.delete(&format!("/api/sessions/{sid}/mute")).await, 204);
    w.event(agent_event(
        &sid,
        "agent.message",
        json!({"text": "third", "final": true}),
    ))
    .await;
    let deadline = tokio::time::Instant::now() + WAIT;
    while pushed(&hub).1 < 3 || pushed(&hub).0.len() < 3 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "no push after unmute"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    hub.finish().await;
}

/// The session's row, to give the hub's own helpers.
async fn row(hub: &TestHub, sid: &str) -> hqc_hub::db::SessionRow {
    hqc_hub::db::session(&hub.app.db, sid.parse().unwrap())
        .await
        .unwrap()
        .unwrap()
}

/// Subscribes the test user's browser to push.
async fn subscribe_web_push(hub: &TestHub) {
    let (s, _) = hub
        .post(
            "/api/push/subscribe",
            json!({"endpoint": "https://fcm.googleapis.com/fcm/send/sub-m", "expirationTime": null,
                   "keys": {"p256dh": "k", "auth": "a"}}),
        )
        .await;
    assert_eq!(s, 201);
}

/// Waits until Web Push has `n` messages, then a moment more for one that should not come.
async fn web_pushes(hub: &TestHub, n: usize) -> Vec<String> {
    let deadline = tokio::time::Instant::now() + WAIT;
    while pushed(hub).0.len() < n {
        assert!(tokio::time::Instant::now() < deadline, "no push");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    pushed(hub).0
}

#[tokio::test]
async fn a_muted_sessions_system_line_is_quiet_and_its_handover_is_not() {
    let hub = TestHub::start().await;
    subscribe_web_push(&hub).await;
    let me = hqc_hub::db::ensure_user(&hub.app.db, &hub.email)
        .await
        .unwrap();
    let sid = session_of(&hub, me.id, me.personal_project_id.unwrap()).await;
    let (s, _) = hub
        .put(&format!("/api/sessions/{sid}/mute"), json!({}))
        .await;
    assert_eq!(s, 200);
    let s = row(&hub, &sid).await;
    for code in ["input_rejected", "agent_start_failed"] {
        hqc_hub::events::system(&hub.app, &s, code, "It did not go")
            .await
            .unwrap();
    }
    hqc_hub::events::store_hub_event(
        &hub.app,
        &s,
        json!({"kind": "system"}),
        "approval.handover",
        json!({"request_id": "req-h", "why": "declined",
               "approver": {"session_id": uuid::Uuid::new_v4(), "address": "ops/approver"},
               "request": {"tool": "Bash", "description": "ls", "options": []}}),
        None,
        None,
    )
    .await
    .unwrap();
    assert_eq!(web_pushes(&hub, 1).await, ["approval.handover"]);
    hub.finish().await;
}

/// SPEC §16: each of the three kinds of notices the user turns off (`PATCH /api/me`) goes on no
/// channel, the other two and the `system` lines about input that failed still do.
#[tokio::test]
async fn a_kind_of_notice_turned_off_is_not_pushed() {
    let hub = TestHub::start().await;
    subscribe_web_push(&hub).await;
    let key = base64::engine::general_purpose::STANDARD.encode([7u8; 32]);
    let (s, _) = hub
        .post(
            "/api/push/apns",
            json!({"token": "cd".repeat(32), "sandbox": true, "key": key}),
        )
        .await;
    assert_eq!(s, 201);
    let (s, _) = hub
        .post(
            "/api/push/fcm",
            json!({"token": format!("fcm-token:APA91b{}", "x_-".repeat(40)), "key": key}),
        )
        .await;
    assert_eq!(s, 201);
    let me = hqc_hub::db::ensure_user(&hub.app.db, &hub.email)
        .await
        .unwrap();
    let sid = session_of(&hub, me.id, me.personal_project_id.unwrap()).await;
    // A room, for a post in it to push.
    sqlx::query("UPDATE sessions SET room_mode = 'council' WHERE id = $1::uuid")
        .bind(&sid)
        .execute(&hub.app.db)
        .await
        .unwrap();
    let s = row(&hub, &sid).await;

    let fields = ["notify_requests", "notify_questions", "notify_finished"];
    let (_, v) = hub.get("/api/me").await;
    for f in fields {
        assert_eq!(v[f], true, "{f}: {v}");
    }

    let approver = json!({"session_id": uuid::Uuid::new_v4(), "address": "ops/approver"});
    let events = [
        (
            "approval.request",
            approval_payload("req-n", "2099-01-01T00:00:00Z"),
        ),
        (
            "approval.handover",
            json!({"request_id": "req-n", "why": "declined", "approver": approver,
                   "request": {"tool": "Bash", "description": "ls", "options": []}}),
        ),
        (
            "approval.response",
            json!({"request_id": "req-n", "option_id": "deny", "by": "approver",
                   "approver": approver, "stopped": true}),
        ),
        (
            "clarify.request",
            json!({"request_id": "req-q", "questions": [{"id": "q", "text": "Which port?"}],
                   "expires_at": "2099-01-01T00:00:00Z"}),
        ),
        ("agent.message", json!({"text": "Done", "final": true})),
        (
            "peer.message",
            json!({"from_session_id": sid, "text": "Hello", "mode": "send"}),
        ),
        (
            "system",
            json!({"code": "input_rejected", "text": "It did not go"}),
        ),
    ];
    let requests: &[&str] = &["approval.handover", "approval.request", "approval.response"];
    let questions: &[&str] = &["clarify.request"];
    let finished: &[&str] = &["agent.message", "peer.message"];
    let system: &[&str] = &["system"];

    for (off, left) in [
        (fields[0], [questions, finished, system]),
        (fields[1], [requests, finished, system]),
        (fields[2], [requests, questions, system]),
    ] {
        let mut choice = json!({});
        for f in fields {
            choice[f] = json!(f != off);
        }
        let (status, v) = hub.patch("/api/me", choice.clone()).await;
        assert_eq!(status, 200, "{v}");
        let (_, v) = hub.get("/api/me").await;
        for f in fields {
            assert_eq!(v[f], choice[f], "{f}: {v}");
        }
        hub.push.sent.lock().unwrap().clear();
        hub.apns.sent.lock().unwrap().clear();
        hub.fcm.sent.lock().unwrap().clear();

        for (kind, payload) in &events {
            hqc_hub::events::store_hub_event(
                &hub.app,
                &s,
                json!({"kind": "system"}),
                kind,
                payload.clone(),
                None,
                None,
            )
            .await
            .unwrap();
        }
        let mut want = left.concat();
        want.sort_unstable();
        let fcm = || hub.fcm.sent.lock().unwrap().len();
        let deadline = tokio::time::Instant::now() + WAIT;
        while pushed(&hub).0.len() < want.len() || pushed(&hub).1 < want.len() || fcm() < want.len()
        {
            assert!(tokio::time::Instant::now() < deadline, "{off}: no push");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        // A moment more for one that should not come.
        tokio::time::sleep(Duration::from_millis(300)).await;
        let (mut web, apns) = pushed(&hub);
        web.sort_unstable();
        assert_eq!(web, want, "{off}");
        assert_eq!((apns, fcm()), (want.len(), want.len()), "{off}");
    }
    hub.finish().await;
}
