//! SPEC §5.4 `worker.limits`, §6 `GET /api/workers`: the usage limits a worker reports are
//! shown with it until it reports others.

mod common;

use common::*;
use serde_json::{json, Value};

const WS_PATH: &str = "/Users/home-mac/work/hqc";

async fn limits(hub: &TestHub) -> Value {
    let (s, v) = hub.get("/api/workers").await;
    assert_eq!(s, 200, "{v}");
    v["workers"][0]["limits"].clone()
}

#[tokio::test]
async fn a_workers_limits_are_listed_with_it() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    assert_eq!(limits(&hub).await, Value::Null);

    for five in [0.39, 0.41] {
        w.send(
            "worker.limits",
            json!({"five_hour": {"utilization": five, "resets_at": 1794150000},
                   "seven_day": {"utilization": 0.23, "resets_at": 1794283200}}),
        )
        .await;
        w.expect("ack").await;
    }
    let l = limits(&hub).await;
    assert_eq!(
        l["five_hour"],
        json!({"utilization": 0.41, "resets_at": 1794150000})
    );
    assert_eq!(l["seven_day"]["utilization"], 0.23);
    assert!(l["reported_at"].is_string(), "{l}");
    hub.finish().await;
}

/// SPEC §5.4, §6 (since 0.179): the state of the limit nearest, which one it is and when it
/// resets are listed with the windows.
#[tokio::test]
async fn a_rejected_limit_is_listed_with_its_type_and_reset() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    w.send(
        "worker.limits",
        json!({"five_hour": {"utilization": 1.0, "resets_at": 1794150000},
               "status": "rejected", "rate_limit_type": "five_hour", "resets_at": 1794150000}),
    )
    .await;
    w.expect("ack").await;
    let l = limits(&hub).await;
    assert_eq!(l["status"], "rejected", "{l}");
    assert_eq!(l["rate_limit_type"], "five_hour");
    assert_eq!(l["resets_at"], 1794150000);
    hub.finish().await;
}

/// SPEC §5.4, §6 (since 0.345): the limits of the worker's Codex account, `runtime: codex`, are
/// listed as `codex_limits`, next to Claude Code's, which they leave as they were.
#[tokio::test]
async fn a_workers_codex_limits_are_listed_apart() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    for l in [
        json!({"five_hour": {"utilization": 0.41, "resets_at": 1794150000}}),
        json!({"runtime": "codex", "seven_day": {"utilization": 0.35, "resets_at": 1794283200}}),
    ] {
        w.send("worker.limits", l).await;
        w.expect("ack").await;
    }
    let (s, v) = hub.get("/api/workers").await;
    assert_eq!(s, 200, "{v}");
    let w0 = &v["workers"][0];
    assert_eq!(w0["limits"]["five_hour"]["utilization"], 0.41, "{w0}");
    assert_eq!(w0["limits"]["seven_day"], Value::Null, "{w0}");
    assert_eq!(
        w0["codex_limits"]["seven_day"],
        json!({"utilization": 0.35, "resets_at": 1794283200})
    );
    assert_eq!(w0["codex_limits"]["five_hour"], Value::Null, "{w0}");
    assert!(w0["codex_limits"]["reported_at"].is_string(), "{w0}");
    hub.finish().await;
}
