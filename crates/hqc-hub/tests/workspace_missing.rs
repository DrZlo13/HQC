//! SPEC 0.282 (§3 Workspace, §5.3, §6): a workspace whose folder is gone from the worker. The
//! worker answers `workspace.rules` with `error` `workspace_missing`; the hub marks the
//! workspace `missing`, sends it no rules until the next `hello`, starts no session in it and
//! removes its record without asking the worker to delete anything. An `ack` after a later
//! `hello` clears the mark.

mod common;

use common::*;
use serde_json::{json, Value};
use std::time::Duration;

// Not a path with "missing" in it: the fake worker's `fs.stat` reports such a path absent.
const ROOT: &str = "/w/gone-folder";

async fn workspace(hub: &TestHub) -> Value {
    let (_, list) = hub.get("/api/workspaces").await;
    list["workspaces"]
        .as_array()
        .unwrap()
        .iter()
        .find(|w| w["path"] == ROOT)
        .unwrap()
        .clone()
}

async fn wait_missing(hub: &TestHub, missing: bool) -> Value {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let ws = workspace(hub).await;
        if ws.get("missing").and_then(Value::as_bool).unwrap_or(false) == missing {
            return ws;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timeout waiting for missing = {missing}: {ws}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// The next `workspace.rules` (one set aside before `see_rules` first), other frames skipped.
async fn next_rules(w: &mut FakeWorker) -> Value {
    if !w.rules.is_empty() {
        return w.rules.remove(0);
    }
    loop {
        let f = w.recv().await;
        if f["type"] == "workspace.rules" {
            return f;
        }
    }
}

/// No `workspace.rules` comes within `d`; other frames are skipped.
async fn no_rules(w: &mut FakeWorker, d: Duration) {
    let deadline = tokio::time::Instant::now() + d;
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        match w.recv_within(left).await {
            Some(f) => assert_ne!(f["type"], "workspace.rules", "unexpected {f}"),
            None => return,
        }
    }
}

#[tokio::test]
async fn missing_folder_is_marked_and_cleared() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("w").await;
    let (w, _) = FakeWorker::online(&hub, &token, ROOT).await;
    // A session made while the folder was there.
    let old = hub.create_session("before").await;
    w.close().await;

    // The folder is gone: the rules after `hello` are refused with the new reason.
    let (mut w, _) = FakeWorker::online(&hub, &token, ROOT).await;
    w.see_rules = true;
    let f = next_rules(&mut w).await;
    assert_eq!(f["payload"]["workspace_path"], ROOT);
    w.reply(
        &f["id"],
        "error",
        json!({"code": "workspace_missing", "message": "the folder does not exist on this worker", "retryable": false}),
    )
    .await;
    let ws = wait_missing(&hub, true).await;
    let wid = ws["id"].as_str().unwrap().to_string();

    // A change of its rules is stored but not sent while the folder is missing.
    let rules = format!("/api/workspaces/{wid}/rules");
    let (s, v) = hub.post(&rules, json!({"rules": ["Bash(ls *)"]})).await;
    assert_eq!(s, 200, "{v}");
    no_rules(&mut w, Duration::from_millis(300)).await;

    // No new session in it, with why.
    let pid = hub.personal_project().await;
    let (s, v) = hub
        .post(
            &format!("/api/projects/{pid}/sessions"),
            json!({"title": "after", "workspace_id": wid}),
        )
        .await;
    assert_eq!(
        (s, v["error"].as_str()),
        (409, Some("workspace_missing")),
        "{v}"
    );
    let msg = v["message"].as_str().unwrap_or_default();
    assert!(
        msg.contains(&format!("the folder {ROOT} is gone from w")),
        "{v}"
    );

    // An input to the session made before: the start fails on the hub, nothing goes to the
    // worker.
    let (s, v) = hub
        .post(
            &format!("/api/sessions/{old}/input"),
            json!({"text": "hi", "artifact_ids": [], "client_op_id": "c1"}),
        )
        .await;
    assert_eq!(s, 201, "{v}");
    let events = hub
        .wait_events(&old, "start refused", |e| {
            e.iter()
                .any(|e| e["payload"]["code"] == "agent_start_failed")
        })
        .await;
    let line = events
        .iter()
        .find(|e| e["payload"]["code"] == "agent_start_failed")
        .unwrap();
    assert!(
        line["payload"]["text"]
            .as_str()
            .unwrap()
            .contains("is gone from w"),
        "{line}"
    );
    while let Some(f) = w.recv_within(Duration::from_millis(300)).await {
        assert_ne!(f["type"], "session.start", "unexpected {f}");
    }

    // The next connection asks again, once; the folder is back: the mark goes and the rules
    // are sent as usual again.
    w.close().await;
    let (mut w, _) = FakeWorker::online(&hub, &token, ROOT).await;
    w.see_rules = true;
    let f = next_rules(&mut w).await;
    assert_eq!(f["payload"]["allow_rules"], json!(["Bash(ls *)"]));
    w.reply(&f["id"], "ack", json!({})).await;
    wait_missing(&hub, false).await;
    no_rules(&mut w, Duration::from_millis(200)).await;
    let (s, v) = hub.post(&rules, json!({"rules": ["Edit"]})).await;
    assert_eq!(s, 200, "{v}");
    let f = next_rules(&mut w).await;
    assert_eq!(f["payload"]["allow_rules"].as_array().unwrap().len(), 2);
    hub.finish().await;
}

