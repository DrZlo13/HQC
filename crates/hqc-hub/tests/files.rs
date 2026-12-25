//! SPEC 0.391 (§15 "Files"): `GET /api/files`, the files of the owner's sessions newest first,
//! by name and caption, type, time, project and session; a background task's output, a message
//! taken back, a room's input and another user's files left out.

mod common;

use chrono::{DateTime, TimeDelta, Utc};
use common::*;
use hqc_hub::db::{self, Inserted, NewEvent};
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

fn t(minutes: i64) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339("2026-10-20T10:00:00Z")
        .unwrap()
        .to_utc()
        + TimeDelta::minutes(minutes)
}

async fn session(db: &PgPool, owner: Uuid, project: Uuid, slug: &str) -> Uuid {
    let id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO sessions (id, project_id, owner_id, title, slug, created_at)
         VALUES ($1, $2, $3, $4, $4, $5)",
    )
    .bind(id)
    .bind(project)
    .bind(owner)
    .bind(slug)
    .bind(t(0))
    .execute(db)
    .await
    .unwrap();
    id
}

async fn event(
    db: &PgPool,
    session: Uuid,
    author: &str,
    ty: &str,
    payload: Value,
    ts: DateTime<Utc>,
) -> i64 {
    let e = NewEvent {
        event_id: Uuid::now_v7(),
        session_id: session,
        ts,
        author: json!({"kind": author, "id": Uuid::now_v7()}),
        kind: ty.into(),
        payload,
        chain: None,
        client_op_id: None,
        delivery: None,
        delivered_at: None,
    };
    match db::insert_event(db, &e).await.unwrap() {
        Inserted::New(r) => r.seq,
        other => panic!("{other:?}"),
    }
}

async fn upload(hub: &TestHub, name: &str, mime: &str, kind: Option<&str>) -> String {
    let (s, a) = hub
        .upload(name, mime, format!("bytes of {name}").into_bytes(), kind)
        .await;
    assert!(s == 201 || s == 200, "{a}");
    a["id"].as_str().unwrap().to_string()
}

async fn files(hub: &TestHub, query: &str) -> Value {
    let (s, v) = hub.get(&format!("/api/files?{query}")).await;
    assert_eq!(s, 200, "{query}: {v}");
    v
}

/// `name@seq` of each hit, in order.
fn names(v: &Value) -> Vec<String> {
    v["results"]
        .as_array()
        .unwrap_or_else(|| panic!("{v}"))
        .iter()
        .map(|h| format!("{}@{}", h["name"].as_str().unwrap(), h["seq"]))
        .collect()
}

