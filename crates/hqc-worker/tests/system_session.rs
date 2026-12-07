//! T17: the folders the worker knows and its log lines in its service session (SPEC §10.2).
//! Fake hub, fake adapters.

mod common;

use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use common::*;
use hqc_worker::adapter::fake::FakeAdapters;
use hqc_worker::known_paths::KnownPaths;
use hqc_worker::worker_log::{self, LogLine};
use serde_json::json;
use uuid::Uuid;

/// A session's folder becomes known without asking anyone (SPEC §10.2, since 0.336: a hub has
/// one owner, who owns its workers), and the worker sends no `worker.approval.request`.
#[tokio::test]
async fn a_sessions_folder_becomes_known() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let w = start_worker(&env, &hub.url(), &adapters);
    let mut c = hub.accept().await;
    c.handshake().await;
    let id = c
        .frame("session.start", env.start_payload(Uuid::now_v7()))
        .await;
    assert_eq!(c.expect("ack").await["id"], id.as_str());
    assert!(KnownPaths::load(&env.known_paths())
        .unwrap()
        .contains(&env.workspace()));
    // An answer nobody waits for is acked.
    let id = c
        .frame(
            "worker.approval.response",
            json!({"request_id": "wa-gone", "option_id": "once"}),
        )
        .await;
    assert_eq!(c.expect("ack").await["id"], id.as_str());
    assert!(c
        .skipped
        .iter()
        .all(|f| f["type"] != "worker.approval.request"));
    w.stop().await;
}

/// Log lines go to the service session named in `hello.ack` as `system {code: worker_log,
/// level}`, through the outbox; the same text at most once a second, the rest reported as
/// "skipped N". Lines logged before `hello.ack` wait for it.
#[tokio::test]
async fn log_lines_reach_the_service_session_rate_limited() {
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let (tx, rx) = worker_log::channel();
    let line = |level: &'static str, text: &str| LogLine {
        level,
        text: text.into(),
        ts: Utc::now(),
    };
    tx.send(line("error", "before hello"));
    let w = start_worker_logs(
        &env,
        env.config(&hub.url()),
        Arc::new(adapters.clone()),
        Some(rx),
    );
    let mut c = hub.accept().await;
    let sys = Uuid::now_v7();
    c.handshake_system(sys).await;

    let ev = c.expect("event").await;
    c.ack_event(&ev, 1).await;
    let e = &ev["payload"]["event"];
    assert_eq!(e["session_id"], sys.to_string());
    assert_eq!(e["type"], "system");
    assert_eq!(e["author"], json!({"kind": "system"}));
    assert_eq!(
        e["payload"],
        json!({"text": "before hello", "code": "worker_log", "level": "error"})
    );

    for _ in 0..5 {
        tx.send(line("warn", "hub connection lost"));
    }
    let ev = c.expect("event").await;
    c.ack_event(&ev, 2).await;
    assert_eq!(
        ev["payload"]["event"]["payload"]["text"],
        "hub connection lost"
    );
    let ev = c.expect("event").await;
    c.ack_event(&ev, 3).await;
    assert_eq!(
        ev["payload"]["event"]["payload"],
        json!({"text": "skipped 4", "code": "worker_log", "level": "warn"})
    );
    assert!(c
        .maybe("event", Duration::from_millis(1500))
        .await
        .is_none());
    w.stop().await;
}

/// SPEC 0.282: `workspace.rules` of a folder inside allowed_roots that is gone is answered with
/// `workspace_missing` and logged below warn, so the service session gets no line about it; a
/// path outside allowed_roots stays a refusal with a warning there.
#[tokio::test]
async fn missing_folder_is_reported_without_a_warning() {
    use tracing_subscriber::layer::SubscriberExt;

    // The test runtime has one thread: the worker's tasks log through this subscriber.
    let (layer, rx) = worker_log::layer();
    let _log = tracing::subscriber::set_default(tracing_subscriber::registry().with(layer));
    let env = Env::new();
    let adapters = FakeAdapters::new();
    let mut hub = FakeHub::start().await;
    let w = start_worker_logs(
        &env,
        env.config(&hub.url()),
        Arc::new(adapters.clone()),
        Some(rx),
    );
    let mut c = hub.accept().await;
    c.handshake_system(Uuid::now_v7()).await;

    // Outside allowed_roots: a configuration problem, which the owner sees.
    let outside = tempfile::tempdir().unwrap();
    let id = c
        .frame(
            "workspace.rules",
            json!({"workspace_path": outside.path().display().to_string(), "allow_rules": []}),
        )
        .await;
    let e = c.expect("error").await;
    assert_eq!(
        (e["id"].as_str(), e["payload"]["code"].as_str()),
        (Some(id.as_str()), Some("invalid_frame"))
    );
    let ev = c.expect("event").await;
    c.ack_event(&ev, 1).await;
    let text = ev["payload"]["event"]["payload"]["text"].as_str().unwrap();
    assert!(text.contains("workspace.rules refused"), "{text}");

    // Removed outside hqc (and a file in its place): the folder is missing, quietly.
    let gone = env.root().join("removed-worktree");
    let file = env.root().join("now-a-file");
    std::fs::write(&file, "x").unwrap();
    for path in [&gone, &file] {
        let id = c
            .frame(
                "workspace.rules",
                json!({"workspace_path": path.display().to_string(), "allow_rules": ["Bash"]}),
            )
            .await;
        let e = c.expect("error").await;
        assert_eq!(e["id"], id.as_str());
        assert_eq!(e["payload"]["code"], "workspace_missing");
        assert_eq!(e["payload"]["retryable"], false);
    }
    // A path with `..` is not judged as written: a refusal, not a report about the disk.
    c.frame(
        "workspace.rules",
        json!({"workspace_path": format!("{}/../elsewhere", env.root().display()), "allow_rules": []}),
    )
    .await;
    assert_eq!(c.expect("error").await["payload"]["code"], "invalid_frame");
    let ev = c.expect("event").await;
    c.ack_event(&ev, 2).await;
    let text = ev["payload"]["event"]["payload"]["text"].as_str().unwrap();
    assert!(text.contains("workspace.rules refused"), "{text}");
    assert!(
        c.maybe("event", Duration::from_millis(500)).await.is_none(),
        "no warning about the missing folders"
    );
    w.stop().await;
}