/// The repository page of the `ack` to `workspace.rules` is served with the workspace; an `ack`
/// without one clears it, a value that is no web address is refused, and `workspace_missing`
/// says nothing of it.
#[tokio::test]
async fn the_repository_of_an_ack_is_kept_with_the_workspace() {
    const PAGE: &str = "https://github.com/DrZlo13/hqc";
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("w").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, ROOT).await;
    w.see_rules = true;
    let wid = workspace(&hub).await["id"].as_str().unwrap().to_string();
    let rules = format!("/api/workspaces/{wid}/rules");

    // Adding the folder asks for it: served without a reconnect or a change of the rules.
    let f = next_rules(&mut w).await;
    w.reply(&f["id"], "ack", json!({"repository": PAGE})).await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while workspace(&hub).await["repository"] != PAGE {
        assert!(
            tokio::time::Instant::now() < deadline,
            "no repository after the folder was added"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // Each change of the rules asks the worker again.
    let long = format!("https://h.example/{}", "a".repeat(2048));
    let answers = [
        (json!({}), None),
        (json!({"repository": PAGE}), Some(PAGE)),
        (json!({"repository": "javascript:alert(1)"}), None),
        (
            json!({"repository": "http://git.lan/a/b"}),
            Some("http://git.lan/a/b"),
        ),
        (json!({"repository": PAGE}), Some(PAGE)),
        (
            json!({"repository": "https://github.com@evil.example/a/b"}),
            None,
        ),
        (json!({"repository": PAGE}), Some(PAGE)),
        (json!({"repository": long}), None),
        (json!({"repository": PAGE}), Some(PAGE)),
    ];
    for (i, (answer, served)) in answers.into_iter().enumerate() {
        let (s, v) = hub
            .post(&rules, json!({"rules": [format!("Bash(ls {i})")]}))
            .await;
        assert_eq!(s, 200, "{v}");
        let f = next_rules(&mut w).await;
        w.reply(&f["id"], "ack", answer.clone()).await;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while workspace(&hub).await["repository"].as_str() != served {
            assert!(
                tokio::time::Instant::now() < deadline,
                "timeout waiting for {served:?} after {answer}"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    let (s, v) = hub.post(&rules, json!({"rules": ["Edit"]})).await;
    assert_eq!(s, 200, "{v}");
    let f = next_rules(&mut w).await;
    w.reply(
        &f["id"],
        "error",
        json!({"code": "workspace_missing", "message": "gone", "retryable": false}),
    )
    .await;
    assert_eq!(wait_missing(&hub, true).await["repository"], PAGE);
    hub.finish().await;
}

/// Removing a missing folder hqc made deletes only the record: no `workspace.delete` goes to
/// the worker, also when `remove_folder` is asked for.
#[tokio::test]
async fn removing_a_missing_folder_asks_the_worker_nothing() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("w").await;
    let (w, _) = FakeWorker::online(&hub, &token, ROOT).await;
    let wid = workspace(&hub).await["id"].as_str().unwrap().to_string();
    // As if hqc had made it (a worktree removed outside hqc since).
    sqlx::query("UPDATE workspaces SET created_by_hqc = true WHERE id = $1::uuid")
        .bind(&wid)
        .execute(&hub.app.db)
        .await
        .unwrap();
    w.close().await;
    let (mut w, _) = FakeWorker::online(&hub, &token, ROOT).await;
    w.see_rules = true;
    let f = next_rules(&mut w).await;
    w.reply(
        &f["id"],
        "error",
        json!({"code": "workspace_missing", "message": "gone", "retryable": false}),
    )
    .await;
    wait_missing(&hub, true).await;

    assert_eq!(
        hub.delete(&format!("/api/workspaces/{wid}?remove_folder=true"))
            .await,
        204
    );
    while let Some(f) = w.recv_within(Duration::from_millis(300)).await {
        assert_ne!(f["type"], "workspace.delete", "unexpected {f}");
    }
    let (_, list) = hub.get("/api/workspaces").await;
    assert!(list["workspaces"]
        .as_array()
        .unwrap()
        .iter()
        .all(|w| w["id"] != wid.as_str()));
    hub.finish().await;
}

/// Another refusal of `workspace.rules` (a path outside allowed_roots) marks nothing.
#[tokio::test]
async fn another_refusal_marks_nothing() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("w").await;
    let (w, _) = FakeWorker::online(&hub, &token, ROOT).await;
    w.close().await;
    let (mut w, _) = FakeWorker::online(&hub, &token, ROOT).await;
    w.see_rules = true;
    let f = next_rules(&mut w).await;
    w.reply(
        &f["id"],
        "error",
        json!({"code": "invalid_frame", "message": "not inside allowed_roots", "retryable": false}),
    )
    .await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(workspace(&hub).await.get("missing").is_none());
    hub.finish().await;
}
