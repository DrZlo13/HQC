//! Sections of a project's session list (SPEC §6, since 0.280): per user and project on the
//! record of the list's order; names and the cap checked; an archived session keeps its
//! section, a deleted section's sessions go back to none; `hqc_spawn` from a session in a
//! section puts the new one there.

mod common;

use common::*;
use serde_json::{json, Value};
use uuid::Uuid;

const WS: &str = "/w/sections";
const MODEL: &str = "claude-haiku-5-5";

async fn order(hub: &TestHub, pid: &str) -> Value {
    let (s, o) = hub.get(&format!("/api/projects/{pid}/session_order")).await;
    assert_eq!(s, 200, "{o}");
    o
}

async fn put(hub: &TestHub, pid: &str, body: Value) -> (u16, Value) {
    hub.put(&format!("/api/projects/{pid}/session_order"), body)
        .await
}

fn strs(v: &Value) -> Vec<String> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect()
}

#[tokio::test]
async fn sections_round_trip_in_the_lists_order() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("one").await;
    let (_w, _) = FakeWorker::online(&hub, &token, WS).await;
    let pid = hub.personal_project().await;
    let a = hub.create_session("A").await;
    let b = hub.create_session("B").await;
    let c = hub.create_session("C").await;

    // None at first.
    assert_eq!(order(&hub, &pid).await["sections"], json!([]));

    // A new section gets an id; its sessions come in the list's order; `a`, named twice, is in
    // the first section that names it; an unknown id is dropped.
    let unknown = Uuid::new_v4().to_string();
    let (s, o) = put(
        &hub,
        &pid,
        json!({
            "mode": "custom",
            "session_ids": [c, a, b],
            "sections": [
                {"name": "  PR reviews ", "session_ids": [b, a, unknown]},
                {"name": "Hardware", "session_ids": [a]},
            ],
        }),
    )
    .await;
    assert_eq!(s, 200, "{o}");
    let secs = o["sections"].as_array().unwrap();
    assert_eq!(secs.len(), 2);
    assert_eq!(secs[0]["name"], "PR reviews");
    assert_eq!(strs(&secs[0]["session_ids"]), [a.as_str(), b.as_str()]);
    assert_eq!(secs[1]["session_ids"], json!([]));
    assert_eq!(order(&hub, &pid).await, o, "stored");
    let pr = secs[0]["id"].as_str().unwrap().to_string();
    let hw = secs[1]["id"].as_str().unwrap().to_string();

    // The mode alone keeps the sections; renamed and reordered by their ids.
    let (_, o) = put(&hub, &pid, json!({"mode": "state"})).await;
    assert_eq!(o["sections"].as_array().unwrap().len(), 2);
    let (s, o) = put(
        &hub,
        &pid,
        json!({"sections": [
            {"id": hw, "name": "Hardware topics", "session_ids": [c]},
            {"id": pr, "name": "PR reviews", "session_ids": [a, b]},
        ]}),
    )
    .await;
    assert_eq!(s, 200, "{o}");
    assert_eq!(o["sections"][0]["id"], hw.as_str());
    assert_eq!(o["sections"][0]["name"], "Hardware topics");
    assert_eq!(strs(&o["sections"][0]["session_ids"]), [c.as_str()]);
    assert_eq!(o["mode"], "state");

    // Checked: an empty, a long and a NUL name, an id twice, more than 50.
    for bad in [
        json!([{"name": " "}]),
        json!([{"name": "x".repeat(65)}]),
        json!([{"name": "a\u{0}b"}]),
        json!([{"id": hw, "name": "x"}, {"id": hw, "name": "y"}]),
        Value::Array((0..51).map(|i| json!({"name": format!("s{i}")})).collect()),
    ] {
        let (s, v) = put(&hub, &pid, json!({ "sections": bad })).await;
        assert_eq!(s, 400, "{v}");
    }
    let fifty: Vec<Value> = (0..50).map(|i| json!({"name": format!("s{i}")})).collect();
    let (s, v) = put(&hub, &pid, json!({ "sections": fifty })).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["sections"].as_array().unwrap().len(), 50);
    hub.finish().await;
}

