//! Mark as unread (SPEC §6): `PUT /api/sessions/{id}/unread` sets the user's read cursor just
//! before the session's last unread-counting event, which is the one route that moves the
//! cursor back; a later `read_cursor` reads it again.

mod common;

use common::*;
use serde_json::json;

const WS_PATH: &str = "/Users/home-mac/work/hqc";

/// What opening the chat does: the client reports its last `seq` as read.
async fn read(hub: &TestHub, sid: &str, seq: i64) -> (u16, serde_json::Value) {
    hub.put(
        &format!("/api/sessions/{sid}/read_cursor"),
        json!({"last_read_seq": seq}),
    )
    .await
}

#[tokio::test]
async fn the_last_counted_event_is_unread_again_until_it_is_read() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("unread").await;
    ack_start(&mut w, &sid).await;
    let counted = w
        .event(agent_event(
            &sid,
            "agent.message",
            json!({"text": "done", "final": true}),
        ))
        .await["seq"]
        .as_i64()
        .unwrap();
    // An event after it that does not count as unread.
    w.event(agent_event(
        &sid,
        "agent.message",
        json!({"text": "more", "final": false}),
    ))
    .await;
    let last = hub.session(&sid).await["last_seq"].as_i64().unwrap();
    assert!(last > counted);
    let (s, _) = read(&hub, &sid, last).await;
    assert_eq!(s, 200);
    assert_eq!(hub.session(&sid).await["unread"], 0);

    let (s, v) = hub
        .put(&format!("/api/sessions/{sid}/unread"), json!({}))
        .await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["last_read_seq"].as_i64(), Some(counted - 1));
    assert_eq!(v["unread"], 1);
    let now = hub.session(&sid).await;
    assert_eq!(
        (now["unread"].as_i64(), now["last_read_seq"].as_i64()),
        (Some(1), Some(counted - 1))
    );

    // Repeated: the same place. Reading again clears it, as opening the chat does.
    let (s, v) = hub
        .put(&format!("/api/sessions/{sid}/unread"), json!({}))
        .await;
    assert_eq!((s, v["last_read_seq"].as_i64()), (200, Some(counted - 1)));
    let (s, v) = read(&hub, &sid, last).await;
    assert_eq!((s, v["last_read_seq"].as_i64()), (200, Some(last)));
    assert_eq!(hub.session(&sid).await["unread"], 0);
    hub.finish().await;
}

#[tokio::test]
async fn nothing_counted_is_nothing_to_mark() {
    let hub = TestHub::start().await;
    let db = &hub.app.db;
    let me = hqc_hub::db::ensure_user(db, &hub.email).await.unwrap();
    let sid = hqc_hub::db::create_session(
        db,
        hqc_hub::db::NewSession {
            project_id: me.personal_project_id.unwrap(),
            owner_id: me.id,
            workspace_id: None,
            worker_id: None,
            cwd: ".",
            title: Some("Silent"),
            model: None,
            auto_approve: false,
            permission_mode: None,
        },
    )
    .await
    .unwrap()
    .to_string();
    assert_eq!(hub.session(&sid).await["unread"], 0);
    let (s, v) = hub
        .put(&format!("/api/sessions/{sid}/unread"), json!({}))
        .await;
    assert_eq!(
        (s, v["error"].as_str()),
        (409, Some("nothing_unread")),
        "{v}"
    );
    let cursors: i64 =
        sqlx::query_scalar("SELECT count(*) FROM read_cursors WHERE session_id = $1::uuid")
            .bind(&sid)
            .fetch_one(db)
            .await
            .unwrap();
    assert_eq!(cursors, 0, "nothing is written");
    // Another user's session is not found.
    let stranger = hqc_hub::db::ensure_user(db, "stranger-unread@example.com")
        .await
        .unwrap();
    let theirs = hqc_hub::db::create_project(db, stranger.id, "Theirs", "")
        .await
        .unwrap();
    let other = hqc_hub::db::create_session(
        db,
        hqc_hub::db::NewSession {
            project_id: theirs.id,
            owner_id: stranger.id,
            workspace_id: None,
            worker_id: None,
            cwd: ".",
            title: Some("Theirs"),
            model: None,
            auto_approve: false,
            permission_mode: None,
        },
    )
    .await
    .unwrap();
    let (s, _) = hub
        .put(&format!("/api/sessions/{other}/unread"), json!({}))
        .await;
    assert_eq!(s, 404);
    hub.finish().await;
}