#[tokio::test]
async fn files_of_the_owner_newest_first_by_name_caption_type_and_time() {
    let hub = TestHub::start().await;
    let db = hub.app.db.clone();
    let (_, me) = hub.get("/api/me").await;
    let owner: Uuid = me["id"].as_str().unwrap().parse().unwrap();
    let personal: Uuid = me["personal_project_id"].as_str().unwrap().parse().unwrap();
    let work = Uuid::now_v7();
    sqlx::query("INSERT INTO projects (id, owner_id, name, slug) VALUES ($1, $2, 'Work', 'work')")
        .bind(work)
        .bind(owner)
        .execute(&db)
        .await
        .unwrap();
    let a = session(&db, owner, personal, "bracket").await;
    let b = session(&db, owner, work, "report").await;

    let photo = upload(&hub, "IMG_2041.jpg", "image/jpeg", None).await;
    let clip = upload(&hub, "print_timelapse.mp4", "video/mp4", None).await;
    let pdf = upload(&hub, "report.pdf", "application/pdf", None).await;
    let voice = upload(&hub, "note.m4a", "audio/mp4", None).await;
    let output = upload(&hub, "b1b20u6dl.output", "text/plain", Some("text")).await;

    // The owner's photo and clip in one message, with its text as their caption.
    let a1 = event(
        &db,
        a,
        "user",
        "user.message",
        json!({"text": "The bracket after the second print", "artifact_ids": [photo, clip]}),
        t(1),
    )
    .await;
    // The agent's report, captioned; then a background task's output, which is no file here.
    let b1 = event(
        &db,
        b,
        "agent",
        "attachment",
        json!({"artifact_id": pdf, "kind": "file", "name": "report.pdf", "caption": "Weekly figures"}),
        t(2),
    )
    .await;
    event(
        &db,
        b,
        "agent",
        "attachment",
        json!({"artifact_id": output, "kind": "text", "name": "b1b20u6dl.output"}),
        t(3),
    )
    .await;
    // A message from another session with a voice note; a message without files.
    let a2 = event(
        &db,
        a,
        "agent",
        "peer.message",
        json!({"from_session_id": b, "text": "", "mode": "send", "artifact_ids": [voice]}),
        t(4),
    )
    .await;
    event(
        &db,
        a,
        "user",
        "user.message",
        json!({"text": "IMG_2041 looks fine", "artifact_ids": []}),
        t(5),
    )
    .await;
    // A room's input to its agent and a message taken back: neither is a file of the feed.
    event(
        &db,
        a,
        "agent",
        "peer.message",
        json!({"from_session_id": b, "text": "", "mode": "send", "artifact_ids": [pdf],
               "room": {"session_id": b, "seq": 1}}),
        t(6),
    )
    .await;
    let gone = event(
        &db,
        a,
        "user",
        "user.message",
        json!({"text": "wrong photo", "artifact_ids": [photo]}),
        t(7),
    )
    .await;
    sqlx::query("UPDATE events SET delivery = 'withdrawn' WHERE session_id = $1 AND seq = $2")
        .bind(a)
        .bind(gone)
        .execute(&db)
        .await
        .unwrap();

    // Another user's file with the same name.
    let other = Uuid::now_v7();
    let other_project = Uuid::now_v7();
    sqlx::query("INSERT INTO users (id, email, display_name) VALUES ($1, $2, 'other')")
        .bind(other)
        .bind(format!("other-{other}@example.com"))
        .execute(&db)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO projects (id, owner_id, name, slug) VALUES ($1, $2, 'Personal', 'personal')",
    )
    .bind(other_project)
    .bind(other)
    .execute(&db)
    .await
    .unwrap();
    let foreign = session(&db, other, other_project, "theirs").await;
    event(
        &db,
        foreign,
        "user",
        "user.message",
        json!({"text": "IMG_2041", "artifact_ids": [photo]}),
        t(8),
    )
    .await;

    // Everything of the owner's, newest first, the files of one message in their order.
    let all = files(&hub, "").await;
    let n = |name: &str, seq: i64| format!("{name}@{seq}");
    assert_eq!(
        names(&all),
        [
            n("note.m4a", a2),
            n("report.pdf", b1),
            n("IMG_2041.jpg", a1),
            n("print_timelapse.mp4", a1)
        ]
    );
    let h = &all["results"][2];
    assert_eq!(h["address"], "personal/bracket");
    assert_eq!(h["type"], "user.message");
    assert_eq!(h["from"], "user");
    assert_eq!(h["kind"], "image");
    assert_eq!(h["mime"], "image/jpeg");
    assert_eq!(h["caption"], "The bracket after the second print");
    assert_eq!(all["results"][1]["caption"], "Weekly figures");
    assert_eq!(all["results"][1]["from"], "agent");
    assert!(
        all["results"][0].get("caption").is_none(),
        "an empty text is no caption"
    );
    assert!(all.get("next_cursor").is_none());

    // By name (any case, a piece of it), by caption, every word somewhere.
    assert_eq!(
        names(&files(&hub, "q=img_20").await),
        [n("IMG_2041.jpg", a1)]
    );
    assert_eq!(
        names(&files(&hub, "q=second%20print").await),
        [n("IMG_2041.jpg", a1), n("print_timelapse.mp4", a1)]
    );
    assert_eq!(
        names(&files(&hub, "q=weekly%20pdf").await),
        [n("report.pdf", b1)]
    );
    assert!(names(&files(&hub, "q=weekly%20jpg").await).is_empty());
    // `%` and `_` are letters, not patterns.
    assert!(names(&files(&hub, "q=IMG%25").await).is_empty());

    // By type.
    assert_eq!(
        names(&files(&hub, "type=image").await),
        [n("IMG_2041.jpg", a1)]
    );
    assert_eq!(
        names(&files(&hub, "type=video").await),
        [n("print_timelapse.mp4", a1)]
    );
    assert_eq!(names(&files(&hub, "type=audio").await), [n("note.m4a", a2)]);
    assert_eq!(
        names(&files(&hub, "type=other").await),
        [n("report.pdf", b1)]
    );
    let (s, _) = hub.get("/api/files?type=pictures").await;
    assert_eq!(s, 400);

    // By time, project and session.
    let since = t(2).to_rfc3339().replace('+', "%2B");
    let until = t(4).to_rfc3339().replace('+', "%2B");
    assert_eq!(
        names(&files(&hub, &format!("since={since}&until={until}")).await),
        [n("report.pdf", b1)]
    );
    assert_eq!(
        names(&files(&hub, "project=work").await),
        [n("report.pdf", b1)]
    );
    assert_eq!(
        names(&files(&hub, &format!("session={a}&type=audio")).await),
        [n("note.m4a", a2)]
    );
    assert!(names(&files(&hub, &format!("session={foreign}")).await).is_empty());
    let (s, _) = hub
        .get(&format!("/api/files?project={other_project}"))
        .await;
    assert_eq!(s, 404, "another user's project");

    // Pages.
    let p1 = files(&hub, "limit=3").await;
    assert_eq!(names(&p1).len(), 3);
    let cursor = p1["next_cursor"].as_str().unwrap();
    assert_eq!(
        names(&files(&hub, &format!("limit=3&cursor={cursor}")).await),
        [n("print_timelapse.mp4", a1)]
    );
    hub.finish().await;
}