#[tokio::test]
async fn archive_delete_and_another_users_project() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("one").await;
    let (_w, _) = FakeWorker::online(&hub, &token, WS).await;
    let pid = hub.personal_project().await;
    let a = hub.create_session("A").await;
    let b = hub.create_session("B").await;
    let (_, o) = put(
        &hub,
        &pid,
        json!({"sections": [{"name": "Emulators", "session_ids": [a, b]}]}),
    )
    .await;
    let em = o["sections"][0]["id"].as_str().unwrap().to_string();

    // Archived: out of the section's list, still in it for its restore, also across a `PUT`
    // of the section from a client that does not see it.
    let (s, _) = hub
        .post(&format!("/api/sessions/{a}/archive"), json!({}))
        .await;
    assert_eq!(s, 200);
    let o = order(&hub, &pid).await;
    assert_eq!(strs(&o["sections"][0]["session_ids"]), [b.as_str()]);
    let (s, _) = put(
        &hub,
        &pid,
        json!({"sections": [{"id": em, "name": "Emulators", "session_ids": [b]}]}),
    )
    .await;
    assert_eq!(s, 200);
    let (s, _) = hub
        .post(&format!("/api/sessions/{a}/unarchive"), json!({}))
        .await;
    assert_eq!(s, 200);
    let o = order(&hub, &pid).await;
    let mut got = strs(&o["sections"][0]["session_ids"]);
    got.sort();
    let mut want = vec![a.clone(), b.clone()];
    want.sort();
    assert_eq!(got, want);

    // A deleted session drops out.
    assert_eq!(hub.delete(&format!("/api/sessions/{b}")).await, 204);
    assert_eq!(
        strs(&order(&hub, &pid).await["sections"][0]["session_ids"]),
        [a.as_str()]
    );

    // Deleting the section leaves its sessions listed, in none.
    let (s, o) = put(&hub, &pid, json!({"sections": []})).await;
    assert_eq!(s, 200, "{o}");
    assert_eq!(o["sections"], json!([]));
    assert_eq!(strs(&o["session_ids"]), [a.as_str()]);
    assert_eq!(hub.session(&a).await["archived"], false);

    // Another user's project is not found.
    let db = &hub.app.db;
    let stranger = hqc_hub::db::ensure_user(db, "stranger-sections@example.com")
        .await
        .unwrap();
    let theirs = hqc_hub::db::create_project(db, stranger.id, "Theirs", "")
        .await
        .unwrap();
    let tp = theirs.id.to_string();
    let (s, _) = put(&hub, &tp, json!({"sections": [{"name": "Mine now"}]})).await;
    assert_eq!(s, 404);
    let (s, _) = hub.get(&format!("/api/projects/{tp}/session_order")).await;
    assert_eq!(s, 404);
    hub.finish().await;
}

/// A started session in the personal project: its id and session token.
async fn started(hub: &TestHub, w: &mut FakeWorker, title: &str) -> (String, String) {
    let pid = hub.personal_project().await;
    let (s, v) = hub
        .post(
            &format!("/api/projects/{pid}/sessions"),
            json!({"title": title, "model": MODEL}),
        )
        .await;
    assert_eq!(s, 201, "{v}");
    let sid = v["id"].as_str().unwrap().to_string();
    let f = ack_start(w, &sid).await;
    (sid, f["payload"]["session_token"].as_str().unwrap().into())
}

/// `hqc_spawn` into the personal project: the new session's id.
async fn spawn(hub: &TestHub, w: &mut FakeWorker, token: &str) -> String {
    let id = w
        .send(
            "mcp.call",
            json!({
                "request_id": Uuid::now_v7().to_string(),
                "session_token": token,
                "tool": "hqc_spawn",
                "args": {"project": "personal", "prompt": "Look at the board."},
            }),
        )
        .await;
    let r = loop {
        let f = w.recv().await;
        if f["type"] == "mcp.result" && f["id"] == id.as_str() {
            break f["payload"].clone();
        }
        if f["type"] == "session.start" {
            w.reply(&f["id"], "ack", json!({})).await;
        }
    };
    let address = r["result"]["address"]
        .as_str()
        .unwrap_or_else(|| panic!("{r}"));
    let slug = address.rsplit('/').next().unwrap();
    let sid: Uuid = sqlx::query_scalar("SELECT id FROM sessions WHERE slug = $1")
        .bind(slug)
        .fetch_one(&hub.app.db)
        .await
        .unwrap();
    sid.to_string()
}

#[tokio::test]
async fn a_spawned_session_lands_in_its_spawners_section() {
    let hub = TestHub::start().await;
    let (_, t) = hub.enroll("one").await;
    let (mut w, _) = FakeWorker::online(&hub, &t, WS).await;
    let pid = hub.personal_project().await;
    let (a, ta) = started(&hub, &mut w, "In a section").await;
    let (_b, tb) = started(&hub, &mut w, "In none").await;
    let (_, o) = put(
        &hub,
        &pid,
        json!({"sections": [
            {"name": "Other"},
            {"name": "Hardware", "session_ids": [a]},
        ]}),
    )
    .await;
    let hw = o["sections"][1]["id"].as_str().unwrap().to_string();

    let child = spawn(&hub, &mut w, &ta).await;
    let o = order(&hub, &pid).await;
    assert_eq!(o["sections"][1]["id"], hw.as_str());
    let mut got = strs(&o["sections"][1]["session_ids"]);
    got.sort();
    let mut want = vec![a.clone(), child.clone()];
    want.sort();
    assert_eq!(got, want, "{o}");
    assert_eq!(o["sections"][0]["session_ids"], json!([]));

    // From a session in none, the new one is in none.
    let loose = spawn(&hub, &mut w, &tb).await;
    let o = order(&hub, &pid).await;
    assert!(
        o["sections"]
            .as_array()
            .unwrap()
            .iter()
            .all(|s| !strs(&s["session_ids"]).contains(&loose)),
        "{o}"
    );
    assert!(strs(&o["session_ids"]).contains(&loose));
    hub.finish().await;
}