#[tokio::test]
async fn a_cursor_already_behind_stays_where_it_is() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("behind").await;
    ack_start(&mut w, &sid).await;
    for text in ["one", "two", "three"] {
        w.event(agent_event(
            &sid,
            "agent.message",
            json!({"text": text, "final": true}),
        ))
        .await;
    }
    // The cursor behind the last counted event less one: before the second reply.
    let last = hub.session(&sid).await["last_seq"].as_i64().unwrap();
    sqlx::query(
        "INSERT INTO read_cursors (user_id, session_id, last_read_seq)
         SELECT owner_id, id, 1 FROM sessions WHERE id = $1::uuid
         ON CONFLICT (user_id, session_id) DO UPDATE SET last_read_seq = 1",
    )
    .bind(&sid)
    .execute(&hub.app.db)
    .await
    .unwrap();
    let before = hub.session(&sid).await;
    assert_eq!(before["last_read_seq"], 1);
    let unread = before["unread"].as_i64().unwrap();
    assert!(unread >= 2 && last > 2, "{before}");
    let (s, v) = hub
        .put(&format!("/api/sessions/{sid}/unread"), json!({}))
        .await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(
        v["last_read_seq"], 1,
        "the cursor does not move forward: {v}"
    );
    assert_eq!(v["unread"].as_i64(), Some(unread));
    let now = hub.session(&sid).await;
    assert_eq!(
        (now["last_read_seq"].as_i64(), now["unread"].as_i64()),
        (Some(1), Some(unread))
    );
    hub.finish().await;
}

#[tokio::test]
async fn a_session_never_read_keeps_all_its_unread_events() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("never read").await;
    ack_start(&mut w, &sid).await;
    for text in ["one", "two"] {
        w.event(agent_event(
            &sid,
            "agent.message",
            json!({"text": text, "final": true}),
        ))
        .await;
    }
    // A session the user never opened has no cursor row: its cursor is 0.
    sqlx::query("DELETE FROM read_cursors WHERE session_id = $1::uuid")
        .bind(&sid)
        .execute(&hub.app.db)
        .await
        .unwrap();
    let before = hub.session(&sid).await;
    assert_eq!(before["last_read_seq"], 0, "{before}");
    let unread = before["unread"].as_i64().unwrap();
    assert!(unread >= 2, "{before}");
    let (s, v) = hub
        .put(&format!("/api/sessions/{sid}/unread"), json!({}))
        .await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(
        (v["last_read_seq"].as_i64(), v["unread"].as_i64()),
        (Some(0), Some(unread)),
        "no unread event is marked read: {v}"
    );
    let now = hub.session(&sid).await;
    assert_eq!(
        (now["last_read_seq"].as_i64(), now["unread"].as_i64()),
        (Some(0), Some(unread))
    );
    hub.finish().await;
}

#[tokio::test]
async fn the_users_clients_get_the_unread_count_in_a_summary() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("summary").await;
    ack_start(&mut w, &sid).await;
    let last = hub.session(&sid).await["last_seq"].as_i64().unwrap();
    let (s, _) = hub
        .put(
            &format!("/api/sessions/{sid}/read_cursor"),
            json!({"last_read_seq": last}),
        )
        .await;
    assert_eq!(s, 200);
    assert_eq!(hub.session(&sid).await["unread"], 0);

    let mut c = FakeClient::connect(&hub).await;
    c.send(json!({"type": "subscribe_summary"})).await;
    c.until("summary").await;
    let (s, _) = hub
        .put(&format!("/api/sessions/{sid}/unread"), json!({}))
        .await;
    assert_eq!(s, 200);
    loop {
        let u = c.until("session.summary").await;
        if u["session"]["session_id"] == sid.as_str() && u["session"]["unread"] == 1 {
            break;
        }
    }
    hub.finish().await;
}
