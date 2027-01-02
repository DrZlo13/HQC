//! The agent of a new session started ahead (SPEC §6): `prepare_session` while the New session
//! window is open starts a hidden session's agent, the create of the first message takes it
//! over, and leaving the window ends it.

mod common;

use std::time::Duration;

use common::*;
use hqc_hub::db::{self, NewEvent};
use serde_json::{json, Value};

const WS_PATH: &str = "/Users/home-mac/work/hqc";

/// Seeds a file event of session `sid`, as the session's agent would attach it.
async fn attach(hub: &TestHub, sid: &str, artifact: &Value) {
    let event = NewEvent {
        event_id: uuid::Uuid::now_v7(),
        session_id: sid.parse().unwrap(),
        ts: chrono::Utc::now(),
        author: json!({"kind": "agent", "id": sid}),
        kind: "attachment".into(),
        payload: json!({"artifact_id": artifact, "kind": "file", "name": "zebrafish.txt"}),
        chain: None,
        client_op_id: None,
        delivery: None,
        delivered_at: None,
    };
    db::insert_event(&hub.app.db, &event).await.unwrap();
}

/// A hub with an online worker and its workspace, a client on the summary, and the personal
/// project.
async fn setup() -> (TestHub, FakeWorker, String, FakeClient, String) {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("mac").await;
    let (w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let project = hub.personal_project().await;
    let c = summary_client(&hub).await;
    (hub, w, token, c, project)
}

async fn summary_client(hub: &TestHub) -> FakeClient {
    let mut c = FakeClient::connect(hub).await;
    c.send(json!({"type": "subscribe_summary"})).await;
    c.until("cards").await;
    c
}

async fn prepare(c: &mut FakeClient, project: &str, session: Value) {
    c.send(json!({"type": "prepare_session", "project_id": project, "session": session}))
        .await;
}

/// The hub has handled every frame the client sent before.
async fn handled(c: &mut FakeClient) {
    c.send(json!({"type": "ping"})).await;
    c.until("pong").await;
}

/// The `session.start` of the prepared agent, acknowledged; its session id.
async fn started(w: &mut FakeWorker) -> String {
    let f = w.expect("session.start").await;
    assert_eq!(f["payload"]["no_wait"], true, "{f}");
    w.reply(&f["id"], "ack", json!({})).await;
    f["payload"]["session_id"].as_str().unwrap().to_string()
}

async fn state(w: &mut FakeWorker, sid: &str, process_state: &str) {
    w.send(
        "session.state",
        json!({"session_id": sid, "process_state": process_state, "locked_by": "hqc"}),
    )
    .await;
    w.expect("ack").await;
}

async fn create(hub: &TestHub, project: &str, body: Value) -> Value {
    let (s, v) = hub
        .post(&format!("/api/projects/{project}/sessions"), body)
        .await;
    assert_eq!(s, 201, "{v}");
    v
}

async fn killed(w: &mut FakeWorker, sid: &str) {
    let f = w.expect("session.kill").await;
    assert_eq!(f["payload"]["session_id"], sid, "{f}");
    assert_eq!(f["payload"]["forget"], true, "{f}");
}

/// The session's row is gone; the delete follows the kill.
async fn gone(hub: &TestHub, sid: &str) {
    for _ in 0..200 {
        if hub.get(&format!("/api/sessions/{sid}")).await.0 == 404 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("session {sid} is still there");
}

#[tokio::test]
async fn a_prepared_session_runs_its_agent_and_is_seen_nowhere() {
    let (hub, mut w, _, mut c, project) = setup().await;
    prepare(&mut c, &project, json!({"model": "opus"})).await;
    let sid = started(&mut w).await;
    state(&mut w, &sid, "running").await;
    w.event(agent_event(
        &sid,
        "agent.message",
        json!({"text": "zebrafish", "final": false}),
    ))
    .await;
    c.expect_silence(Duration::from_millis(300)).await;

    let (s, list) = hub.get("/api/sessions").await;
    assert_eq!(s, 200);
    let listed = |v: &Value| {
        v["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|x| x["id"] == sid.as_str() || x["session_id"] == sid.as_str())
    };
    assert!(!listed(&list), "{list}");
    let (_, list) = hub.get(&format!("/api/projects/{project}/sessions")).await;
    assert!(!listed(&list), "{list}");
    c.send(json!({"type": "subscribe_summary"})).await;
    let summary = c.until("summary").await;
    assert!(!listed(&summary), "{summary}");
    let (s, found) = hub.get("/api/search?q=zebrafish").await;
    assert_eq!(s, 200, "{found}");
    assert!(!found.to_string().contains(&sid), "{found}");

    // It takes no number.
    let other = create(&hub, &project, json!({"model": "haiku"})).await;
    assert_eq!(other["title"], "Session 1", "{other}");
    hub.finish().await;
}

#[tokio::test]
async fn the_create_with_the_same_choices_takes_the_prepared_session_over() {
    let (hub, mut w, _, mut c, project) = setup().await;
    let choices = json!({"model": "opus"});
    prepare(&mut c, &project, choices.clone()).await;
    let sid = started(&mut w).await;
    state(&mut w, &sid, "running").await;
    // The same choices again: nothing.
    prepare(&mut c, &project, choices.clone()).await;
    handled(&mut c).await;

    let s = create(&hub, &project, choices).await;
    assert_eq!(s["id"], sid.as_str(), "{s}");
    assert_eq!(s["title"], "Session 1");
    assert_eq!(s["slug"], "session-1");
    assert!(s.get("input_at").is_some(), "{s}");
    let events = hub.events(&sid).await;
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0]["payload"]["code"], "session_created");
    // The input goes to the running agent: no second `session.start`.
    let (status, v) = hub
        .post(
            &format!("/api/sessions/{sid}/input"),
            json!({"text": "hello", "client_op_id": "op-1"}),
        )
        .await;
    assert_eq!(status, 201, "{v}");
    let input = w.expect("session.input").await;
    assert_eq!(input["payload"]["text"], "hello", "{input}");

    // The window left after the create ends nothing.
    c.send(json!({"type": "unprepare_session"})).await;
    handled(&mut c).await;
    w.expect_silence(Duration::from_millis(200)).await;
    assert_eq!(hub.session(&sid).await["title"], "Session 1");
    hub.finish().await;
}

#[tokio::test]
async fn other_choices_create_another_session() {
    let (hub, mut w, _, mut c, project) = setup().await;
    prepare(&mut c, &project, json!({"model": "opus"})).await;
    let sid = started(&mut w).await;
    let s = create(&hub, &project, json!({"model": "haiku"})).await;
    assert_ne!(s["id"], sid.as_str(), "{s}");
    let start = w.expect("session.start").await;
    assert_eq!(start["payload"]["session_id"], s["id"]);
    assert!(start["payload"].get("no_wait").is_none(), "{start}");
    // The prepared one lasts until its window is left.
    c.send(json!({"type": "unprepare_session"})).await;
    killed(&mut w, &sid).await;
    gone(&hub, &sid).await;
    hub.finish().await;
}

#[tokio::test]
async fn new_choices_and_a_closed_connection_end_the_prepared_session() {
    let (hub, mut w, _, mut c, project) = setup().await;
    prepare(&mut c, &project, json!({"model": "opus"})).await;
    let first = started(&mut w).await;
    prepare(&mut c, &project, json!({"model": "haiku"})).await;
    killed(&mut w, &first).await;
    let second = started(&mut w).await;
    assert_ne!(first, second);
    gone(&hub, &first).await;
    drop(c);
    killed(&mut w, &second).await;
    gone(&hub, &second).await;
    hub.finish().await;
}

#[tokio::test]
async fn a_prepared_session_stays_with_the_connection_that_prepared_it_last() {
    let (hub, mut w, _, mut c, project) = setup().await;
    prepare(&mut c, &project, json!({})).await;
    let sid = started(&mut w).await;
    let mut again = summary_client(&hub).await;
    prepare(&mut again, &project, json!({})).await;
    handled(&mut again).await;
    drop(c);
    w.expect_silence(Duration::from_millis(300)).await;
    again.send(json!({"type": "unprepare_session"})).await;
    killed(&mut w, &sid).await;
    hub.finish().await;
}

#[tokio::test]
async fn the_create_starts_a_prepared_session_whose_start_was_not_taken() {
    let (hub, mut w, _, mut c, project) = setup().await;
    prepare(&mut c, &project, json!({})).await;
    // With no free slot the worker takes a `no_wait` start and reports no process.
    let sid = started(&mut w).await;
    // The hub takes the frames in order: the ack is handled once this one is answered.
    let unknown = uuid::Uuid::now_v7().to_string();
    w.send(
        "session.state",
        json!({"session_id": unknown, "process_state": "stopped", "locked_by": "hqc"}),
    )
    .await;
    w.expect("error").await;
    killed(&mut w, &unknown).await;
    let s = create(&hub, &project, json!({})).await;
    assert_eq!(s["id"], sid.as_str(), "{s}");
    let start = w.expect("session.start").await;
    assert_eq!(start["payload"]["session_id"], sid.as_str());
    assert!(start["payload"].get("no_wait").is_none(), "{start}");
    hub.finish().await;
}

#[tokio::test]
async fn a_prepared_session_whose_start_failed_is_not_taken_over() {
    let (hub, mut w, _, mut c, project) = setup().await;
    prepare(&mut c, &project, json!({})).await;
    let start = w.expect("session.start").await;
    let sid = start["payload"]["session_id"].as_str().unwrap().to_string();
    w.reply(
        &start["id"],
        "error",
        json!({"code": "agent_start_failed", "message": "no claude", "retryable": false}),
    )
    .await;
    killed(&mut w, &sid).await;
    gone(&hub, &sid).await;
    let s = create(&hub, &project, json!({})).await;
    assert_ne!(s["id"], sid.as_str(), "{s}");
    assert_eq!(s["title"], "Session 1");
    hub.finish().await;
}

#[tokio::test]
async fn a_prepared_session_does_not_keep_its_workspace() {
    let (hub, mut w, _, mut c, project) = setup().await;
    prepare(&mut c, &project, json!({})).await;
    let sid = started(&mut w).await;
    let (_, list) = hub
        .get(&format!("/api/workspaces?project_id={project}"))
        .await;
    let ws = list["workspaces"][0]["id"].as_str().unwrap();
    assert_eq!(hub.delete(&format!("/api/workspaces/{ws}")).await, 204);
    killed(&mut w, &sid).await;
    gone(&hub, &sid).await;
    hub.finish().await;
}

#[tokio::test]
async fn a_hub_start_deletes_the_prepared_sessions_and_kills_their_processes() {
    let (hub, mut w, token, mut c, project) = setup().await;
    prepare(&mut c, &project, json!({})).await;
    let sid = started(&mut w).await;
    let next = hub.restart().await;
    gone(&next, &sid).await;
    let (mut w2, _) = FakeWorker::online(&next, &token, WS_PATH).await;
    for process_state in ["stopped", "running"] {
        w2.send(
            "session.state",
            json!({"session_id": sid, "process_state": process_state, "locked_by": "hqc"}),
        )
        .await;
        let e = w2.expect("error").await;
        assert_eq!(e["payload"]["code"], "unknown_session", "{e}");
        killed(&mut w2, &sid).await;
    }
    w2.expect_silence(Duration::from_millis(200)).await;
    next.finish().await;
}

#[tokio::test]
async fn a_session_waiting_for_a_slot_ends_the_prepared_one_of_its_worker() {
    let (hub, mut w, _, mut c, project) = setup().await;
    prepare(&mut c, &project, json!({"model": "opus"})).await;
    let sid = started(&mut w).await;
    state(&mut w, &sid, "running").await;
    let other = create(&hub, &project, json!({})).await;
    let other = other["id"].as_str().unwrap();
    ack_start(&mut w, other).await;
    let id = w
        .send(
            "event",
            json!({"event": {
                "session_id": other,
                "event_id": uuid::Uuid::now_v7(),
                "ts": "2026-10-22T10:00:05Z",
                "author": {"kind": "system"},
                "type": "system",
                "payload": {"code": "waiting_for_slot", "text": "waiting"},
            }}),
        )
        .await;
    let frames = w
        .until(vec![], |f| f.len() >= 2, Duration::from_millis(200))
        .await;
    assert_eq!(frames.len(), 2, "{frames:?}");
    assert!(frames
        .iter()
        .any(|f| f["type"] == "ack" && f["id"] == id.as_str()));
    assert!(frames
        .iter()
        .any(|f| f["type"] == "session.kill" && f["payload"]["session_id"] == sid.as_str()));
    gone(&hub, &sid).await;
    hub.finish().await;
}

#[tokio::test]
async fn a_prepared_session_does_not_keep_its_provider() {
    let (hub, mut w, _, mut c, project) = setup().await;
    let (s, p) = hub
        .post(
            "/api/providers",
            json!({"name": "qwen", "label": "Qwen", "base_url": "http://192.168.1.229:8082",
                   "model": "qwen3.8-27b"}),
        )
        .await;
    assert_eq!(s, 201, "{p}");
    let provider = p["id"].as_str().unwrap();
    prepare(&mut c, &project, json!({"provider_id": provider})).await;
    let start = w.expect("session.start").await;
    assert_eq!(start["payload"]["provider"]["name"], "qwen", "{start}");
    w.reply(&start["id"], "ack", json!({})).await;
    let sid = start["payload"]["session_id"].as_str().unwrap();
    assert_eq!(hub.delete(&format!("/api/providers/{provider}")).await, 204);
    killed(&mut w, sid).await;
    gone(&hub, sid).await;
    hub.finish().await;
}

/// A setting its agent was started with has changed since, here the provider's address: the first
/// message goes to a session of the new one.
#[tokio::test]
async fn an_agent_of_old_settings_is_not_taken_over() {
    let (hub, mut w, _, mut c, project) = setup().await;
    let at = |url: &str| json!({"name": "qwen", "label": "Qwen", "base_url": url, "model": "qwen3.8-27b"});
    let (s, p) = hub
        .post("/api/providers", at("http://192.168.1.229:8082"))
        .await;
    assert_eq!(s, 201, "{p}");
    let choices = json!({"provider_id": p["id"]});
    prepare(&mut c, &project, choices.clone()).await;
    let old = started(&mut w).await;
    let (s, v) = hub
        .patch(
            &format!("/api/providers/{}", p["id"].as_str().unwrap()),
            at("http://192.168.1.230:8082"),
        )
        .await;
    assert_eq!(s, 200, "{v}");
    let s = create(&hub, &project, choices).await;
    assert_ne!(s["id"], old.as_str(), "{s}");
    let start = w.expect("session.start").await;
    assert_eq!(start["payload"]["session_id"], s["id"], "{start}");
    assert_eq!(
        start["payload"]["provider"]["base_url"], "http://192.168.1.230:8082",
        "{start}"
    );
    hub.finish().await;
}

/// A request a prepared agent makes before the first message (a hook, an MCP server) is listed
/// once the session is created.
#[tokio::test]
async fn a_request_of_a_prepared_session_is_listed_with_it() {
    let (hub, mut w, _, mut c, project) = setup().await;
    prepare(&mut c, &project, json!({})).await;
    let sid = started(&mut w).await;
    w.event(agent_event(
        &sid,
        "approval.request",
        json!({"request_id": "r-1", "tool": "Bash", "description": "ls",
               "options": [{"id": "allow", "label": "Allow once", "canonical": "once"},
                           {"id": "deny", "label": "Deny", "canonical": "deny"}],
               "expires_at": "2099-01-01T00:00:00Z"}),
    ))
    .await;
    let (_, list) = hub.get("/api/requests").await;
    assert_eq!(list["requests"], json!([]), "{list}");
    create(&hub, &project, json!({})).await;
    let (_, list) = hub.get("/api/requests").await;
    assert_eq!(list["requests"][0]["session_id"], sid.as_str(), "{list}");
    hub.finish().await;
}

#[tokio::test]
async fn a_prepared_session_does_not_keep_a_revoked_worker_from_being_deleted() {
    let (hub, mut w, _, mut c, project) = setup().await;
    prepare(&mut c, &project, json!({})).await;
    let sid = started(&mut w).await;
    let worker = w.worker_id.clone();
    assert_eq!(hub.delete(&format!("/api/workers/{worker}")).await, 204);
    assert_eq!(
        hub.delete(&format!("/api/workers/{worker}?purge=1")).await,
        204
    );
    gone(&hub, &sid).await;
    hub.finish().await;
}

#[tokio::test]
async fn a_prepared_session_has_no_files_and_sends_no_push() {
    let (hub, mut w, _, mut c, project) = setup().await;
    let (s, _) = hub
        .post(
            "/api/push/subscribe",
            json!({"endpoint": "https://fcm.googleapis.com/fcm/send/sub-1", "expirationTime": null,
                   "keys": {"p256dh": "k", "auth": "a"}}),
        )
        .await;
    assert_eq!(s, 201);
    let (s, file) = hub
        .upload("zebrafish.txt", "text/plain", b"stripes".to_vec(), None)
        .await;
    assert!(s == 200 || s == 201, "{file}");
    prepare(&mut c, &project, json!({})).await;
    let sid = started(&mut w).await;
    state(&mut w, &sid, "running").await;
    attach(&hub, &sid, &file["id"]).await;
    w.event(agent_event(
        &sid,
        "agent.message",
        json!({"text": "done", "final": true}),
    ))
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(hub.push.sent.lock().unwrap().is_empty());
    let (s, found) = hub.get("/api/files").await;
    assert_eq!(s, 200, "{found}");
    assert!(found["results"].as_array().unwrap().is_empty(), "{found}");
    hub.finish().await;
}
