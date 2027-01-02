//! T2 acceptance (docs/ITERATION-1.md): a fake worker over `/worker/ws`, a fake client over
//! `/api/ws` and REST, against Postgres from `HQC_TEST_DATABASE_URL`.

mod common;

use std::time::Duration;

use chrono::Utc;
use common::*;
use serde_json::{json, Value};
use uuid::Uuid;

const WS_PATH: &str = "/Users/home-mac/work/hqc";

fn approval_payload(request_id: &str, expires_at: &str) -> Value {
    json!({
        "request_id": request_id,
        "tool": "Bash",
        "description": "cargo test",
        "options": [
            {"id": "allow", "label": "Allow once", "canonical": "once"},
            {"id": "allow_session", "label": "Allow for this session", "canonical": "session"},
            {"id": "deny", "label": "Deny", "canonical": "deny"}
        ],
        "expires_at": expires_at,
    })
}

/// 1. hello -> hello.ack; session.start after REST create; event -> ack with seq; visible
/// through /api/ws and GET events, payload as sent.
#[tokio::test]
async fn worker_event_reaches_client() {
    let hub = TestHub::start().await;
    let (worker_id, token) = hub.enroll("home-mac").await;
    let (mut w, ack) = FakeWorker::online(&hub, &token, WS_PATH).await;
    assert_eq!(ack["payload"]["worker_id"], worker_id.as_str());
    assert_eq!(
        ack["payload"]["protocol_version"],
        hqc_proto::PROTOCOL_VERSION
    );

    let sid = hub.create_session("Run tests").await;
    let start = ack_start(&mut w, &sid).await;
    let p = &start["payload"];
    assert_eq!(p["runtime"], "claude_code");
    assert_eq!(p["workspace_path"], WS_PATH);
    assert_eq!(p["cwd"], ".");
    assert!(
        p.get("environment").is_none(),
        "the worker resolves it (T43)"
    );
    assert_eq!(p["owner_is_worker_owner"], true);
    assert_eq!(p["ask_timeout_s"], 600);
    // The size limits a worker checks files by.
    assert_eq!(p["max_artifact_bytes"], 100_000_000);
    assert_eq!(p["max_input_bytes"], 500_000_000);
    assert_eq!(p["publish_max_files"], 10_000);
    assert_eq!(p["publish_max_unpacked_bytes"], 500 * 1024 * 1024);
    assert!(p["session_token"].as_str().unwrap().starts_with("hqcs_"));
    Uuid::parse_str(p["runtime_session_id"].as_str().unwrap()).unwrap();

    let mut c = FakeClient::connect(&hub).await;
    let backlog = c.subscribe(&sid, 0).await;
    assert_eq!(backlog.len(), 1);
    assert_eq!(backlog[0]["type"], "system");
    assert_eq!(backlog[0]["payload"]["code"], "session_created");
    assert_eq!(backlog[0]["seq"], 1);

    // An unknown payload field must survive storage (SPEC §5.2: payload as received).
    let ev = agent_event(
        &sid,
        "agent.message",
        json!({"text": "All tests pass.", "final": true, "future_field": {"kept": [1, 2]}}),
    );
    let a = w.event(ev.clone()).await;
    assert_eq!(a, json!({"event_id": ev["event_id"], "seq": 2}));

    let live = c.until("event").await["event"].clone();
    assert_eq!(live["seq"], 2);
    for k in ["event_id", "session_id", "ts", "author", "type", "payload"] {
        assert_eq!(live[k], ev[k], "{k}");
    }

    let events = hub.events(&sid).await;
    assert_eq!(events.len(), 2);
    assert_eq!(events[1], live);

    // Unknown event type: stored and passed on as is (SPEC §4).
    let unknown = agent_event(
        &sid,
        "plan.update",
        json!({"steps": [{"text": "x", "done": false}]}),
    );
    assert_eq!(w.event(unknown.clone()).await["seq"], 3);
    let live = c.until("event").await["event"].clone();
    assert_eq!(live["type"], "plan.update");
    assert_eq!(live["payload"], unknown["payload"]);

    // Unknown session: ack without seq, dropped (SPEC §5.2).
    let stray = agent_event(
        &Uuid::now_v7().to_string(),
        "agent.message",
        json!({"text": "?", "final": true}),
    );
    assert_eq!(
        w.event(stray.clone()).await,
        json!({"event_id": stray["event_id"]})
    );

    // A known type with a bad payload is a broken frame (SPEC §4, §5.2).
    let id = w
        .send(
            "event",
            json!({"event": agent_event(&sid, "agent.message", json!({"bogus": 1}))}),
        )
        .await;
    let e = w.expect("error").await;
    assert_eq!(e["id"], id);
    assert_eq!(e["payload"]["code"], "invalid_frame");

    assert_eq!(hub.session(&sid).await["last_seq"], 3);
    hub.finish().await;
}

/// The hub's settings of the file sizes (`HQC_ARTIFACT_MAX_MB`, `HQC_INPUT_FILES_MAX_MB`,
/// `HQC_PUBLISH_MAX_FILES`, `HQC_PUBLISH_MAX_MIB`) and its timeout of an ask reach the worker in
/// `session.start`.
#[tokio::test]
async fn session_start_carries_the_hubs_limits() {
    let hub = TestHub::start_config(|c| {
        c.artifacts.max_bytes = 1_000;
        c.artifacts.max_input_bytes = u64::MAX;
        c.artifacts.publish_max_files = 7;
        c.artifacts.publish_max_unpacked_bytes = u64::MAX;
        c.timing.ask_timeout_s = 90;
    })
    .await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("Limits").await;
    let p = ack_start(&mut w, &sid).await["payload"].clone();
    assert_eq!(p["ask_timeout_s"], 90);
    assert_eq!(p["max_artifact_bytes"], 1_000);
    assert_eq!(p["max_input_bytes"], u64::MAX);
    assert_eq!(p["publish_max_files"], 7);
    assert_eq!(p["publish_max_unpacked_bytes"], u64::MAX);
}

/// SPEC §4, §6: `tasks` is stored like any worker event, and a subscriber whose `after_seq` is
/// past the latest one gets that one with the backlog, so it has the list although it loaded
/// only the newest page of history; one the backlog sends is not sent twice.
#[tokio::test]
async fn a_subscriber_past_the_latest_tasks_gets_it() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("Tasks").await;
    ack_start(&mut w, &sid).await;

    let tasks = |items: Value| agent_event(&sid, "tasks", json!({ "items": items }));
    let first = json!([{"subject": "Fix it", "status": "pending"}]);
    let second = json!([
        {"subject": "Fix it", "status": "in_progress", "active_form": "Fixing it"},
        {"subject": "Test it", "status": "pending"}
    ]);
    w.event(tasks(first.clone())).await;
    let latest = w.event(tasks(second.clone())).await["seq"]
        .as_i64()
        .unwrap();
    for text in ["one", "two"] {
        w.event(agent_event(&sid, "agent.thinking", json!({ "text": text })))
            .await;
    }

    // After the list: it comes with the backlog, as stored.
    let mut c = FakeClient::connect(&hub).await;
    let backlog = c.subscribe(&sid, latest + 2).await;
    assert_eq!(backlog.len(), 1, "{backlog:?}");
    assert_eq!(backlog[0]["type"], "tasks");
    assert_eq!(backlog[0]["seq"], latest);
    assert_eq!(backlog[0]["payload"]["items"], second);

    // Before it: the backlog has both, and no third copy of the latest.
    let mut c = FakeClient::connect(&hub).await;
    let backlog = c.subscribe(&sid, 0).await;
    let lists: Vec<&Value> = backlog.iter().filter(|e| e["type"] == "tasks").collect();
    assert_eq!(lists.len(), 2, "{backlog:?}");
    assert_eq!(lists[1]["payload"]["items"], second);

    // A session with no list sends none.
    let other = hub.create_session("None").await;
    ack_start(&mut w, &other).await;
    let mut c = FakeClient::connect(&hub).await;
    assert!(c
        .subscribe(&other, 5)
        .await
        .iter()
        .all(|e| e["type"] != "tasks"));
}

/// The query for a session's latest `tasks` event (`db::LATEST_TASKS_EVENT`) can use the partial
/// index of migration `0056` (a scan of every event of a session without tasks is what it would
/// be otherwise): with sequential scans off the plan names it.
#[tokio::test]
async fn the_latest_tasks_query_uses_its_index() {
    let hub = TestHub::start().await;
    let mut tx = hub.app.db.begin().await.unwrap();
    sqlx::query("SET LOCAL enable_seqscan = off")
        .execute(&mut *tx)
        .await
        .unwrap();
    let plan: Vec<String> =
        sqlx::query_scalar(&format!("EXPLAIN {}", hqc_hub::db::LATEST_TASKS_EVENT))
            .bind(Uuid::now_v7())
            .fetch_all(&mut *tx)
            .await
            .unwrap();
    let plan = plan.join("\n");
    assert!(plan.contains("events_tasks"), "{plan}");
}

/// `?deflate=raw` (SPEC §6): the frames come as one compressed stream, the same ones a plain
/// connection gets as text, the live ones after the backlog too.
#[tokio::test]
async fn deflate_stream_carries_the_frames_of_a_plain_connection() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("Compressed").await;
    ack_start(&mut w, &sid).await;
    // Enough text, with a newline, quotes and non-ASCII in it, to fill the compressor's
    // output buffer several times over.
    for i in 0..60u64 {
        let text: String = (0..400u64)
            .map(|j| char::from(b'a' + ((i * 31 + j * j * 7 + j / 3) % 26) as u8))
            .chain(" \"quoted\"\nline two é я 日本".chars())
            .collect();
        w.event(agent_event(
            &sid,
            "agent.message",
            json!({"text": text, "final": false}),
        ))
        .await;
    }

    let mut plain = FakeClient::connect(&hub).await;
    let mut packed = FakeClient::connect_deflate(&hub).await;
    let mut seen = vec![];
    for c in [&mut plain, &mut packed] {
        c.send(json!({"type": "subscribe_summary"})).await;
        c.send(json!({"type": "subscribe", "session_id": sid, "after_seq": 0}))
            .await;
        let mut frames = vec![];
        let (mut requests, mut subscribed) = (false, false);
        while !(requests && subscribed) {
            let f = c.recv().await;
            requests |= f["type"] == "requests";
            subscribed |= f["type"] == "subscribed";
            frames.push(f);
        }
        seen.push(frames);
    }
    assert!(seen[0].len() > 60, "{} frames", seen[0].len());
    assert_eq!(seen[0], seen[1]);

    // A frame after the backlog continues the same stream.
    let ev = agent_event(
        &sid,
        "agent.message",
        json!({"text": "later", "final": true}),
    );
    w.event(ev).await;
    let (a, b) = (plain.until("event").await, packed.until("event").await);
    assert_eq!(a["event"]["payload"]["text"], "later");
    assert_eq!(a, b);
    hub.finish().await;
}

/// 2. The same event_id twice: one stored event, the same seq.
#[tokio::test]
async fn duplicate_event_keeps_seq() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("dup").await;
    ack_start(&mut w, &sid).await;

    let ev = agent_event(
        &sid,
        "tool.call",
        json!({"call_id": "toolu_01", "tool": "Bash", "args_preview": "ls"}),
    );
    let first = w.event(ev.clone()).await;
    let other = w
        .event(agent_event(&sid, "agent.thinking", json!({"text": "hm"})))
        .await;
    let again = w.event(ev.clone()).await;
    assert_eq!(first["seq"], 2);
    assert_eq!(other["seq"], 3);
    assert_eq!(again, first);

    let events = hub.events(&sid).await;
    assert_eq!(events.len(), 3);
    assert_eq!(
        events
            .iter()
            .filter(|e| e["event_id"] == ev["event_id"])
            .count(),
        1
    );
    assert_eq!(hub.session(&sid).await["last_seq"], 3);
    hub.finish().await;
}

/// T10. U+0000 (binary command output) is stored as U+FFFD: Postgres refuses it in jsonb
/// and text (SPEC §5.2). Same for client input and titles.
#[tokio::test]
async fn nul_is_stored_as_replacement_char() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("nul\u{0}title").await;
    ack_start(&mut w, &sid).await;
    assert_eq!(hub.session(&sid).await["title"], "nul\u{FFFD}title");
    let mut c = FakeClient::connect(&hub).await;
    c.subscribe(&sid, 0).await;

    let ev = agent_event(
        &sid,
        "tool.result",
        json!({"call_id": "toolu_01", "result_preview": "ELF\u{0}\u{0}bin", "error": false,
               "extra\u{0}": ["\u{0}"]}),
    );
    let a = w.event(ev.clone()).await;
    assert_eq!(a, json!({"event_id": ev["event_id"], "seq": 2}));
    let live = c.until("event").await["event"].clone();
    assert_eq!(live["seq"], 2);
    let want = json!({"call_id": "toolu_01", "result_preview": "ELF\u{FFFD}\u{FFFD}bin",
                      "error": false, "extra\u{FFFD}": ["\u{FFFD}"]});
    assert_eq!(live["payload"], want);
    assert_eq!(hub.events(&sid).await[1]["payload"], want);

    let (s, v) = hub
        .post(
            &format!("/api/sessions/{sid}/input"),
            json!({"text": "a\u{0}b"}),
        )
        .await;
    assert!(s < 300, "{s} {v}");
    let input = c.until("event").await["event"].clone();
    assert_eq!(input["payload"]["text"], "a\u{FFFD}b");
    hub.finish().await;
}

/// T10. An event the database refuses (here a `client_op_id` too long for its index) gets
/// `invalid_frame`, not retryable: the worker drops it. A database that is gone stays
/// `internal`, retryable (SPEC §5.2).
#[tokio::test]
async fn refused_event_is_not_retryable_but_db_outage_is() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("refused").await;
    ack_start(&mut w, &sid).await;

    // Random hex does not compress below the btree row limit (2704 bytes).
    let long: String = (0..100)
        .map(|_| Uuid::new_v4().simple().to_string())
        .collect();
    let mut ev = agent_event(&sid, "agent.thinking", json!({"text": "hm"}));
    ev["client_op_id"] = json!(long);
    let id = w.send("event", json!({ "event": ev })).await;
    let e = w.expect("error").await;
    assert_eq!(e["id"], id);
    assert_eq!(e["payload"]["code"], "invalid_frame", "{e}");
    assert_eq!(e["payload"]["retryable"], false);

    // The connection and the session still work.
    let ok = agent_event(&sid, "agent.thinking", json!({"text": "ok"}));
    assert_eq!(w.event(ok).await["seq"], 2);

    hub.app.db.close().await;
    let id = w
        .send(
            "event",
            json!({"event": agent_event(&sid, "agent.thinking", json!({"text": "later"}))}),
        )
        .await;
    let e = w.expect("error").await;
    assert_eq!(e["id"], id);
    assert_eq!(e["payload"]["code"], "internal", "{e}");
    assert_eq!(e["payload"]["retryable"], true);
    hub.finish().await;
}

/// 3a. Input sent while the worker is offline is delivered after its hello.
#[tokio::test]
async fn pending_input_is_delivered_after_hello() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("offline").await;
    ack_start(&mut w, &sid).await;
    w.close().await;
    hub.wait_session(&sid, "worker_offline", |v| v["state"] == "worker_offline")
        .await;

    let (s, r) = hub
        .post(
            &format!("/api/sessions/{sid}/input"),
            json!({"text": "Run the tests", "client_op_id": "op-1"}),
        )
        .await;
    assert_eq!(s, 201, "{r}");
    let input = r["event"].clone();
    assert_eq!(input["type"], "user.message");
    assert_eq!(input["delivery"], "pending");
    assert_eq!(input["client_op_id"], "op-1");
    assert_eq!(
        input["payload"],
        json!({"text": "Run the tests", "artifact_ids": [], "human": true})
    );

    // The same client_op_id is the same input.
    let (s, again) = hub
        .post(
            &format!("/api/sessions/{sid}/input"),
            json!({"text": "Run the tests", "client_op_id": "op-1"}),
        )
        .await;
    assert_eq!(s, 200);
    assert_eq!(again["event"]["event_id"], input["event_id"]);

    let v = hub.session(&sid).await;
    assert_eq!(
        (v["state"].as_str(), v["queue_len"].as_i64()),
        (Some("worker_offline"), Some(1))
    );

    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    ack_start(&mut w, &sid).await;
    let si = w.expect("session.input").await;
    assert_eq!(
        si["payload"],
        json!({"session_id": sid, "event_id": input["event_id"], "text": "Run the tests",
               "artifact_ids": [], "peer_prefix": [], "human": true, "answers_question": true})
    );
    w.reply(&si["id"], "ack", json!({"event_id": input["event_id"]}))
        .await;

    let v = hub
        .wait_session(&sid, "delivered", |v| {
            v["queue_len"] == 0 && v["state"] == "running"
        })
        .await;
    assert_eq!(v["agent"]["start_failures"], 0);
    let events = hub.events(&sid).await;
    let stored = events
        .iter()
        .find(|e| e["event_id"] == input["event_id"])
        .unwrap();
    assert_eq!(stored["delivery"], "delivered");
    assert!(stored["delivered_at"].is_string());

    // The final answer ends the turn.
    w.event(agent_event(
        &sid,
        "agent.message",
        json!({"text": "done", "final": true, "in_reply_to": input["event_id"]}),
    ))
    .await;
    hub.wait_session(&sid, "idle", |v| v["state"] == "idle")
        .await;
    hub.finish().await;
}

/// 3b. Three retryable start errors make the input failed; retry brings it back.
#[tokio::test]
async fn start_failures_fail_input_and_retry_requeues() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("broken").await;
    ack_start(&mut w, &sid).await;
    w.close().await;
    hub.wait_session(&sid, "worker_offline", |v| v["state"] == "worker_offline")
        .await;
    let (s, r) = hub
        .post(&format!("/api/sessions/{sid}/input"), json!({"text": "hi"}))
        .await;
    assert_eq!(s, 201);
    let input_id = r["event"]["event_id"].clone();

    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    for _ in 0..3 {
        let f = w.expect("session.start").await;
        w.reply(
            &f["id"],
            "error",
            json!({"code": "agent_start_failed", "message": "claude: command not found", "retryable": true}),
        )
        .await;
    }
    // The row and the computed state are read by separate queries: wait for both.
    let v = hub
        .wait_session(&sid, "error", |v| {
            v["state"] == "error" && v["agent"]["start_failures"] == 3
        })
        .await;
    assert_eq!(v["queue_len"], 0);
    w.expect_silence(Duration::from_millis(300)).await;

    let events = hub.events(&sid).await;
    let input = events.iter().find(|e| e["event_id"] == input_id).unwrap();
    assert_eq!(input["delivery"], "failed");
    let sys = events.last().unwrap();
    assert_eq!(sys["type"], "system");
    assert_eq!(sys["author"], json!({"kind": "system"}));
    assert_eq!(sys["payload"]["code"], "agent_start_failed");

    let (s, r) = hub
        .post(&format!("/api/sessions/{sid}/retry"), json!({}))
        .await;
    assert_eq!((s, r["requeued"].as_i64()), (200, Some(1)));
    ack_start(&mut w, &sid).await;
    let si = w.expect("session.input").await;
    assert_eq!(si["payload"]["event_id"], input_id);
    w.reply(&si["id"], "ack", json!({"event_id": input_id}))
        .await;
    let v = hub
        .wait_session(&sid, "running", |v| v["state"] == "running")
        .await;
    assert_eq!(v["agent"]["start_failures"], 0);
    hub.finish().await;
}

/// 3b'. An input written after a failed one that reaches the agent ends the `error`: the owner
/// has gone on. The failed input stays failed, for Retry (SPEC §17.1).
#[tokio::test]
async fn a_later_delivered_input_ends_the_error_of_a_failed_one() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("full").await;
    ack_start(&mut w, &sid).await;
    w.close().await;
    hub.wait_session(&sid, "worker_offline", |v| v["state"] == "worker_offline")
        .await;
    let (_, r) = hub
        .post(
            &format!("/api/sessions/{sid}/input"),
            json!({"text": "first"}),
        )
        .await;
    let failed_id = r["event"]["event_id"].clone();

    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    for _ in 0..3 {
        let f = w.expect("session.start").await;
        w.reply(
            &f["id"],
            "error",
            json!({"code": "agent_start_failed", "message": "8 agents already run on this worker (max_sessions)", "retryable": true}),
        )
        .await;
    }
    hub.wait_session(&sid, "error", |v| v["state"] == "error")
        .await;

    let (s, r) = hub
        .post(
            &format!("/api/sessions/{sid}/input"),
            json!({"text": "again"}),
        )
        .await;
    assert_eq!(s, 201);
    let input_id = r["event"]["event_id"].clone();
    ack_start(&mut w, &sid).await;
    let si = w.expect("session.input").await;
    assert_eq!(si["payload"]["event_id"], input_id);
    w.reply(&si["id"], "ack", json!({"event_id": input_id}))
        .await;
    w.event(agent_event(
        &sid,
        "agent.message",
        json!({"text": "done", "final": true, "in_reply_to": input_id}),
    ))
    .await;
    hub.wait_session(&sid, "idle", |v| v["state"] == "idle")
        .await;

    let events = hub.events(&sid).await;
    let failed = events.iter().find(|e| e["event_id"] == failed_id).unwrap();
    assert_eq!(failed["delivery"], "failed");
    hub.finish().await;
}

/// 3c. A failed start is reported like the real worker does it: `session.state` starting and
/// stopped around the `error`, in either order. The `stopped` must not restart the agent at
/// once: starts are retried after `start_retry_delay`, three in all, and the input fails with
/// a single `agent_start_failed` (SPEC §5.2).
#[tokio::test]
async fn failed_start_with_state_frames_waits_between_retries() {
    let hub = TestHub::start().await;
    let delay = test_timing().start_retry_delay;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("broken").await;
    ack_start(&mut w, &sid).await;
    w.close().await;
    hub.wait_session(&sid, "worker_offline", |v| v["state"] == "worker_offline")
        .await;
    let (s, _) = hub
        .post(&format!("/api/sessions/{sid}/input"), json!({"text": "hi"}))
        .await;
    assert_eq!(s, 201);

    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let state = |ps: &str| json!({"session_id": sid, "process_state": ps, "locked_by": "none"});
    let error = json!({"code": "agent_start_failed", "message": "claude exited right after start", "retryable": true});
    let mut last: Option<tokio::time::Instant> = None;
    let mut acks = 0;
    for i in 0..3 {
        // Acks to our `session.state` frames may come before or after the next start.
        let f = loop {
            let f = w.recv().await;
            if f["type"] == "ack" {
                acks += 1;
            } else {
                assert_eq!(f["type"], "session.start", "unexpected frame {f}");
                break f;
            }
        };
        let now = tokio::time::Instant::now();
        if let Some(prev) = last {
            assert!(
                now - prev >= delay,
                "start {i} came {:?} after the previous one",
                now - prev
            );
        }
        last = Some(now);
        w.send("session.state", state("starting")).await;
        if i % 2 == 0 {
            w.send("session.state", state("stopped")).await;
            w.reply(&f["id"], "error", error.clone()).await;
        } else {
            w.reply(&f["id"], "error", error.clone()).await;
            w.send("session.state", state("stopped")).await;
        }
    }
    hub.wait_session(&sid, "error", |v| {
        v["state"] == "error" && v["agent"]["start_failures"] == 3
    })
    .await;
    for _ in acks..6 {
        w.expect("ack").await;
    }
    w.expect_silence(delay * 10).await;
    let failed = hub
        .events(&sid)
        .await
        .into_iter()
        .filter(|e| e["payload"]["code"] == "agent_start_failed")
        .count();
    assert_eq!(failed, 1);
    hub.finish().await;
}

/// T26: "Reply with text instead" — a deny answer with `message` stores it in
/// `approval.response` and carries it in the frame to the worker; with an allow option, blank
/// or too long it is refused and the request stays open.
#[tokio::test]
async fn approval_deny_with_message() {
    let hub = TestHub::start().await;
    let (_, me) = hub.get("/api/me").await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("deny with text").await;
    ack_start(&mut w, &sid).await;
    w.event(agent_event(
        &sid,
        "approval.request",
        approval_payload("req-m", "2099-01-01T00:00:00Z"),
    ))
    .await;
    hub.wait_session(&sid, "waiting", |v| v["state"] == "waiting")
        .await;

    let path = format!("/api/sessions/{sid}/requests/req-m");
    let long = "x".repeat(hqc_hub::requests::MAX_ANSWER_MESSAGE + 1);
    for bad in [
        json!({"option_id": "allow", "message": "do it"}),
        json!({"option_id": "deny", "message": "  "}),
        json!({"option_id": "deny", "message": long}),
    ] {
        let (s, r) = hub.post(&path, bad).await;
        assert_eq!(s, 400, "{r}");
    }
    let text = "Leave the root alone, look only at ~/work/hqc";
    let (s, r) = hub
        .post(&path, json!({"option_id": "deny", "message": text}))
        .await;
    assert_eq!(s, 200, "{r}");
    let f = w.expect("approval.response").await;
    assert_eq!(
        f["payload"],
        json!({"session_id": sid, "request_id": "req-m", "option_id": "deny", "message": text})
    );
    w.reply(&f["id"], "ack", json!({})).await;
    let events = hub.events(&sid).await;
    let resp = events.last().unwrap();
    assert_eq!(resp["type"], "approval.response");
    assert_eq!(
        resp["payload"],
        json!({"request_id": "req-m", "option_id": "deny", "by": me["id"], "message": text})
    );
    hub.finish().await;
}

/// 4. approval.request -> POST requests -> approval.response to the worker; expiry gives
/// approval.cancel and the deny frame.
#[tokio::test]
async fn approval_answer_and_expiry() {
    let hub = TestHub::start().await;
    let (_, me) = hub.get("/api/me").await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("approve").await;
    ack_start(&mut w, &sid).await;

    w.event(agent_event(
        &sid,
        "approval.request",
        approval_payload("req-1", "2099-01-01T00:00:00Z"),
    ))
    .await;
    hub.wait_session(&sid, "waiting", |v| v["state"] == "waiting")
        .await;

    let path = format!("/api/sessions/{sid}/requests/req-1");
    let (s, _) = hub.post(&path, json!({"option_id": "nope"})).await;
    assert_eq!(s, 400);
    let (s, r) = hub.post(&path, json!({"option_id": "allow_session"})).await;
    assert_eq!(s, 200, "{r}");
    let f = w.expect("approval.response").await;
    assert_eq!(
        f["payload"],
        json!({"session_id": sid, "request_id": "req-1", "option_id": "allow_session"})
    );
    w.reply(&f["id"], "ack", json!({})).await;
    // First answer wins.
    let (s, r) = hub.post(&path, json!({"option_id": "deny"})).await;
    assert_eq!((s, r["error"].as_str()), (409, Some("request_closed")));
    let (s, _) = hub
        .post(
            &format!("/api/sessions/{sid}/requests/missing"),
            json!({"option_id": "deny"}),
        )
        .await;
    assert_eq!(s, 404);

    let events = hub.events(&sid).await;
    let resp = events.last().unwrap();
    assert_eq!(resp["type"], "approval.response");
    assert_eq!(resp["author"], json!({"kind": "user", "id": me["id"]}));
    assert_eq!(
        resp["payload"],
        json!({"request_id": "req-1", "option_id": "allow_session", "by": me["id"]})
    );
    hub.wait_session(&sid, "not waiting", |v| v["state"] == "idle")
        .await;

    // Expiry (SPEC §10.1): approval.cancel {timeout} and approval.response with the deny option.
    let soon = (Utc::now() + chrono::Duration::milliseconds(300)).to_rfc3339();
    w.event(agent_event(
        &sid,
        "approval.request",
        approval_payload("req-2", &soon),
    ))
    .await;
    let f = w.expect("approval.response").await;
    assert_eq!(
        f["payload"],
        json!({"session_id": sid, "request_id": "req-2", "option_id": "deny"})
    );
    w.reply(&f["id"], "ack", json!({})).await;
    let events = hub.events(&sid).await;
    let cancel = events.last().unwrap();
    assert_eq!(cancel["type"], "approval.cancel");
    assert_eq!(cancel["author"], json!({"kind": "system"}));
    assert_eq!(
        cancel["payload"],
        json!({"request_id": "req-2", "reason": "timeout"})
    );
    let (s, _) = hub
        .post(
            &format!("/api/sessions/{sid}/requests/req-2"),
            json!({"option_id": "allow"}),
        )
        .await;
    assert_eq!(s, 409);
    hub.wait_session(&sid, "idle", |v| v["state"] == "idle")
        .await;
    hub.finish().await;
}

/// An answer names its request by the id alone (SPEC §10.1): a worker's `approval.request` or
/// `clarify.request` whose id an open request of another kind of the session holds (a move or
/// a publication the owner is asked about) is not stored and opens nothing, and no request is
/// opened with the id of the worker's open one. A repeat of the same request is as before.
#[tokio::test]
async fn a_request_id_held_by_another_kind_opens_no_request() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("ids").await;
    ack_start(&mut w, &sid).await;
    let id = Uuid::parse_str(&sid).unwrap();
    let card = json!({"options": [
        {"id": "once", "label": "Allow", "canonical": "once"},
        {"id": "deny", "label": "Deny", "canonical": "deny"}]});
    let open = |request_id: &'static str| {
        let (db, card) = (hub.app.db.clone(), card.clone());
        async move {
            hqc_hub::db::open_request(&db, "move", id, request_id, &card, None, None)
                .await
                .unwrap()
        }
    };
    assert!(open("x1").await);

    let ack = w
        .event(agent_event(
            &sid,
            "approval.request",
            approval_payload("x1", "2099-01-01T00:00:00Z"),
        ))
        .await;
    assert!(ack["seq"].is_null(), "{ack}");
    let q = json!({"request_id": "x1", "questions": [{"id": "q1", "text": "Which?", "options": ["A", "B"]}]});
    let ack = w.event(agent_event(&sid, "clarify.request", q)).await;
    assert!(ack["seq"].is_null(), "{ack}");
    assert!(!hub
        .events(&sid)
        .await
        .iter()
        .any(|e| e["payload"]["request_id"] == "x1"));
    let kinds: Vec<String> = sqlx::query_scalar(
        "SELECT kind FROM pending_requests WHERE session_id = $1 AND request_id = 'x1'",
    )
    .bind(id)
    .fetch_all(&hub.app.db)
    .await
    .unwrap();
    assert_eq!(kinds, ["move"]);

    // The worker's open request keeps its id from another kind.
    let ev = agent_event(
        &sid,
        "approval.request",
        approval_payload("y1", "2099-01-01T00:00:00Z"),
    );
    let first = w.event(ev.clone()).await["seq"].as_u64().unwrap();
    assert!(!open("y1").await);
    // The same event again, and another card of the same request, as before.
    assert_eq!(w.event(ev).await["seq"].as_u64(), Some(first));
    let again = w
        .event(agent_event(
            &sid,
            "approval.request",
            approval_payload("y1", "2099-01-01T00:00:00Z"),
        ))
        .await;
    assert!(again["seq"].as_u64().unwrap() > first, "{again}");
    let (s, r) = hub
        .post(
            &format!("/api/sessions/{sid}/requests/y1"),
            json!({"option_id": "allow"}),
        )
        .await;
    assert_eq!(s, 200, "{r}");
    let f = w.expect("approval.response").await;
    assert_eq!(f["payload"]["request_id"], "y1");
    w.reply(&f["id"], "ack", json!({})).await;
    hub.finish().await;
}

/// Clarify: answer by id; after Stop an open one is the worker's to close, no empty answer goes
/// to it, and the worker's `clarify.cancel` closes it.
#[tokio::test]
async fn clarify_answer_and_cancel_after_stop() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("clarify").await;
    ack_start(&mut w, &sid).await;

    let q = json!({"request_id": "c-1", "questions": [{"id": "q1", "text": "Which?", "options": ["Hub", "Worker"]}]});
    w.event(agent_event(&sid, "clarify.request", q)).await;
    let (s, _) = hub
        .post(
            &format!("/api/sessions/{sid}/requests/c-1"),
            json!({"answers": {}}),
        )
        .await;
    assert_eq!(s, 400, "empty answers are reserved for cancellation");
    let (s, _) = hub
        .post(
            &format!("/api/sessions/{sid}/requests/c-1"),
            json!({"answers": {"q1": "Hub"}}),
        )
        .await;
    assert_eq!(s, 200);
    let f = w.expect("clarify.response").await;
    assert_eq!(
        f["payload"],
        json!({"session_id": sid, "request_id": "c-1", "answers": {"q1": "Hub"}})
    );
    w.reply(&f["id"], "ack", json!({})).await;

    let q = json!({"request_id": "c-2", "questions": [{"id": "q1", "text": "Sure?"}]});
    w.event(agent_event(&sid, "clarify.request", q)).await;
    let (s, r) = hub
        .post(&format!("/api/sessions/{sid}/stop"), json!({}))
        .await;
    assert_eq!((s, r["sent"].as_bool()), (200, Some(true)));
    w.expect("session.stop").await;
    w.event(agent_event(
        &sid,
        "clarify.cancel",
        json!({"request_id": "c-2", "reason": "stopped"}),
    ))
    .await;
    let events = hub.events(&sid).await;
    let cancel = events.last().unwrap();
    assert_eq!(cancel["type"], "clarify.cancel");
    assert_eq!(cancel["author"]["kind"], "agent");
    assert_eq!(
        cancel["payload"],
        json!({"request_id": "c-2", "reason": "stopped"})
    );
    hub.finish().await;
}

/// SPEC 0.180: `auto_approve` leaves a request only a person may answer (`human_only`) open
/// for the owner, and answers an ordinary one as before.
#[tokio::test]
async fn auto_approve_leaves_a_request_only_a_person_may_answer() {
    let hub = TestHub::start().await;
    let (_, me) = hub.get("/api/me").await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("human only").await;
    ack_start(&mut w, &sid).await;
    let (s, r) = hub
        .patch(
            &format!("/api/sessions/{sid}"),
            json!({"auto_approve": true}),
        )
        .await;
    assert_eq!(s, 200, "{r}");

    let mut only = approval_payload("req-h", "2099-01-01T00:00:00Z");
    only["human_only"] = json!(true);
    w.event(agent_event(&sid, "approval.request", only)).await;
    w.expect_silence(Duration::from_millis(300)).await;
    hub.wait_session(&sid, "waiting", |v| v["state"] == "waiting")
        .await;
    let (s, r) = hub
        .post(
            &format!("/api/sessions/{sid}/requests/req-h"),
            json!({"option_id": "allow"}),
        )
        .await;
    assert_eq!(s, 200, "{r}");
    let f = w.expect("approval.response").await;
    assert_eq!(f["payload"]["request_id"], "req-h");
    w.reply(&f["id"], "ack", json!({})).await;
    let events = hub.events(&sid).await;
    assert_eq!(events.last().unwrap()["payload"]["by"], me["id"]);

    // An ordinary request: answered by the hub before the event's `ack`.
    w.send(
        "event",
        json!({"event": agent_event(
            &sid,
            "approval.request",
            approval_payload("req-a", "2099-01-01T00:00:00Z"),
        )}),
    )
    .await;
    let mut frames = [w.recv().await, w.recv().await];
    frames.sort_by_key(|f| f["type"].as_str().unwrap_or("").to_string());
    assert_eq!(frames[0]["type"], "ack");
    assert_eq!(frames[1]["type"], "approval.response");
    assert_eq!(frames[1]["payload"]["option_id"], "allow");
    w.reply(&frames[1]["id"], "ack", json!({})).await;
    let events = hub.events(&sid).await;
    assert_eq!(events.last().unwrap()["payload"]["by"], "auto");
    hub.finish().await;
}

/// SPEC 0.180: an MCP server's request takes `action`: `decline` with no answers, `accept`
/// with none (a link's Done) or with answers; the frame and the event carry it. The agent's own
/// question takes only `decline` (SPEC 0.382).
#[tokio::test]
async fn an_mcp_servers_request_is_declined_or_done() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("mcp server asks").await;
    ack_start(&mut w, &sid).await;
    let path = |r: &str| format!("/api/sessions/{sid}/requests/{r}");

    let q = json!({"request_id": "c-1", "questions": [{"id": "q1", "text": "Which?", "options": ["Hub", "Worker"]}]});
    w.event(agent_event(&sid, "clarify.request", q)).await;
    for bad in [
        json!({"answers": {"q1": "Hub"}, "action": "accept"}),
        json!({"answers": {"q1": "Hub"}, "action": "decline"}),
        json!({"action": "snooze"}),
    ] {
        let (s, r) = hub.post(&path("c-1"), bad).await;
        assert_eq!(s, 400, "{r}");
    }
    let (s, r) = hub.post(&path("c-1"), json!({"action": "decline"})).await;
    assert_eq!(s, 200, "{r}");
    let f = w.expect("clarify.response").await;
    assert_eq!(
        f["payload"],
        json!({"session_id": sid, "request_id": "c-1", "answers": {}, "action": "decline"})
    );
    w.reply(&f["id"], "ack", json!({})).await;
    let events = hub.events(&sid).await;
    assert_eq!(
        events.last().unwrap()["payload"],
        json!({"request_id": "c-1", "answers": {}, "action": "decline"})
    );

    let link = |r: &str| {
        json!({"request_id": r, "questions": [], "server": "github",
               "message": "Sign in to GitHub", "url": "https://github.com/login/device"})
    };
    w.event(agent_event(&sid, "clarify.request", link("c-2")))
        .await;
    for bad in [
        json!({"action": "decline", "answers": {"1": "x"}}),
        json!({"action": "snooze"}),
        json!({"answers": {}}),
    ] {
        let (s, r) = hub.post(&path("c-2"), bad).await;
        assert_eq!(s, 400, "{r}");
    }
    let (s, r) = hub.post(&path("c-2"), json!({"action": "decline"})).await;
    assert_eq!(s, 200, "{r}");
    let f = w.expect("clarify.response").await;
    assert_eq!(
        f["payload"],
        json!({"session_id": sid, "request_id": "c-2", "answers": {}, "action": "decline"})
    );
    w.reply(&f["id"], "ack", json!({})).await;
    let events = hub.events(&sid).await;
    let resp = events.last().unwrap();
    assert_eq!(resp["type"], "clarify.response");
    assert_eq!(
        resp["payload"],
        json!({"request_id": "c-2", "answers": {}, "action": "decline"})
    );

    w.event(agent_event(&sid, "clarify.request", link("c-3")))
        .await;
    let (s, r) = hub.post(&path("c-3"), json!({"action": "accept"})).await;
    assert_eq!(s, 200, "{r}");
    let f = w.expect("clarify.response").await;
    assert_eq!(
        f["payload"],
        json!({"session_id": sid, "request_id": "c-3", "answers": {}, "action": "accept"})
    );
    w.reply(&f["id"], "ack", json!({})).await;
    hub.finish().await;
}

/// SPEC 0.180: the owner answers an MCP server's request.
#[tokio::test]
async fn the_owner_answers_an_mcp_servers_request() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("mcp server asks").await;
    ack_start(&mut w, &sid).await;
    let q = json!({"request_id": "c-1", "server": "deploy", "message": "Deploy the release?",
        "questions": [{"id": "1", "text": "To production?", "options": ["Yes", "No"]}]});
    w.event(agent_event(&sid, "clarify.request", q)).await;
    let sid_uuid: Uuid = sid.parse().unwrap();

    let (st, r) = hub
        .post(
            &format!("/api/sessions/{sid}/requests/c-1"),
            json!({"answers": {"1": "Yes"}, "action": "accept"}),
        )
        .await;
    assert_eq!(st, 200, "{r}");
    let f = w.expect("clarify.response").await;
    assert_eq!(
        f["payload"],
        json!({"session_id": sid, "request_id": "c-1", "answers": {"1": "Yes"}, "action": "accept"})
    );
    // #129: a server's form may ask for a token. The history keeps that it was answered, and
    // the frame kept for the worker forgets the answers once the worker has them.
    let kept: Value = sqlx::query_scalar(
        "SELECT payload FROM events WHERE session_id = $1 AND type = 'clarify.response'",
    )
    .bind(sid_uuid)
    .fetch_one(&hub.app.db)
    .await
    .unwrap();
    assert_eq!(
        kept,
        json!({"request_id": "c-1", "answers": {}, "action": "accept"})
    );
    w.reply(&f["id"], "ack", json!({})).await;
    let mut forgotten = false;
    for _ in 0..50 {
        let r: Value = sqlx::query_scalar(
            "SELECT result FROM pending_requests WHERE session_id = $1 AND request_id = 'c-1'",
        )
        .bind(sid_uuid)
        .fetch_one(&hub.app.db)
        .await
        .unwrap();
        if r["payload"]["answers"] == json!({}) {
            assert_eq!(r["payload"]["action"], "accept");
            forgotten = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(forgotten, "the delivered answers are forgotten");
    hub.finish().await;
}

/// A worker's cancel (the Claude Code adapter's for a request still open when the turn ends)
/// closes its request; sent again, it gets its `seq`. One for a request the hub closed already
/// (a stopped process's, which the hub cancels) is not stored a second time.
#[tokio::test]
async fn a_workers_cancel_closes_its_request_once() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("cancel").await;
    ack_start(&mut w, &sid).await;
    let far = "2099-01-01T00:00:00Z";

    w.event(agent_event(
        &sid,
        "approval.request",
        approval_payload("req-1", far),
    ))
    .await;
    hub.wait_session(&sid, "waiting", |v| v["state"] == "waiting")
        .await;
    let cancel = agent_event(
        &sid,
        "approval.cancel",
        json!({"request_id": "req-1", "reason": "stopped"}),
    );
    let seq = w.event(cancel.clone()).await["seq"].clone();
    assert!(seq.is_u64(), "{seq}");
    hub.wait_session(&sid, "idle", |v| v["state"] == "idle")
        .await;
    assert_eq!(w.event(cancel).await["seq"], seq);

    w.event(agent_event(
        &sid,
        "approval.request",
        approval_payload("req-2", far),
    ))
    .await;
    w.send(
        "session.state",
        json!({"session_id": sid, "process_state": "stopped", "locked_by": "none"}),
    )
    .await;
    w.expect("ack").await;
    w.expect("approval.response").await;
    let ack = w
        .event(agent_event(
            &sid,
            "approval.cancel",
            json!({"request_id": "req-2", "reason": "stopped"}),
        ))
        .await;
    assert!(ack["seq"].is_null(), "{ack}");
    let cancels: Vec<(Value, Value)> = hub
        .events(&sid)
        .await
        .iter()
        .filter(|e| e["type"] == "approval.cancel")
        .map(|e| {
            (
                e["payload"]["request_id"].clone(),
                e["author"]["kind"].clone(),
            )
        })
        .collect();
    assert_eq!(
        cancels,
        [
            (json!("req-1"), json!("agent")),
            (json!("req-2"), json!("system"))
        ]
    );
    hub.finish().await;
}

/// SPEC §8.1 (0.161): Stop spares background subagents, so it leaves the runtime's open
/// requests to the worker, which cancels those of the interrupted turn and keeps a background
/// subagent's: nothing answers this one, and the owner still can. With no worker connected the
/// hub cancels them, as before.
#[tokio::test]
async fn stop_leaves_the_runtimes_requests_to_the_worker() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("stop").await;
    ack_start(&mut w, &sid).await;
    let far = "2099-01-01T00:00:00Z";
    w.event(agent_event(
        &sid,
        "approval.request",
        approval_payload("req-1", far),
    ))
    .await;
    let (s, r) = hub
        .post(&format!("/api/sessions/{sid}/stop"), json!({}))
        .await;
    assert_eq!((s, r["sent"].as_bool()), (200, Some(true)));
    let stop = w.expect("session.stop").await;
    w.reply(&stop["id"], "ack", json!({})).await;
    w.expect_silence(Duration::from_millis(300)).await;
    let (s, v) = hub
        .post(
            &format!("/api/sessions/{sid}/requests/req-1"),
            json!({"option_id": "allow"}),
        )
        .await;
    assert_eq!(s, 200, "{v}");
    let f = w.expect("approval.response").await;
    assert_eq!(f["payload"]["option_id"], "allow");
    w.reply(&f["id"], "ack", json!({})).await;

    w.event(agent_event(
        &sid,
        "approval.request",
        approval_payload("req-2", far),
    ))
    .await;
    w.close().await;
    hub.wait_session(&sid, "worker_offline", |v| v["state"] == "worker_offline")
        .await;
    let (s, r) = hub
        .post(&format!("/api/sessions/{sid}/stop"), json!({}))
        .await;
    assert_eq!((s, r["sent"].as_bool()), (200, Some(false)));
    let events = hub.events(&sid).await;
    let cancel = events.last().unwrap();
    assert_eq!(
        (cancel["type"].as_str(), &cancel["payload"]),
        (
            Some("approval.cancel"),
            &json!({"request_id": "req-2", "reason": "stopped"})
        )
    );
    hub.finish().await;
}

/// A worker's cancel closes its request in the transaction that stores it: when storing it
/// fails (here a trigger refuses it, as a database lost between the two would), the request
/// stays open and the worker's resend of the same event stores it and closes the request.
#[tokio::test]
async fn a_workers_cancel_not_stored_leaves_its_request_open() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("cancel").await;
    ack_start(&mut w, &sid).await;
    w.event(agent_event(
        &sid,
        "approval.request",
        approval_payload("req-1", "2099-01-01T00:00:00Z"),
    ))
    .await;
    hub.wait_session(&sid, "waiting", |v| v["state"] == "waiting")
        .await;
    sqlx::raw_sql(
        "CREATE FUNCTION refuse_cancel() RETURNS trigger LANGUAGE plpgsql AS
           $$ BEGIN RAISE EXCEPTION 'refused by the test'; END $$;
         CREATE TRIGGER refuse_cancel BEFORE INSERT ON events FOR EACH ROW
           WHEN (NEW.type = 'approval.cancel') EXECUTE FUNCTION refuse_cancel();",
    )
    .execute(&hub.app.db)
    .await
    .unwrap();
    let open = || async {
        sqlx::query_scalar::<_, bool>(
            "SELECT closed_at IS NULL FROM pending_requests WHERE request_id = 'req-1'",
        )
        .fetch_one(&hub.app.db)
        .await
        .unwrap()
    };
    let cancel = agent_event(
        &sid,
        "approval.cancel",
        json!({"request_id": "req-1", "reason": "stopped"}),
    );
    w.send("event", json!({ "event": cancel.clone() })).await;
    let e = w.expect("error").await;
    assert_eq!(e["payload"]["retryable"], true, "{e}");
    assert!(open().await);

    sqlx::raw_sql("DROP TRIGGER refuse_cancel ON events")
        .execute(&hub.app.db)
        .await
        .unwrap();
    let ack = w.event(cancel).await;
    assert!(ack["seq"].is_u64(), "{ack}");
    assert!(!open().await);
    hub.wait_session(&sid, "idle", |v| v["state"] == "idle")
        .await;
    hub.finish().await;
}

/// An answer given while the worker is offline reaches it after hello.
#[tokio::test]
async fn answer_while_offline_is_delivered_after_hello() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("offline answer").await;
    ack_start(&mut w, &sid).await;
    w.event(agent_event(
        &sid,
        "approval.request",
        approval_payload("req-9", "2099-01-01T00:00:00Z"),
    ))
    .await;
    w.close().await;
    hub.wait_session(&sid, "worker_offline", |v| v["state"] == "worker_offline")
        .await;
    let (s, _) = hub
        .post(
            &format!("/api/sessions/{sid}/requests/req-9"),
            json!({"option_id": "allow"}),
        )
        .await;
    assert_eq!(s, 200);

    // Same boot_id: the worker still holds the request; session.start comes first.
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let st = ack_start(&mut w, &sid).await;
    assert_eq!(st["payload"]["mode"], "resume");
    let f = w.expect("approval.response").await;
    assert_eq!(f["payload"]["option_id"], "allow");
    w.reply(&f["id"], "ack", json!({})).await;
    w.expect_silence(Duration::from_millis(200)).await;
    hub.finish().await;
}

/// SPEC §5.3: `session.start.has_history` once the session's feed has an `agent.message`, so
/// the worker can tell a lost transcript from a session that never talked.
#[tokio::test]
async fn session_start_says_when_the_session_has_talked() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("history").await;
    let st = ack_start(&mut w, &sid).await;
    assert!(st["payload"].get("has_history").is_none(), "{st}");
    w.event(agent_event(
        &sid,
        "agent.message",
        json!({"text": "Hi.", "final": true}),
    ))
    .await;

    w.close().await;
    hub.wait_session(&sid, "worker_offline", |v| v["state"] == "worker_offline")
        .await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let (s, _) = hub
        .post(
            &format!("/api/sessions/{sid}/input"),
            json!({"text": "go on"}),
        )
        .await;
    assert_eq!(s, 201);
    let st = ack_start(&mut w, &sid).await;
    assert_eq!(st["payload"]["has_history"], true, "{st}");
    hub.finish().await;
}

/// SPEC §5.2, §17.3: a reconnect with the same boot_id keeps an open approval; a new
/// boot_id (worker restart) cancels it with `worker_restart`, without a frame, and loses the
/// turn.
#[tokio::test]
async fn boot_id_tells_restart_from_reconnect() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("boot").await;
    let st = ack_start(&mut w, &sid).await;
    assert_eq!(st["payload"]["mode"], "new");
    let (s, r) = hub
        .post(&format!("/api/sessions/{sid}/input"), json!({"text": "go"}))
        .await;
    assert_eq!(s, 201);
    let eid = r["event"]["event_id"].clone();
    let si = w.expect("session.input").await;
    w.reply(&si["id"], "ack", json!({"event_id": eid})).await;
    w.event(agent_event(
        &sid,
        "approval.request",
        approval_payload("req-b", "2099-01-01T00:00:00Z"),
    ))
    .await;
    hub.wait_session(&sid, "waiting", |v| v["state"] == "waiting")
        .await;

    // Connection drop, same process: nothing is cancelled, the session is restarted.
    w.close().await;
    hub.wait_session(&sid, "worker_offline", |v| v["state"] == "worker_offline")
        .await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let st = ack_start(&mut w, &sid).await;
    assert_eq!(st["payload"]["mode"], "resume");
    w.expect_silence(Duration::from_millis(300)).await;
    hub.wait_session(&sid, "still waiting", |v| v["state"] == "waiting")
        .await;
    let events = hub.events(&sid).await;
    assert!(
        !events.iter().any(|e| e["type"] == "approval.cancel"
            || e["type"] == "system" && e["payload"]["code"] == "turn_lost"),
        "reconnect must not cancel: {events:?}"
    );

    // A new boot_id: the worker restarted.
    w.close().await;
    hub.wait_session(&sid, "worker_offline", |v| v["state"] == "worker_offline")
        .await;
    let (mut w, _) = FakeWorker::online_boot(&hub, &token, WS_PATH, Uuid::new_v4()).await;
    // No open request left, so no deny frame; the cut turn is told to the agent (SPEC 0.256),
    // which the start delivers.
    let st = ack_start(&mut w, &sid).await;
    assert_eq!(st["payload"]["mode"], "resume");
    let note = w.expect("session.input").await;
    assert!(
        note["payload"]["text"]
            .as_str()
            .unwrap()
            .contains("It cut the turn you were in"),
        "{note}"
    );
    let events = hub
        .wait_events(&sid, "turn_lost", |es| {
            es.iter()
                .any(|e| e["type"] == "system" && e["payload"]["code"] == "turn_lost")
        })
        .await;
    let cancel = events
        .iter()
        .find(|e| e["type"] == "approval.cancel")
        .expect("approval.cancel");
    assert_eq!(
        cancel["payload"],
        json!({"request_id": "req-b", "reason": "worker_restart"})
    );
    let (s, _) = hub
        .post(
            &format!("/api/sessions/{sid}/requests/req-b"),
            json!({"option_id": "allow"}),
        )
        .await;
    assert_eq!(s, 409, "the cancelled request is closed");
    hub.finish().await;
}

/// SPEC §5.2: the input ack bypasses the worker's outbox and can arrive after the final
/// answer of its turn; the turn must not be reopened.
#[tokio::test]
async fn late_input_ack_does_not_reopen_the_turn() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("late ack").await;
    ack_start(&mut w, &sid).await;
    let (_, r) = hub
        .post(&format!("/api/sessions/{sid}/input"), json!({"text": "hi"}))
        .await;
    let eid = r["event"]["event_id"].clone();
    let si = w.expect("session.input").await;
    w.event(agent_event(
        &sid,
        "agent.message",
        json!({"text": "done", "final": true, "in_reply_to": eid}),
    ))
    .await;
    w.reply(&si["id"], "ack", json!({"event_id": eid})).await;
    let v = hub
        .wait_session(&sid, "delivered", |v| v["queue_len"] == 0)
        .await;
    assert_eq!(v["state"], "idle", "{v}");
    hub.finish().await;
}

/// SPEC §17.1: a turn the runtime starts by itself (Claude Code after a background task's end)
/// has no input whose `ack` opens it; the worker's `status running` does while the agent's
/// process runs, and `status idle` closes it. SPEC §17.3: the same event sent again from the
/// outbox of a restarted worker, after its `hello` stopped the session, opens none.
#[tokio::test]
async fn a_worker_status_running_opens_a_turn() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("own turn").await;
    ack_start(&mut w, &sid).await;
    w.send(
        "session.state",
        json!({"session_id": sid, "process_state": "running", "locked_by": "hqc"}),
    )
    .await;
    w.expect("ack").await;
    assert_eq!(hub.session(&sid).await["state"], "idle");
    w.event(agent_event(&sid, "status", json!({"state": "running"})))
        .await;
    assert_eq!(hub.session(&sid).await["state"], "running");
    w.event(agent_event(&sid, "status", json!({"state": "idle"})))
        .await;
    assert_eq!(hub.session(&sid).await["state"], "idle");

    // A new boot_id: the worker restarted; its outbox sends a `status running` again.
    w.close().await;
    hub.wait_session(&sid, "worker_offline", |v| v["state"] == "worker_offline")
        .await;
    let (mut w, _) = FakeWorker::online_boot(&hub, &token, WS_PATH, Uuid::new_v4()).await;
    hub.wait_session(&sid, "stopped", |v| {
        v["agent"]["process_state"] == "stopped"
    })
    .await;
    w.event(agent_event(&sid, "status", json!({"state": "running"})))
        .await;
    assert_eq!(hub.session(&sid).await["state"], "idle");
    hub.finish().await;
}

/// SPEC §5.2: after hello the hub sends session.start (mode resume) and only after its ack
/// the pending input, in seq order.
#[tokio::test]
async fn session_start_precedes_input_after_hello() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("order").await;
    ack_start(&mut w, &sid).await;
    w.close().await;
    hub.wait_session(&sid, "worker_offline", |v| v["state"] == "worker_offline")
        .await;
    let mut ids = vec![];
    for text in ["one", "two"] {
        let (s, r) = hub
            .post(&format!("/api/sessions/{sid}/input"), json!({"text": text}))
            .await;
        assert_eq!(s, 201);
        ids.push(r["event"]["event_id"].clone());
    }

    // A restarted worker (new boot_id) still gets its pending input, after session.start.
    let (mut w, _) = FakeWorker::online_boot(&hub, &token, WS_PATH, Uuid::new_v4()).await;
    let st = w.expect("session.start").await;
    assert_eq!(st["payload"]["mode"], "resume");
    w.expect_silence(Duration::from_millis(200)).await;
    w.reply(&st["id"], "ack", json!({})).await;
    for id in &ids {
        let si = w.expect("session.input").await;
        assert_eq!(&si["payload"]["event_id"], id);
    }
    hub.finish().await;
}

/// SPEC §5: an answer the worker sends after reconnecting, under the id of a frame of its
/// earlier connection (an input it held until the agent took it), is no answer to a frame of
/// the new one. With ids counted from 1 on each connection, the held input here went out as the
/// fourth frame of the first connection (after `fs.stat`, `mirror.set` and the first start),
/// and the new connection's first four frames are the starts of the four sessions with input
/// pending: the ack matched one of them, and the hub sent that session's input before the
/// worker had started it.
#[tokio::test]
async fn an_answer_to_an_earlier_connection_answers_no_frame_of_the_new_one() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let a = hub.create_session("held").await;
    ack_start(&mut w, &a).await;
    let (s, r) = hub
        .post(&format!("/api/sessions/{a}/input"), json!({"text": "one"}))
        .await;
    assert_eq!(s, 201, "{r}");
    let x = r["event"]["event_id"].clone();
    // Held, not acknowledged, when the connection goes.
    let held = w.expect("session.input").await;
    assert_eq!(held["payload"]["event_id"], x);
    let mut others = vec![];
    for title in ["b", "c", "d"] {
        let sid = hub.create_session(title).await;
        ack_start(&mut w, &sid).await;
        others.push(sid);
    }
    w.close().await;
    hub.wait_session(&a, "worker_offline", |v| v["state"] == "worker_offline")
        .await;
    let mut want = vec![x.clone()];
    for sid in &others {
        let (s, r) = hub
            .post(
                &format!("/api/sessions/{sid}/input"),
                json!({"text": "two"}),
            )
            .await;
        assert_eq!(s, 201, "{r}");
        want.push(r["event"]["event_id"].clone());
    }

    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let mut starts = vec![];
    for _ in 0..4 {
        starts.push(w.expect("session.start").await);
    }
    // The agent takes the held input now: its ack goes under the old frame's id.
    w.reply(&held["id"], "ack", json!({"event_id": x})).await;
    // No start is acknowledged yet, so no input may come.
    w.expect_silence(Duration::from_millis(300)).await;
    for st in &starts {
        w.reply(&st["id"], "ack", json!({})).await;
    }
    let mut got = vec![];
    for _ in 0..4 {
        got.push(w.expect("session.input").await["payload"]["event_id"].clone());
    }
    got.sort_by_key(|v| v.as_str().unwrap().to_string());
    want.sort_by_key(|v| v.as_str().unwrap().to_string());
    assert_eq!(got, want);
    hub.finish().await;
}

/// 5. after_seq gives only newer events; agent.delta reaches the client without seq and is
/// not stored.
#[tokio::test]
async fn after_seq_and_delta() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("stream").await;
    ack_start(&mut w, &sid).await;
    w.event(agent_event(&sid, "agent.thinking", json!({"text": "a"})))
        .await;
    w.event(agent_event(&sid, "agent.thinking", json!({"text": "b"})))
        .await;

    let mut c = FakeClient::connect(&hub).await;
    let backlog = c.subscribe(&sid, 2).await;
    assert_eq!(backlog.len(), 1);
    assert_eq!(backlog[0]["seq"], 3);
    assert_eq!(backlog[0]["payload"]["text"], "b");

    let delta = agent_event(&sid, "agent.delta", json!({"text": "Runn"}));
    let a = w.event(delta.clone()).await;
    assert_eq!(
        a,
        json!({"event_id": delta["event_id"]}),
        "no seq for agent.delta"
    );
    let live = c.until("event").await["event"].clone();
    assert_eq!(live, delta);
    assert!(live.get("seq").is_none());

    w.event(agent_event(
        &sid,
        "agent.message",
        json!({"text": "Running", "final": false}),
    ))
    .await;
    let live = c.until("event").await["event"].clone();
    assert_eq!(live["seq"], 4);

    let events = hub.events(&sid).await;
    assert_eq!(events.len(), 4);
    assert!(events.iter().all(|e| e["type"] != "agent.delta"));
    let (_, page) = hub
        .get(&format!("/api/sessions/{sid}/events?after_seq=2&limit=1"))
        .await;
    let page = page["events"].as_array().unwrap();
    assert_eq!((page.len(), page[0]["seq"].as_i64()), (1, Some(3)));
    hub.finish().await;
}

/// A client that subscribes mid-answer gets the text written so far as one `agent.delta`,
/// then only the deltas after it; the answer stored ends the text (SPEC §6).
#[tokio::test]
async fn subscribe_mid_answer_gets_the_text_so_far() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("stream").await;
    ack_start(&mut w, &sid).await;
    for t in ["Hello ", "world"] {
        w.event(agent_event(&sid, "agent.delta", json!({"text": t})))
            .await;
    }

    let mut c = FakeClient::connect(&hub).await;
    let backlog = c.subscribe(&sid, 0).await;
    let copy = backlog.last().unwrap();
    assert_eq!(copy["type"], "agent.delta");
    assert!(copy.get("seq").is_none());
    assert_eq!(copy["payload"]["text"], "Hello world");

    w.event(agent_event(&sid, "agent.delta", json!({"text": ", how"})))
        .await;
    let live = c.until("event").await["event"].clone();
    assert_eq!(live["payload"]["text"], ", how");

    w.event(agent_event(
        &sid,
        "agent.message",
        json!({"text": "Hello world, how", "final": false}),
    ))
    .await;
    assert_eq!(c.until("event").await["event"]["type"], "agent.message");
    let mut late = FakeClient::connect(&hub).await;
    let backlog = late.subscribe(&sid, 0).await;
    assert!(backlog.iter().all(|e| e["type"] != "agent.delta"));
    hub.finish().await;
}

/// A client that subscribes mid-thinking gets the thinking written so far as one `agent.delta`
/// with `thinking`; the thinking stored ends it, and the answer's text after it is a text of
/// its own (SPEC §6).
#[tokio::test]
async fn subscribe_mid_thinking_gets_the_thinking_so_far() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("think").await;
    ack_start(&mut w, &sid).await;
    for t in ["Checking ", "the tests"] {
        w.event(agent_event(
            &sid,
            "agent.delta",
            json!({"text": t, "thinking": true}),
        ))
        .await;
    }

    let mut c = FakeClient::connect(&hub).await;
    let backlog = c.subscribe(&sid, 0).await;
    let copies: Vec<_> = backlog
        .iter()
        .filter(|e| e["type"] == "agent.delta")
        .collect();
    assert_eq!(copies.len(), 1, "{backlog:?}");
    assert!(copies[0].get("seq").is_none());
    assert_eq!(
        copies[0]["payload"],
        json!({"text": "Checking the tests", "thinking": true})
    );

    w.event(agent_event(
        &sid,
        "agent.thinking",
        json!({"text": "Checking the tests"}),
    ))
    .await;
    assert_eq!(c.until("event").await["event"]["type"], "agent.thinking");
    w.event(agent_event(&sid, "agent.delta", json!({"text": "Done"})))
        .await;
    let mut late = FakeClient::connect(&hub).await;
    let backlog = late.subscribe(&sid, 0).await;
    let copies: Vec<_> = backlog
        .iter()
        .filter(|e| e["type"] == "agent.delta")
        .collect();
    assert_eq!(copies.len(), 1, "{backlog:?}");
    assert_eq!(copies[0]["payload"], json!({"text": "Done"}));
    hub.finish().await;
}

/// The thinking being written ends with its turn and with its worker's connection, as the
/// answer's text does (SPEC §6): a client that subscribes after gets no copy of it.
#[tokio::test]
async fn the_thinking_ends_with_the_turn_and_the_worker() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("think").await;
    ack_start(&mut w, &sid).await;
    let thinking = json!({"text": "Checking", "thinking": true});
    w.event(agent_event(&sid, "agent.delta", thinking.clone()))
        .await;
    w.event(agent_event(&sid, "status", json!({"state": "idle"})))
        .await;
    let mut late = FakeClient::connect(&hub).await;
    let backlog = late.subscribe(&sid, 0).await;
    assert!(
        backlog.iter().all(|e| e["type"] != "agent.delta"),
        "{backlog:?}"
    );

    w.event(agent_event(&sid, "agent.delta", thinking)).await;
    w.close().await;
    hub.wait_session(&sid, "worker_offline", |v| v["state"] == "worker_offline")
        .await;
    // The hub ends the texts of the worker's sessions after it marks the worker offline.
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        let mut late = FakeClient::connect(&hub).await;
        let backlog = late.subscribe(&sid, 0).await;
        if backlog.iter().all(|e| e["type"] != "agent.delta") {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the thinking outlived its worker: {backlog:?}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    hub.finish().await;
}

/// With both the thinking and the answer's text open, a client that subscribes gets a copy of
/// each, the thinking first (SPEC §6).
#[tokio::test]
async fn subscribe_gets_the_thinking_before_the_text() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("think").await;
    ack_start(&mut w, &sid).await;
    w.event(agent_event(&sid, "agent.delta", json!({"text": "Writ"})))
        .await;
    w.event(agent_event(
        &sid,
        "agent.delta",
        json!({"text": "Checking", "thinking": true}),
    ))
    .await;
    let mut c = FakeClient::connect(&hub).await;
    let backlog = c.subscribe(&sid, 0).await;
    let copies: Vec<_> = backlog
        .iter()
        .filter(|e| e["type"] == "agent.delta")
        .map(|e| e["payload"].clone())
        .collect();
    assert_eq!(
        copies,
        [
            json!({"text": "Checking", "thinking": true}),
            json!({"text": "Writ"})
        ]
    );
    hub.finish().await;
}

/// SPEC §6: an input stored while the agent's text is being written has
/// `payload.during_text`, so clients show it under that text; once the text is stored, the next
/// input has none.
#[tokio::test]
async fn an_input_during_the_answer_text_is_marked() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("during").await;
    ack_start(&mut w, &sid).await;
    w.event(agent_event(&sid, "agent.delta", json!({"text": "Writ"})))
        .await;
    let (s, r) = hub
        .post(
            &format!("/api/sessions/{sid}/input"),
            json!({"text": "meanwhile"}),
        )
        .await;
    assert_eq!(s, 201);
    let during = r["event"]["event_id"].clone();
    let si = w.expect("session.input").await;
    w.reply(&si["id"], "ack", json!({"event_id": during})).await;
    w.event(agent_event(
        &sid,
        "agent.message",
        json!({"text": "Writing", "final": false}),
    ))
    .await;
    let (s, r) = hub
        .post(
            &format!("/api/sessions/{sid}/input"),
            json!({"text": "after"}),
        )
        .await;
    assert_eq!(s, 201);
    let after = r["event"]["event_id"].clone();
    let events = hub.events(&sid).await;
    let stored = |id: &Value| events.iter().find(|e| &e["event_id"] == id).unwrap();
    assert_eq!(stored(&during)["payload"]["during_text"], true);
    assert!(
        stored(&after)["payload"].get("during_text").is_none(),
        "{}",
        stored(&after)
    );
    hub.finish().await;
}

/// SPEC §6: so does an input stored while the agent's thinking is being written; once the
/// thinking is stored, the next input has none.
#[tokio::test]
async fn an_input_during_the_thinking_is_marked() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("during").await;
    ack_start(&mut w, &sid).await;
    w.event(agent_event(
        &sid,
        "agent.delta",
        json!({"text": "Checking", "thinking": true}),
    ))
    .await;
    let (s, r) = hub
        .post(
            &format!("/api/sessions/{sid}/input"),
            json!({"text": "meanwhile"}),
        )
        .await;
    assert_eq!(s, 201);
    let during = r["event"]["event_id"].clone();
    let si = w.expect("session.input").await;
    w.reply(&si["id"], "ack", json!({"event_id": during})).await;
    w.event(agent_event(
        &sid,
        "agent.thinking",
        json!({"text": "Checking"}),
    ))
    .await;
    let (s, r) = hub
        .post(
            &format!("/api/sessions/{sid}/input"),
            json!({"text": "after"}),
        )
        .await;
    assert_eq!(s, 201);
    let after = r["event"]["event_id"].clone();
    let events = hub.events(&sid).await;
    let stored = |id: &Value| events.iter().find(|e| &e["event_id"] == id).unwrap();
    assert_eq!(stored(&during)["payload"]["during_text"], true);
    assert!(
        stored(&after)["payload"].get("during_text").is_none(),
        "{}",
        stored(&after)
    );
    hub.finish().await;
}

/// SPEC §4, §6 (0.161): an `agent.delta` with `reset: true` (the runtime abandoned the attempt
/// that wrote the text) drops the text so far: the subscriber gets it, a client that subscribes
/// after it gets no copy, and an input stored after it is not marked `during_text`.
#[tokio::test]
async fn a_reset_delta_drops_the_text_so_far() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("reset").await;
    ack_start(&mut w, &sid).await;
    let mut c = FakeClient::connect(&hub).await;
    c.subscribe(&sid, 0).await;
    w.event(agent_event(&sid, "agent.delta", json!({"text": "Let me"})))
        .await;
    assert_eq!(c.until("event").await["event"]["payload"]["text"], "Let me");
    let reset = agent_event(&sid, "agent.delta", json!({"text": "", "reset": true}));
    w.event(reset.clone()).await;
    assert_eq!(c.until("event").await["event"], reset);

    let mut late = FakeClient::connect(&hub).await;
    let backlog = late.subscribe(&sid, 0).await;
    assert!(
        backlog.iter().all(|e| e["type"] != "agent.delta"),
        "{backlog:?}"
    );
    let (s, r) = hub
        .post(
            &format!("/api/sessions/{sid}/input"),
            json!({"text": "meanwhile"}),
        )
        .await;
    assert_eq!(s, 201);
    let input = r["event"]["event_id"].clone();
    let events = hub.events(&sid).await;
    let stored = events.iter().find(|e| e["event_id"] == input).unwrap();
    assert!(stored["payload"].get("during_text").is_none(), "{stored}");
    hub.finish().await;
}

/// SPEC §4, §6 (0.208): the reset drops the thinking being written with the answer's text: a
/// client that subscribes after it gets a copy of neither, and an input stored after it is not
/// marked `during_text`.
#[tokio::test]
async fn a_reset_delta_drops_the_thinking_so_far() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("reset").await;
    ack_start(&mut w, &sid).await;
    w.event(agent_event(&sid, "agent.delta", json!({"text": "Let me"})))
        .await;
    w.event(agent_event(
        &sid,
        "agent.delta",
        json!({"text": "Checking", "thinking": true}),
    ))
    .await;
    let mut c = FakeClient::connect(&hub).await;
    let backlog = c.subscribe(&sid, 0).await;
    let copies = backlog
        .iter()
        .filter(|e| e["type"] == "agent.delta")
        .count();
    assert_eq!(copies, 2, "{backlog:?}");
    let reset = agent_event(&sid, "agent.delta", json!({"text": "", "reset": true}));
    w.event(reset.clone()).await;
    assert_eq!(c.until("event").await["event"], reset);

    let mut late = FakeClient::connect(&hub).await;
    let backlog = late.subscribe(&sid, 0).await;
    assert!(
        backlog.iter().all(|e| e["type"] != "agent.delta"),
        "{backlog:?}"
    );
    let (s, r) = hub
        .post(
            &format!("/api/sessions/{sid}/input"),
            json!({"text": "meanwhile"}),
        )
        .await;
    assert_eq!(s, 201);
    let input = r["event"]["event_id"].clone();
    let events = hub.events(&sid).await;
    let stored = events.iter().find(|e| e["event_id"] == input).unwrap();
    assert!(stored["payload"].get("during_text").is_none(), "{stored}");
    hub.finish().await;
}

/// SPEC §6 (0.179): a `retraction` ends the text being written, as a stored answer does: the
/// runtime took back the answer it was streaming, and no `agent.message` comes for it.
#[tokio::test]
async fn a_retraction_ends_the_answer_text() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("retracted").await;
    ack_start(&mut w, &sid).await;
    w.event(agent_event(
        &sid,
        "agent.delta",
        json!({"text": "I can't help"}),
    ))
    .await;
    w.event(agent_event(
        &sid,
        "retraction",
        json!({"event_ids": [Uuid::now_v7()]}),
    ))
    .await;
    let (s, r) = hub
        .post(
            &format!("/api/sessions/{sid}/input"),
            json!({"text": "after"}),
        )
        .await;
    assert_eq!(s, 201, "{r}");
    assert!(r["event"]["payload"].get("during_text").is_none(), "{r}");
    hub.finish().await;
}

/// SPEC §4 (0.179): a `retraction` hides only the agent's own output in its session: of the ids
/// it names, the hub keeps that of its session's `agent.message` and drops those of a person's
/// message, of another session's answer and of no event.
#[tokio::test]
async fn a_retraction_hides_only_the_agents_output() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let other = hub.create_session("other").await;
    ack_start(&mut w, &other).await;
    let theirs = agent_event(
        &other,
        "agent.message",
        json!({"text": "theirs", "final": true}),
    );
    w.event(theirs.clone()).await;
    let sid = hub.create_session("retracted").await;
    ack_start(&mut w, &sid).await;
    let (s, r) = hub
        .post(
            &format!("/api/sessions/{sid}/input"),
            json!({"text": "mine"}),
        )
        .await;
    assert_eq!(s, 201, "{r}");
    let input = r["event"]["event_id"].clone();
    let si = w.expect("session.input").await;
    w.reply(&si["id"], "ack", json!({"event_id": input})).await;
    let refused = agent_event(
        &sid,
        "agent.message",
        json!({"text": "refused", "final": true}),
    );
    w.event(refused.clone()).await;
    w.event(agent_event(
        &sid,
        "retraction",
        json!({"event_ids": [input, theirs["event_id"], refused["event_id"], Uuid::now_v7()]}),
    ))
    .await;
    let events = hub.events(&sid).await;
    let retraction = events.iter().find(|e| e["type"] == "retraction").unwrap();
    assert_eq!(
        retraction["payload"],
        json!({"event_ids": [refused["event_id"]]})
    );
    hub.finish().await;
}

/// Web Push on approval.request when nobody watches; no push while a client is subscribed.
#[tokio::test]
async fn push_only_without_live_subscription() {
    let hub = TestHub::start().await;
    let (s, v) = hub.get("/api/push/vapid").await;
    assert_eq!(
        (s, v["public_key"].as_str()),
        (200, Some("test-vapid-public-key"))
    );
    let (s, _) = hub
        .post(
            "/api/push/subscribe",
            json!({"endpoint": "https://fcm.googleapis.com/fcm/send/sub-1", "expirationTime": null,
                   "keys": {"p256dh": "k", "auth": "a"}}),
        )
        .await;
    assert_eq!(s, 201);
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("push").await;
    ack_start(&mut w, &sid).await;

    w.event(agent_event(
        &sid,
        "approval.request",
        approval_payload("req-1", "2099-01-01T00:00:00Z"),
    ))
    .await;
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        if !hub.push.sent.lock().unwrap().is_empty() {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "no push");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    {
        let sent = hub.push.sent.lock().unwrap();
        assert_eq!(sent[0].0, "https://fcm.googleapis.com/fcm/send/sub-1");
        // SPEC §16: {session_id, type, title?, body?, tag?, payload?}, payload = the event.
        let m: hqc_proto::api::PushMessage = serde_json::from_value(sent[0].1.clone()).unwrap();
        assert_eq!(m.kind, "approval.request");
        assert_eq!(m.session_id.to_string(), sid);
        assert_eq!(m.tag.as_deref(), Some(format!("{sid}:req-1").as_str()));
        let ev = m.payload.expect("the event fits");
        assert_eq!(ev["type"], "approval.request");
        assert_eq!(ev["payload"]["request_id"], "req-1");
        assert!(ev["seq"].is_u64());
    }

    let mut c = FakeClient::connect(&hub).await;
    c.subscribe(&sid, 0).await;
    w.event(agent_event(
        &sid,
        "agent.message",
        json!({"text": "done", "final": true}),
    ))
    .await;
    c.until("event").await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(hub.push.sent.lock().unwrap().len(), 1);
    hub.finish().await;
}

/// SPEC §6: a delivery change reaches the subscriber as a `delivery` frame (the event is not
/// re-sent); unread counts the final agent.message but not the intermediate one; REST and
/// summary shapes are the hqc-proto types.
#[tokio::test]
async fn delivery_frame_unread_and_shapes() {
    use hqc_proto::{
        api::{EventPage, InputResponse, Session, SessionList},
        client_frame::ServerFrame,
    };
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("shapes").await;
    ack_start(&mut w, &sid).await;
    let mut c = FakeClient::connect(&hub).await;
    c.subscribe(&sid, 0).await;

    let (s, r) = hub
        .post(
            &format!("/api/sessions/{sid}/input"),
            json!({"text": "hi", "client_op_id": "op-shapes"}),
        )
        .await;
    assert_eq!(s, 201);
    let r: InputResponse = serde_json::from_value(r).unwrap();
    let input_id = r.event["event_id"].clone();
    let echo = c.until("event").await;
    assert_eq!(echo["event"], r.event, "the echo is the stored event");
    let si = w.expect("session.input").await;
    w.reply(&si["id"], "ack", json!({"event_id": input_id}))
        .await;
    let d = c.until("delivery").await;
    match serde_json::from_value::<ServerFrame>(d.clone()).unwrap() {
        ServerFrame::Delivery {
            event_id,
            seq,
            delivery,
            delivered_at,
            ..
        } => {
            assert_eq!(event_id.to_string(), input_id.as_str().unwrap());
            assert_eq!(Some(seq), r.event["seq"].as_u64());
            assert_eq!(delivery, hqc_proto::event::Delivery::Delivered);
            assert!(delivered_at.is_some());
        }
        other => panic!("not a delivery frame: {other:?}"),
    }

    let read = hub.session(&sid).await["last_seq"].as_i64().unwrap();
    hub.put(
        &format!("/api/sessions/{sid}/read_cursor"),
        json!({"last_read_seq": read}),
    )
    .await;
    for fin in [false, true] {
        w.event(agent_event(
            &sid,
            "agent.message",
            json!({"text": "x", "final": fin, "in_reply_to": input_id}),
        ))
        .await;
    }
    let v: Session = serde_json::from_value(
        hub.wait_session(&sid, "idle", |v| v["state"] == "idle")
            .await,
    )
    .unwrap();
    assert_eq!(v.unread, 1, "only the final agent.message is unread");

    let pid = hub.personal_project().await;
    let (_, list) = hub.get(&format!("/api/projects/{pid}/sessions")).await;
    let list: SessionList = serde_json::from_value(list).unwrap();
    assert_eq!(list.sessions[0].summary(), v.summary());
    let (_, page) = hub.get(&format!("/api/sessions/{sid}/events")).await;
    let page: EventPage = serde_json::from_value(page).unwrap();
    assert_eq!(page.last_seq, v.last_seq);
    let (s, err) = hub
        .post(
            &format!("/api/sessions/{sid}/requests/nope"),
            json!({"option_id": "x"}),
        )
        .await;
    assert_eq!(s, 404);
    let err: hqc_proto::api::ApiError = serde_json::from_value(err).unwrap();
    assert_eq!(err.error, "not_found");
    hub.finish().await;
}

/// subscribe_summary gives state and queue_len and follows changes.
#[tokio::test]
async fn summary_follows_state() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("summary").await;
    ack_start(&mut w, &sid).await;

    let mut c = FakeClient::connect(&hub).await;
    c.send(json!({"type": "subscribe_summary"})).await;
    let s = c.until("summary").await;
    let me = s["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["session_id"] == sid.as_str())
        .unwrap()
        .clone();
    assert_eq!(me["state"], "idle");
    assert_eq!(me["unread"], 1, "session_created counts as unread");

    w.event(agent_event(
        &sid,
        "approval.request",
        approval_payload("r", "2099-01-01T00:00:00Z"),
    ))
    .await;
    loop {
        let u = c.until("session.summary").await;
        if u["session"]["state"] == "waiting" {
            break;
        }
    }
    let (s, r) = hub
        .put(
            &format!("/api/sessions/{sid}/read_cursor"),
            json!({"last_read_seq": 2}),
        )
        .await;
    assert_eq!((s, r["last_read_seq"].as_i64()), (200, Some(2)));
    assert_eq!(hub.session(&sid).await["unread"], 0);
    hub.finish().await;
}

/// Archive cancels open requests, fails pending input and kills the process (SPEC §17.4).
#[tokio::test]
async fn archive_cancels_and_fails() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("archive").await;
    ack_start(&mut w, &sid).await;
    w.event(agent_event(
        &sid,
        "approval.request",
        approval_payload("req-1", "2099-01-01T00:00:00Z"),
    ))
    .await;

    let (s, v) = hub
        .post(&format!("/api/sessions/{sid}/archive"), json!({}))
        .await;
    assert_eq!((s, v["state"].as_str()), (200, Some("archived")));
    w.expect("session.kill").await;
    let f = w.expect("approval.response").await;
    assert_eq!(f["payload"]["option_id"], "deny");
    let events = hub.events(&sid).await;
    assert_eq!(events.last().unwrap()["payload"]["reason"], "archived");
    let (s, _) = hub
        .post(&format!("/api/sessions/{sid}/input"), json!({"text": "x"}))
        .await;
    assert_eq!(s, 409);
    let (s, v) = hub
        .post(&format!("/api/sessions/{sid}/unarchive"), json!({}))
        .await;
    assert_eq!((s, v["state"].as_str()), (200, Some("idle")));
    hub.finish().await;
}

/// Restart (SPEC §17.3): `session.kill`, then at once `session.start` with `mode: resume`; the
/// worker's `stopped` for the kill leaves that start alone, and an input the old process did
/// not take goes again after the start's `ack`, once. An archived session is not restarted.
#[tokio::test]
async fn restart_kills_and_starts_again() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("restart").await;
    ack_start(&mut w, &sid).await;
    let (s, r) = hub
        .post(&format!("/api/sessions/{sid}/input"), json!({"text": "go"}))
        .await;
    assert_eq!(s, 201, "{r}");
    let input_id = r["event"]["event_id"].clone();
    let si = w.expect("session.input").await;
    assert_eq!(si["payload"]["event_id"], input_id);

    let (s, r) = hub
        .post(&format!("/api/sessions/{sid}/restart"), json!({}))
        .await;
    assert_eq!((s, r["sent"].as_bool()), (200, Some(true)), "{r}");
    let kill = w.expect("session.kill").await;
    assert_eq!(kill["payload"]["session_id"], sid);
    let start = w.expect("session.start").await;
    assert_eq!(start["payload"]["session_id"], sid);
    assert_eq!(start["payload"]["mode"], "resume");
    // As the worker reports the kill: `stopped`, then the kill's `ack`.
    w.send(
        "session.state",
        json!({"session_id": sid, "process_state": "stopped", "locked_by": "none"}),
    )
    .await;
    w.expect("ack").await;
    w.reply(&kill["id"], "ack", json!({})).await;
    w.reply(&start["id"], "ack", json!({})).await;
    let si = w.expect("session.input").await;
    assert_eq!(si["payload"]["event_id"], input_id);
    w.reply(&si["id"], "ack", json!({"event_id": input_id}))
        .await;
    hub.wait_session(&sid, "running", |v| v["state"] == "running")
        .await;
    w.expect_silence(Duration::from_millis(300)).await;

    let (s, _) = hub
        .post(&format!("/api/sessions/{sid}/archive"), json!({}))
        .await;
    assert_eq!(s, 200);
    w.expect("session.kill").await;
    let (s, r) = hub
        .post(&format!("/api/sessions/{sid}/restart"), json!({}))
        .await;
    assert_eq!((s, r["error"].as_str()), (409, Some("archived")), "{r}");
    hub.finish().await;
}

/// Pause with no turn running (SPEC §17.3): `session.kill` at once, the session `paused`, a second
/// pause changes nothing; an input meanwhile waits on the hub, with neither `session.start` nor
/// `session.input`. Resume starts the agent again, and its first input is the note of the pause,
/// the user's `user.message` with `resume`, ahead of the input held during it.
#[tokio::test]
async fn pause_stops_an_idle_agent_and_resume_tells_it_first() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("pause").await;
    ack_start(&mut w, &sid).await;

    let (s, r) = hub
        .post(&format!("/api/sessions/{sid}/pause"), json!({}))
        .await;
    assert_eq!((s, r["state"].as_str()), (200, Some("paused")), "{r}");
    let paused_at = r["paused_at"].as_str().expect("paused_at").to_string();
    let kill = w.expect("session.kill").await;
    assert_eq!(kill["payload"]["session_id"], sid);
    w.send(
        "session.state",
        json!({"session_id": sid, "process_state": "stopped", "locked_by": "none"}),
    )
    .await;
    w.expect("ack").await;
    w.reply(&kill["id"], "ack", json!({})).await;
    let (s, r) = hub
        .post(&format!("/api/sessions/{sid}/pause"), json!({}))
        .await;
    assert_eq!(
        (s, r["paused_at"].as_str()),
        (200, Some(paused_at.as_str())),
        "{r}"
    );

    let (s, r) = hub
        .post(
            &format!("/api/sessions/{sid}/input"),
            json!({"text": "and this"}),
        )
        .await;
    assert_eq!(s, 201, "{r}");
    let held = r["event"]["event_id"].clone();
    w.expect_silence(Duration::from_millis(300)).await;
    let v = hub.session(&sid).await;
    assert_eq!(
        (v["state"].as_str(), v["queue_len"].as_u64()),
        (Some("paused"), Some(1)),
        "{v}"
    );

    let (s, r) = hub
        .post(&format!("/api/sessions/{sid}/resume"), json!({}))
        .await;
    assert_eq!(s, 200, "{r}");
    assert!(r["paused_at"].is_null(), "{r}");
    let start = w.expect("session.start").await;
    assert_eq!(start["payload"]["mode"], "resume");
    w.reply(&start["id"], "ack", json!({})).await;
    let note = w.expect("session.input").await;
    // The hub's own note: no `human` mark (SPEC 0.219).
    assert!(note["payload"].get("human").is_none(), "{note}");
    let text = note["payload"]["text"].as_str().unwrap();
    // No turn ran, so the pause cut no step: a rejected step in the history is the user's own.
    assert!(
        text.starts_with("[hqc] You were paused at ") && text.ends_with(" passed."),
        "{text}"
    );
    let si = w.expect("session.input").await;
    assert_eq!(si["payload"]["event_id"], held);
    let events = hub.events(&sid).await;
    let notes: Vec<&Value> = events
        .iter()
        .filter(|e| e["payload"]["resume"] == true)
        .collect();
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert_eq!(notes[0]["event_id"], note["payload"]["event_id"]);
    assert_eq!(
        (
            notes[0]["type"].as_str(),
            notes[0]["author"]["kind"].as_str()
        ),
        (Some("user.message"), Some("user"))
    );
    hub.finish().await;
}

/// Paused during a turn (SPEC §17.3): the turn is stopped at once with `session.stop`, the session
/// stays `running` with `paused_at` until it ends, and an input meanwhile waits on the hub; the
/// worker's `status idle` ends the turn and brings `session.kill`, and `paused_at` becomes the
/// time the agent stopped.
#[tokio::test]
async fn pause_during_a_turn_stops_the_turn_then_the_agent() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("pause-turn").await;
    ack_start(&mut w, &sid).await;
    let (s, r) = hub
        .post(&format!("/api/sessions/{sid}/input"), json!({"text": "go"}))
        .await;
    assert_eq!(s, 201, "{r}");
    let si = w.expect("session.input").await;
    w.reply(
        &si["id"],
        "ack",
        json!({"event_id": r["event"]["event_id"]}),
    )
    .await;
    hub.wait_session(&sid, "running", |v| v["state"] == "running")
        .await;

    let (s, r) = hub
        .post(&format!("/api/sessions/{sid}/pause"), json!({}))
        .await;
    assert_eq!((s, r["state"].as_str()), (200, Some("running")), "{r}");
    let asked: chrono::DateTime<Utc> = r["paused_at"].as_str().unwrap().parse().unwrap();
    let stop = w.expect("session.stop").await;
    assert_eq!(stop["payload"]["session_id"], sid);
    let (s, r) = hub
        .post(
            &format!("/api/sessions/{sid}/input"),
            json!({"text": "after it"}),
        )
        .await;
    assert_eq!(s, 201, "{r}");
    w.expect_silence(Duration::from_millis(300)).await;

    w.send(
        "event",
        json!({"event": agent_event(&sid, "status", json!({"state": "idle"}))}),
    )
    .await;
    let mut got = vec![w.recv().await, w.recv().await];
    got.sort_by_key(|f| f["type"].as_str().unwrap().to_string());
    assert_eq!(
        (got[0]["type"].as_str(), got[1]["type"].as_str()),
        (Some("ack"), Some("session.kill")),
        "{got:?}"
    );
    assert_eq!(got[1]["payload"]["session_id"], sid);
    let v = hub
        .wait_session(&sid, "paused", |v| v["state"] == "paused")
        .await;
    let stopped: chrono::DateTime<Utc> = v["paused_at"].as_str().unwrap().parse().unwrap();
    assert!(stopped > asked, "{asked} {stopped}");

    // The pause cut the turn, so the note says the cut step was the pause's.
    let (s, r) = hub
        .post(&format!("/api/sessions/{sid}/resume"), json!({}))
        .await;
    assert_eq!(s, 200, "{r}");
    let start = w.expect("session.start").await;
    w.reply(&start["id"], "ack", json!({})).await;
    let note = w.expect("session.input").await;
    let text = note["payload"]["text"].as_str().unwrap();
    assert!(
        text.starts_with("[hqc] You were paused at ")
            && text.contains(" passed. If the pause cut a step of your work"),
        "{text}"
    );
    hub.finish().await;
}

/// Resumed before the turn the pause stopped has ended (SPEC §17.3): the process still runs, so
/// no `session.start`; the note goes to it, then what the worker held at the pause and forgot with
/// its stop, then the input typed during the pause, and the turn's end stops nothing.
#[tokio::test]
async fn resume_before_the_stopped_turn_ended_sends_the_note_first() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("pause-undone").await;
    ack_start(&mut w, &sid).await;
    let (s, r) = hub
        .post(&format!("/api/sessions/{sid}/input"), json!({"text": "go"}))
        .await;
    assert_eq!(s, 201, "{r}");
    let si = w.expect("session.input").await;
    w.reply(
        &si["id"],
        "ack",
        json!({"event_id": r["event"]["event_id"]}),
    )
    .await;
    hub.wait_session(&sid, "running", |v| v["state"] == "running")
        .await;
    let (s, r) = hub
        .post(
            &format!("/api/sessions/{sid}/input"),
            json!({"text": "then this"}),
        )
        .await;
    assert_eq!(s, 201, "{r}");
    let waits = r["event"]["event_id"].clone();
    let si = w.expect("session.input").await;
    assert_eq!(si["payload"]["event_id"], waits);

    let (s, r) = hub
        .post(&format!("/api/sessions/{sid}/pause"), json!({}))
        .await;
    assert_eq!(s, 200, "{r}");
    w.expect("session.stop").await;
    let (s, r) = hub
        .post(
            &format!("/api/sessions/{sid}/input"),
            json!({"text": "after it"}),
        )
        .await;
    assert_eq!(s, 201, "{r}");
    let held = r["event"]["event_id"].clone();
    w.expect_silence(Duration::from_millis(300)).await;

    let (s, r) = hub
        .post(&format!("/api/sessions/{sid}/resume"), json!({}))
        .await;
    assert_eq!((s, r["state"].as_str()), (200, Some("running")), "{r}");
    assert!(r["paused_at"].is_null(), "{r}");
    let note = w.expect("session.input").await;
    let text = note["payload"]["text"].as_str().unwrap();
    assert!(
        text.starts_with("[hqc] You were paused at ")
            && text.contains(" passed. If the pause cut a step of your work"),
        "{note}"
    );
    for id in [waits, held] {
        let si = w.expect("session.input").await;
        assert_eq!(si["payload"]["event_id"], id);
    }
    w.event(agent_event(&sid, "status", json!({"state": "idle"})))
        .await;
    w.expect_silence(Duration::from_millis(300)).await;
    let events = hub.events(&sid).await;
    assert_eq!(
        events
            .iter()
            .filter(|e| e["payload"]["resume"] == true)
            .count(),
        1,
        "{events:?}"
    );
    hub.finish().await;
}

/// Paused during a turn while its worker is away (SPEC §17.3): the stop could not go, so a
/// reconnect with the same `boot_id` (the process and its turn live) sends it, and the turn's
/// end then brings the kill.
#[tokio::test]
async fn a_pause_during_a_turn_while_the_worker_is_away_stops_the_turn_on_its_reconnect() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("pause-turn-away").await;
    ack_start(&mut w, &sid).await;
    let state = json!({"session_id": sid, "process_state": "running", "locked_by": "hqc"});
    w.send("session.state", state).await;
    w.expect("ack").await;
    let (s, r) = hub
        .post(&format!("/api/sessions/{sid}/input"), json!({"text": "go"}))
        .await;
    assert_eq!(s, 201, "{r}");
    let si = w.expect("session.input").await;
    w.reply(
        &si["id"],
        "ack",
        json!({"event_id": r["event"]["event_id"]}),
    )
    .await;
    hub.wait_session(&sid, "running", |v| v["state"] == "running")
        .await;
    w.close().await;
    hub.wait_session(&sid, "worker_offline", |v| v["state"] == "worker_offline")
        .await;
    let (s, r) = hub
        .post(&format!("/api/sessions/{sid}/pause"), json!({}))
        .await;
    assert_eq!(s, 200, "{r}");

    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let stop = w.expect("session.stop").await;
    assert_eq!(stop["payload"]["session_id"], sid);
    w.expect_silence(Duration::from_millis(300)).await;
    w.send(
        "event",
        json!({"event": agent_event(&sid, "status", json!({"state": "idle"}))}),
    )
    .await;
    let mut got = vec![w.recv().await, w.recv().await];
    got.sort_by_key(|f| f["type"].as_str().unwrap().to_string());
    assert_eq!(
        (got[0]["type"].as_str(), got[1]["type"].as_str()),
        (Some("ack"), Some("session.kill")),
        "{got:?}"
    );
    hub.finish().await;
}

/// Paused with no turn running while its worker is away (SPEC §17.3): the kill could not go, so
/// a reconnect with the same `boot_id` (the process lives) sends it, and neither a start nor the
/// input held meanwhile. Once the worker reports the process stopped, a reconnect sends nothing
/// and leaves the time of the stop as it is.
#[tokio::test]
async fn a_pause_while_the_worker_is_away_stops_the_agent_on_its_reconnect() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("pause-away").await;
    ack_start(&mut w, &sid).await;
    let state = |ps: &str| json!({"session_id": sid, "process_state": ps, "locked_by": "hqc"});
    w.send("session.state", state("running")).await;
    w.expect("ack").await;
    w.close().await;
    hub.wait_session(&sid, "worker_offline", |v| v["state"] == "worker_offline")
        .await;
    let (s, r) = hub
        .post(&format!("/api/sessions/{sid}/pause"), json!({}))
        .await;
    assert_eq!(s, 200, "{r}");
    let (s, r) = hub
        .post(
            &format!("/api/sessions/{sid}/input"),
            json!({"text": "held"}),
        )
        .await;
    assert_eq!(s, 201, "{r}");

    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let kill = w.expect("session.kill").await;
    assert_eq!(kill["payload"]["session_id"], sid);
    w.reply(&kill["id"], "ack", json!({})).await;
    w.expect_silence(Duration::from_millis(300)).await;
    w.send("session.state", state("stopped")).await;
    w.expect("ack").await;
    let stopped = hub
        .wait_session(&sid, "paused", |v| v["state"] == "paused")
        .await["paused_at"]
        .clone();

    w.close().await;
    hub.wait_session(&sid, "worker_offline", |v| v["state"] == "worker_offline")
        .await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    w.expect_silence(Duration::from_millis(300)).await;
    assert_eq!(hub.session(&sid).await["paused_at"], stopped);
    hub.finish().await;
}

/// SPEC 0.203, §8.1: `session.subagent_leftovers` gives the session's agent a note, the owner's
/// pending `user.message` that names the subagent and each command with its task id and run
/// time, delivered as any input; the frame is acked. A paused session gets none.
#[tokio::test]
async fn subagent_leftovers_give_the_agent_a_note() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("leftovers").await;
    ack_start(&mut w, &sid).await;
    let leftovers = json!({
        "session_id": sid,
        "subagent": "Heightmap: 25 frames",
        "ended_s": 1805,
        "commands": [
            {"task_id": "b3k9wq2lz", "description": "Wait for the suite", "running_s": 9300},
            {"task_id": "bx1", "description": "tail -f build.log", "running_s": 1850},
        ],
    });
    w.send("session.subagent_leftovers", leftovers.clone())
        .await;
    let mut got = vec![w.recv().await, w.recv().await];
    got.sort_by_key(|f| f["type"].as_str().unwrap().to_string());
    assert_eq!(
        (got[0]["type"].as_str(), got[1]["type"].as_str()),
        (Some("ack"), Some("session.input")),
        "{got:?}"
    );
    let si = &got[1];
    // The hub's own note: no `human` mark (SPEC 0.219).
    assert!(si["payload"].get("human").is_none(), "{si}");
    assert!(si["payload"].get("answers_question").is_none(), "{si}");
    assert_eq!(
        si["payload"]["text"],
        "[hqc] Subagent \"Heightmap: 25 frames\" reported 30 min ago, but background commands it \
         started still run (their descriptions as the subagent wrote them): \"Wait for the \
         suite\" (task b3k9wq2lz, 2 h 35 min); \"tail -f build.log\" (task bx1, 30 min). Stop \
         the ones no longer needed with TaskStop, or leave them."
    );
    let (_, me) = hub.get("/api/me").await;
    let events = hub.events(&sid).await;
    let note = events
        .iter()
        .find(|e| e["event_id"] == si["payload"]["event_id"])
        .expect("the note is stored");
    assert_eq!(
        (
            note["type"].as_str(),
            note["author"]["kind"].as_str(),
            &note["author"]["id"]
        ),
        (Some("user.message"), Some("user"), &me["id"]),
        "{note}"
    );
    w.reply(
        &si["id"],
        "ack",
        json!({"event_id": si["payload"]["event_id"]}),
    )
    .await;
    w.event(agent_event(&sid, "status", json!({"state": "idle"})))
        .await;

    let (s, r) = hub
        .post(&format!("/api/sessions/{sid}/pause"), json!({}))
        .await;
    assert_eq!((s, r["state"].as_str()), (200, Some("paused")), "{r}");
    let kill = w.expect("session.kill").await;
    w.reply(&kill["id"], "ack", json!({})).await;
    w.send("session.subagent_leftovers", leftovers).await;
    w.expect("ack").await;
    w.expect_silence(Duration::from_millis(300)).await;
    let notes = hub
        .events(&sid)
        .await
        .into_iter()
        .filter(|e| e["type"] == "user.message")
        .count();
    assert_eq!(notes, 1);
    hub.finish().await;
}

/// SPEC 0.203, §8.1: `session.subagent_leftovers` naming a session of another worker is acked
/// and writes nothing: the session's worker gets no input and the session no `user.message`.
#[tokio::test]
async fn subagent_leftovers_for_another_workers_session_write_nothing() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("leftovers-other").await;
    ack_start(&mut w, &sid).await;
    let (_, token2) = hub.enroll("other-mac").await;
    let mut w2 = FakeWorker::connect(&hub, &token2).await.unwrap();
    w2.hello(WS_PATH, Uuid::new_v4()).await;
    let id = w2
        .send(
            "session.subagent_leftovers",
            json!({
                "session_id": sid,
                "subagent": "Heightmap: 25 frames",
                "ended_s": 1805,
                "commands": [
                    {"task_id": "b3k9wq2lz", "description": "Wait for the suite", "running_s": 9300},
                ],
            }),
        )
        .await;
    let ack = w2.expect("ack").await;
    assert_eq!(ack["id"], id.as_str(), "{ack}");
    w.expect_silence(Duration::from_millis(300)).await;
    let notes = hub
        .events(&sid)
        .await
        .into_iter()
        .filter(|e| e["type"] == "user.message")
        .count();
    assert_eq!(notes, 0);
    hub.finish().await;
}

/// SPEC 0.244, §8.1: `session.long_runs` gives the session's agent a note, the owner's pending
/// `user.message` that names each task with its task id and run time, delivered as any input;
/// the frame is acked.
#[tokio::test]
async fn long_runs_give_the_agent_a_note() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("long-runs").await;
    ack_start(&mut w, &sid).await;
    w.send(
        "session.long_runs",
        json!({
            "session_id": sid,
            "tasks": [
                {"task_id": "b3k9wq2lz", "kind": "command", "description": "Run the full build", "running_s": 3300},
                {"task_id": "a6996d99c", "kind": "agent", "description": "Heightmap: 25 frames", "running_s": 6602},
            ],
        }),
    )
    .await;
    let mut got = vec![w.recv().await, w.recv().await];
    got.sort_by_key(|f| f["type"].as_str().unwrap().to_string());
    assert_eq!(
        (got[0]["type"].as_str(), got[1]["type"].as_str()),
        (Some("ack"), Some("session.input")),
        "{got:?}"
    );
    let si = &got[1];
    assert!(si["payload"].get("human").is_none(), "{si}");
    assert_eq!(
        si["payload"]["text"],
        "[hqc] Background work of this session is still running: command \"Run the full \
         build\" (task b3k9wq2lz, 55 min); subagent \"Heightmap: 25 frames\" (task a6996d99c, \
         1 h 50 min). Check that each still makes progress; stop what hangs or is no longer \
         needed with TaskStop, or leave it."
    );
    let (_, me) = hub.get("/api/me").await;
    let events = hub.events(&sid).await;
    let note = events
        .iter()
        .find(|e| e["event_id"] == si["payload"]["event_id"])
        .expect("the note is stored");
    assert_eq!(
        (
            note["type"].as_str(),
            note["author"]["kind"].as_str(),
            &note["author"]["id"]
        ),
        (Some("user.message"), Some("user"), &me["id"]),
        "{note}"
    );
    hub.finish().await;
}

/// SPEC 0.244, §8.1: `session.long_runs` naming a session of another worker is acked and writes
/// nothing: the session's worker gets no input and the session no `user.message`.
#[tokio::test]
async fn long_runs_for_another_workers_session_write_nothing() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("long-runs-other").await;
    ack_start(&mut w, &sid).await;
    let (_, token2) = hub.enroll("other-mac").await;
    let mut w2 = FakeWorker::connect(&hub, &token2).await.unwrap();
    w2.hello(WS_PATH, Uuid::new_v4()).await;
    let id = w2
        .send(
            "session.long_runs",
            json!({
                "session_id": sid,
                "tasks": [
                    {"task_id": "b3k9wq2lz", "kind": "command", "description": "Run the full build", "running_s": 3300},
                ],
            }),
        )
        .await;
    let ack = w2.expect("ack").await;
    assert_eq!(ack["id"], id.as_str(), "{ack}");
    w.expect_silence(Duration::from_millis(300)).await;
    let notes = hub
        .events(&sid)
        .await
        .into_iter()
        .filter(|e| e["type"] == "user.message")
        .count();
    assert_eq!(notes, 0);
    hub.finish().await;
}

/// A session paused while the turn of its input "go" runs, its worker sent the pause's
/// `session.stop` (SPEC §17.3): `(hub, worker, worker token, session id)`.
async fn paused_during_a_turn(
    timing: hqc_hub::config::Timing,
) -> (TestHub, FakeWorker, String, String) {
    let hub = TestHub::start_timing(timing).await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("pause-turn").await;
    ack_start(&mut w, &sid).await;
    let (s, r) = hub
        .post(&format!("/api/sessions/{sid}/input"), json!({"text": "go"}))
        .await;
    assert_eq!(s, 201, "{r}");
    let si = w.expect("session.input").await;
    w.reply(
        &si["id"],
        "ack",
        json!({"event_id": r["event"]["event_id"]}),
    )
    .await;
    hub.wait_session(&sid, "running", |v| v["state"] == "running")
        .await;
    let (s, r) = hub
        .post(&format!("/api/sessions/{sid}/pause"), json!({}))
        .await;
    assert_eq!((s, r["state"].as_str()), (200, Some("running")), "{r}");
    w.expect("session.stop").await;
    (hub, w, token, sid)
}

/// SPEC 0.231: the owner's own Stop asks the worker to write what waited into the agent's history
/// (`quiet: true`); the stop of a pause does not (the waiting messages wait for the resume).
#[tokio::test]
async fn the_owners_stop_is_quiet_and_the_stop_of_a_pause_is_not() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let mut sessions = vec![];
    for name in ["stop-quiet-owner", "stop-quiet-pause"] {
        let sid = hub.create_session(name).await;
        ack_start(&mut w, &sid).await;
        let (s, r) = hub
            .post(&format!("/api/sessions/{sid}/input"), json!({"text": "go"}))
            .await;
        assert_eq!(s, 201, "{r}");
        let si = w.expect("session.input").await;
        w.reply(
            &si["id"],
            "ack",
            json!({"event_id": r["event"]["event_id"]}),
        )
        .await;
        hub.wait_session(&sid, "running", |v| v["state"] == "running")
            .await;
        sessions.push(sid);
    }
    let (owner, paused) = (&sessions[0], &sessions[1]);

    let (s, r) = hub
        .post(&format!("/api/sessions/{owner}/stop"), json!({}))
        .await;
    assert_eq!(s, 200, "{r}");
    let stop = w.expect("session.stop").await;
    assert_eq!(
        stop["payload"],
        json!({"session_id": owner, "quiet": true}),
        "{stop}"
    );

    let (s, r) = hub
        .post(&format!("/api/sessions/{paused}/pause"), json!({}))
        .await;
    assert_eq!(s, 200, "{r}");
    let stop = w.expect("session.stop").await;
    assert_eq!(stop["payload"], json!({"session_id": paused}), "{stop}");
    hub.finish().await;
}

/// Paused during a turn that asks for permission, its worker away while the user answers
/// (SPEC §17.3): a reconnect with the same `boot_id` (the process lives) sends the answer, though
/// the paused session gets no `session.start`, and not the input held during the pause.
#[tokio::test]
async fn a_paused_turn_gets_its_answer_after_a_reconnect() {
    let (hub, mut w, token, sid) = paused_during_a_turn(test_timing()).await;
    w.event(agent_event(
        &sid,
        "approval.request",
        approval_payload("req-p", "2099-01-01T00:00:00Z"),
    ))
    .await;
    w.close().await;
    hub.wait_session(&sid, "worker_offline", |v| v["state"] == "worker_offline")
        .await;
    let (s, r) = hub
        .post(
            &format!("/api/sessions/{sid}/requests/req-p"),
            json!({"option_id": "allow"}),
        )
        .await;
    assert_eq!(s, 200, "{r}");
    let (s, r) = hub
        .post(
            &format!("/api/sessions/{sid}/input"),
            json!({"text": "after it"}),
        )
        .await;
    assert_eq!(s, 201, "{r}");

    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let f = w.expect("approval.response").await;
    assert_eq!(
        (
            f["payload"]["request_id"].as_str(),
            f["payload"]["option_id"].as_str()
        ),
        (Some("req-p"), Some("allow")),
        "{f}"
    );
    w.reply(&f["id"], "ack", json!({})).await;
    w.expect_silence(Duration::from_millis(300)).await;
    hub.finish().await;
}

/// Paused during a turn that ends with `status error` (SPEC §17.3): `session.kill`.
#[tokio::test]
async fn pause_during_a_turn_stops_the_agent_when_the_turn_fails() {
    let (hub, mut w, _, sid) = paused_during_a_turn(test_timing()).await;
    w.send(
        "event",
        json!({"event": agent_event(&sid, "status", json!({"state": "error"}))}),
    )
    .await;
    let mut got = vec![w.recv().await, w.recv().await];
    got.sort_by_key(|f| f["type"].as_str().unwrap().to_string());
    assert_eq!(
        (got[0]["type"].as_str(), got[1]["type"].as_str()),
        (Some("ack"), Some("session.kill")),
        "{got:?}"
    );
    hub.finish().await;
}

/// Paused during a turn the watchdog loses (SPEC §17.3): `system turn_lost`, then `session.kill`.
#[tokio::test]
async fn pause_during_a_turn_stops_the_agent_when_the_watchdog_loses_it() {
    let (hub, mut w, _, sid) = paused_during_a_turn(hqc_hub::config::Timing {
        expiry_interval: Duration::from_millis(50),
        turn_watchdog: Some(Duration::from_millis(2500)),
        ..test_timing()
    })
    .await;
    let kill = w.expect("session.kill").await;
    assert_eq!(kill["payload"]["session_id"], sid);
    let events = hub.events(&sid).await;
    assert!(
        events.iter().any(|e| e["payload"]["code"] == "turn_lost"),
        "{events:?}"
    );
    hub.finish().await;
}

/// T13 (SPEC §17.3): a `running` session whose worker sends nothing (not even
/// `agent.delta`) for the watchdog period loses its turn: `system turn_lost` "no events for
/// N s", state `error` until the next input. Waiting for an answer does not count.
#[tokio::test]
async fn turn_watchdog_closes_a_silent_turn() {
    // Generous enough for a slow CI runner: REST and WebSocket round trips between the
    // steps below must stay well under it (it flaked at 600 ms on GitHub Actions).
    let limit = Duration::from_millis(2500);
    let hub = TestHub::start_timing(hqc_hub::config::Timing {
        expiry_interval: Duration::from_millis(50),
        turn_watchdog: Some(limit),
        ..test_timing()
    })
    .await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("silent").await;
    ack_start(&mut w, &sid).await;
    async fn input(hub: &TestHub, w: &mut FakeWorker, sid: &str) {
        let (s, r) = hub
            .post(&format!("/api/sessions/{sid}/input"), json!({"text": "go"}))
            .await;
        assert_eq!(s, 201, "{r}");
        assert_ne!(hub.session(sid).await["state"], "error");
        let si = w.expect("session.input").await;
        w.reply(
            &si["id"],
            "ack",
            json!({"event_id": r["event"]["event_id"]}),
        )
        .await;
        hub.wait_session(sid, "running", |v| v["state"] == "running")
            .await;
    }
    fn lost(events: &[Value]) -> Vec<&Value> {
        events
            .iter()
            .filter(|e| e["payload"]["code"] == "turn_lost")
            .collect()
    }

    input(&hub, &mut w, &sid).await;
    // A delta keeps the turn alive.
    tokio::time::sleep(limit * 2 / 3).await;
    w.event(agent_event(&sid, "agent.delta", json!({"text": "…"})))
        .await;
    tokio::time::sleep(limit * 2 / 3).await;
    assert_eq!(hub.session(&sid).await["state"], "running");
    assert!(lost(&hub.events(&sid).await).is_empty());

    let v = hub
        .wait_session(&sid, "error", |v| v["state"] == "error")
        .await;
    assert_eq!(v["queue_len"], 0);
    let events = hub
        .wait_events(&sid, "turn_lost", |es| !lost(es).is_empty())
        .await;
    let l = lost(&events);
    assert_eq!(l.len(), 1, "{l:?}");
    assert!(
        l[0]["payload"]["text"]
            .as_str()
            .unwrap()
            .starts_with("no events for "),
        "{}",
        l[0]
    );
    assert_eq!(l[0]["author"]["kind"], "system");

    // The next input clears the error; an open approval stops the clock.
    input(&hub, &mut w, &sid).await;
    w.event(agent_event(
        &sid,
        "approval.request",
        approval_payload("req-w", "2099-01-01T00:00:00Z"),
    ))
    .await;
    tokio::time::sleep(limit * 2).await;
    assert_eq!(hub.session(&sid).await["state"], "waiting");
    let (s, _) = hub
        .post(
            &format!("/api/sessions/{sid}/requests/req-w"),
            json!({"option_id": "allow"}),
        )
        .await;
    assert_eq!(s, 200);
    w.expect("approval.response").await;
    hub.wait_session(&sid, "running", |v| v["state"] == "running")
        .await;
    hub.wait_session(&sid, "error", |v| v["state"] == "error")
        .await;
    hub.wait_events(&sid, "the second turn_lost", |es| lost(es).len() == 2)
        .await;
    hub.finish().await;
}

/// T13: a session without a title is "Session N"; the runtime's title (`session.state.title`)
/// replaces a default or runtime title, never one the user set (SPEC §3 Session).
#[tokio::test]
async fn runtime_title_does_not_override_the_user() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let pid = hub.personal_project().await;
    let mut ids = vec![];
    for n in 1..=2 {
        let (s, v) = hub
            .post(&format!("/api/projects/{pid}/sessions"), json!({}))
            .await;
        assert_eq!(s, 201, "{v}");
        assert_eq!(v["title"], format!("Session {n}"));
        assert_eq!(v["title_source"], "default");
        assert_eq!(v["slug"], format!("session-{n}"));
        ack_start(&mut w, v["id"].as_str().unwrap()).await;
        ids.push(v["id"].as_str().unwrap().to_string());
    }
    let (a, b) = (&ids[0], &ids[1]);
    let state = |sid: &str, title: &str| json!({"session_id": sid, "process_state": "running", "locked_by": "hqc", "title": title});

    w.send("session.state", state(a, "  Fix the\nflaky test "))
        .await;
    w.expect("ack").await;
    let v = hub.session(a).await;
    assert_eq!(v["title"], "Fix the flaky test");
    assert_eq!(v["title_source"], "runtime");
    assert_eq!(v["slug"], "session-1", "the slug stays");
    w.send("session.state", state(a, "Second title")).await;
    w.expect("ack").await;
    assert_eq!(hub.session(a).await["title"], "Second title");

    let (s, v) = hub
        .patch(&format!("/api/sessions/{b}"), json!({"title": "Mine"}))
        .await;
    assert_eq!((s, v["title_source"].as_str()), (200, Some("user")), "{v}");
    w.send("session.state", state(b, "Runtime title")).await;
    w.expect("ack").await;
    let v = hub.session(b).await;
    assert_eq!(v["title"], "Mine");
    assert_eq!(v["title_source"], "user");

    // A title given at creation is the user's too.
    let sid = hub.create_session("Named").await;
    ack_start(&mut w, &sid).await;
    w.send("session.state", state(&sid, "Runtime title")).await;
    w.expect("ack").await;
    assert_eq!(hub.session(&sid).await["title"], "Named");
    hub.finish().await;
}

/// SPEC §5.4 (0.145): a `session.state` that repeats what the hub has, as the one the worker
/// sends again after a reconnect does here, keeps the session's `updated_at`; a change of the
/// process moves it.
#[tokio::test]
async fn a_repeated_state_keeps_the_session_time() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("Kept time").await;
    ack_start(&mut w, &sid).await;
    let state = |ps: &str| {
        json!({"session_id": sid, "process_state": ps, "locked_by": "hqc",
               "runtime_session_id": "rt-kept-time"})
    };
    w.send("session.state", state("running")).await;
    w.expect("ack").await;
    let before = hub.session(&sid).await["updated_at"].clone();

    // The same worker process reconnects and reports the session again.
    w.close().await;
    hub.wait_session(&sid, "worker_offline", |v| v["state"] == "worker_offline")
        .await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    w.send("session.state", state("running")).await;
    w.expect("ack").await;
    assert_eq!(hub.session(&sid).await["updated_at"], before, "a repeat");

    let mut c = FakeClient::connect(&hub).await;
    c.send(json!({"type": "subscribe_summary"})).await;
    c.until("summary").await;
    w.send("session.state", state("stopped")).await;
    w.expect("ack").await;
    let after = hub.session(&sid).await["updated_at"].clone();
    assert_ne!(after, before, "a change");
    // The pushed summary names the time the change gave the session; a stopped process is an
    // idle session there.
    loop {
        let u = c.until("session.summary").await;
        if u["session"]["session_id"] == sid && u["session"]["state"] == "idle" {
            assert_eq!(u["session"]["updated_at"], after);
            break;
        }
    }
    hub.finish().await;
}

/// T27 (SPEC §5.4, §6): `session.state.commands` is stored on the session and shown in the
/// session object; a frame without it keeps the list, names are cleaned and deduplicated.
#[tokio::test]
async fn runtime_commands_are_kept_on_the_session() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("Commands").await;
    ack_start(&mut w, &sid).await;
    assert!(
        hub.session(&sid).await.get("commands").is_none(),
        "no list yet"
    );
    let state = |commands: Value| {
        let mut v = json!({"session_id": sid, "process_state": "running", "locked_by": "hqc"});
        if !commands.is_null() {
            v["commands"] = commands;
        }
        v
    };

    let long = "x".repeat(101);
    let sent = json!([
        "compact",
        "/review",
        "compact",
        "",
        "two words",
        long,
        "a:b"
    ]);
    w.send("session.state", state(sent)).await;
    w.expect("ack").await;
    let v = hub.session(&sid).await;
    assert_eq!(v["commands"], json!(["compact", "review", "a:b"]), "{v}");

    w.send("session.state", state(Value::Null)).await;
    w.expect("ack").await;
    assert_eq!(hub.session(&sid).await["commands"][1], "review", "kept");
    let pid = hub.personal_project().await;
    let (_, list) = hub.get(&format!("/api/projects/{pid}/sessions")).await;
    let listed = list["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == sid.as_str())
        .unwrap()
        .clone();
    assert_eq!(listed["commands"][0], "compact", "in the list too");

    let many: Vec<String> = (0..600).map(|i| format!("c{i}")).collect();
    w.send("session.state", state(json!(many))).await;
    w.expect("ack").await;
    let v = hub.session(&sid).await;
    assert_eq!(v["commands"].as_array().unwrap().len(), 500);
    hub.finish().await;
}

/// SPEC 0.162: `session.state.command_info` is taken over `commands`, cleaned like it (one line,
/// at most 200 characters, empty absent), and given only in the session object, not in the
/// lists.
#[tokio::test]
async fn command_info_is_kept_and_given_with_the_session_only() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("Commands").await;
    ack_start(&mut w, &sid).await;
    let long = "x".repeat(300);
    w.send(
        "session.state",
        json!({"session_id": sid, "process_state": "running", "locked_by": "hqc",
            "commands": ["compact", "review"],
            "command_info": [
                {"name": "compact", "description": "Clear the history,\n  keep a summary", "argument_hint": "<instructions>"},
                {"name": "/review", "description": long, "argument_hint": "  "},
                {"name": "two words"}]}),
    )
    .await;
    w.expect("ack").await;
    let v = hub.session(&sid).await;
    assert_eq!(v["commands"], json!(["compact", "review"]), "{v}");
    assert_eq!(
        v["command_info"],
        json!([
            {"name": "compact", "description": "Clear the history, keep a summary", "argument_hint": "<instructions>"},
            {"name": "review", "description": "x".repeat(200)}
        ])
    );
    let pid = hub.personal_project().await;
    for url in [
        format!("/api/projects/{pid}/sessions"),
        "/api/sessions".into(),
    ] {
        let (_, list) = hub.get(&url).await;
        let listed = list["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["id"] == sid.as_str())
            .unwrap()
            .clone();
        assert_eq!(listed["commands"][1], "review", "{url}");
        assert!(listed.get("command_info").is_none(), "{url}: {listed}");
    }
    hub.finish().await;
}

/// SPEC §17.2: an input the worker reports `joined` went into the turn already running. It is
/// delivered but opens no turn: its ack, which can come after that turn's final answer (it
/// bypasses the worker's outbox), must not open the turn again.
#[tokio::test]
async fn joined_input_ack_opens_no_turn() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("joined").await;
    ack_start(&mut w, &sid).await;
    let (_, r) = hub
        .post(&format!("/api/sessions/{sid}/input"), json!({"text": "A"}))
        .await;
    let a = r["event"]["event_id"].clone();
    let si = w.expect("session.input").await;
    w.reply(&si["id"], "ack", json!({"event_id": a})).await;
    hub.wait_session(&sid, "running", |v| v["state"] == "running")
        .await;
    let (_, r) = hub
        .post(&format!("/api/sessions/{sid}/input"), json!({"text": "B"}))
        .await;
    let b = r["event"]["event_id"].clone();
    let si = w.expect("session.input").await;
    assert_eq!(si["payload"]["event_id"], b);
    w.event(agent_event(
        &sid,
        "agent.message",
        json!({"text": "done", "final": true, "in_reply_to": a}),
    ))
    .await;
    // The turn is over; B is not delivered yet.
    hub.wait_session(&sid, "turn closed", |v| v["state"] == "queued")
        .await;
    w.reply(&si["id"], "ack", json!({"event_id": b, "joined": true}))
        .await;
    // The hub reads a worker's frames in order: once this one is acked, so is the ack.
    w.send(
        "session.state",
        json!({"session_id": sid, "process_state": "running", "locked_by": "hqc"}),
    )
    .await;
    w.expect("ack").await;
    let v = hub.session(&sid).await;
    assert_eq!(
        (v["queue_len"].as_u64(), v["state"].as_str()),
        (Some(0), Some("idle")),
        "{v}"
    );
    let events = hub.events(&sid).await;
    let stored = events.iter().find(|e| e["event_id"] == b).unwrap();
    assert_eq!(stored["delivery"], "delivered");
    hub.finish().await;
}

/// SPEC §17.2, §6: a `joined` ack is kept on the message (`payload.joined`, what the chat's
/// "joined the turn" reads) and told to the chat in the `delivery` frame; a plain ack keeps
/// and tells neither.
#[tokio::test]
async fn a_joined_ack_is_kept_on_the_message_and_sent_to_the_chat() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("joined flag").await;
    ack_start(&mut w, &sid).await;
    let mut c = FakeClient::connect(&hub).await;
    c.subscribe(&sid, 0).await;
    let (_, r) = hub
        .post(&format!("/api/sessions/{sid}/input"), json!({"text": "A"}))
        .await;
    let a = r["event"]["event_id"].clone();
    let si = w.expect("session.input").await;
    w.reply(&si["id"], "ack", json!({"event_id": a})).await;
    let d = c.until("delivery").await;
    assert_eq!((&d["event_id"], &d["delivery"]), (&a, &json!("delivered")));
    assert!(d.get("joined").is_none(), "{d}");

    let (_, r) = hub
        .post(&format!("/api/sessions/{sid}/input"), json!({"text": "B"}))
        .await;
    let b = r["event"]["event_id"].clone();
    let si = w.expect("session.input").await;
    assert_eq!(si["payload"]["event_id"], b);
    w.reply(&si["id"], "ack", json!({"event_id": b, "joined": true}))
        .await;
    let d = c.until("delivery").await;
    assert_eq!((&d["event_id"], &d["joined"]), (&b, &json!(true)), "{d}");

    let events = hub.events(&sid).await;
    let payload =
        |id: &Value| events.iter().find(|e| e["event_id"] == *id).unwrap()["payload"].clone();
    assert!(payload(&a).get("joined").is_none(), "{}", payload(&a));
    assert_eq!(payload(&b)["joined"], true);
    // The subscription's backlog is the same stored event.
    let mut c2 = FakeClient::connect(&hub).await;
    let backlog = c2.subscribe(&sid, 0).await;
    let again = backlog.iter().find(|e| e["event_id"] == b).unwrap();
    assert_eq!(again["payload"]["joined"], true);
    hub.finish().await;
}

/// SPEC §6: a joined ack gives the message `payload.joined_after`, the last event of the agent
/// stored before it, not an input typed meanwhile; it comes in the `delivery` frame, and a
/// message with no event of the agent after it has none.
#[tokio::test]
async fn a_joined_ack_keeps_the_last_event_of_the_agent_before_it() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("joined place").await;
    ack_start(&mut w, &sid).await;
    let mut c = FakeClient::connect(&hub).await;
    c.subscribe(&sid, 0).await;
    let post = |text: &'static str| {
        let hub = &hub;
        let sid = &sid;
        async move {
            let (s, r) = hub
                .post(&format!("/api/sessions/{sid}/input"), json!({"text": text}))
                .await;
            assert_eq!(s, 201, "{r}");
            r["event"].clone()
        }
    };
    let a = post("A").await;
    let si = w.expect("session.input").await;
    w.reply(&si["id"], "ack", json!({"event_id": a["event_id"]}))
        .await;
    c.until("delivery").await;

    // B is sent while the agent works; the agent makes a text, a call and its result, a person
    // types C, and only then does the worker ack B as joined.
    let b = post("B").await;
    let si_b = w.expect("session.input").await;
    assert_eq!(si_b["payload"]["event_id"], b["event_id"]);
    w.event(agent_event(
        &sid,
        "agent.message",
        json!({"text": "Looking.", "final": false}),
    ))
    .await;
    w.event(agent_event(
        &sid,
        "tool.call",
        json!({"call_id": "toolu_01", "tool": "Bash", "args_preview": "ls"}),
    ))
    .await;
    let result = w
        .event(agent_event(
            &sid,
            "tool.result",
            json!({"call_id": "toolu_01", "result_preview": "x", "error": false}),
        ))
        .await;
    let cc = post("C").await;
    assert!(cc["seq"].as_i64() > result["seq"].as_i64());
    w.reply(
        &si_b["id"],
        "ack",
        json!({"event_id": b["event_id"], "joined": true}),
    )
    .await;
    let d = c.until("delivery").await;
    assert_eq!(d["event_id"], b["event_id"], "{d}");
    assert_eq!(d["joined"], true, "{d}");
    assert_eq!(d["joined_after"], result["seq"], "{d}");
    let events = hub.events(&sid).await;
    let payload =
        |id: &Value| events.iter().find(|e| e["event_id"] == *id).unwrap()["payload"].clone();
    assert_eq!(payload(&b["event_id"])["joined_after"], result["seq"]);

    // C waits behind B's ack; joined with no event of the agent after it: no `joined_after`.
    let si_c = w.expect("session.input").await;
    assert_eq!(si_c["payload"]["event_id"], cc["event_id"]);
    w.reply(
        &si_c["id"],
        "ack",
        json!({"event_id": cc["event_id"], "joined": true}),
    )
    .await;
    let d = c.until("delivery").await;
    assert_eq!(d["event_id"], cc["event_id"], "{d}");
    assert_eq!(d["joined"], true, "{d}");
    assert!(d.get("joined_after").is_none(), "{d}");
    let events = hub.events(&sid).await;
    let c_payload = events
        .iter()
        .find(|e| e["event_id"] == cc["event_id"])
        .unwrap()["payload"]
        .clone();
    assert!(c_payload.get("joined_after").is_none(), "{c_payload}");
    hub.finish().await;
}

/// SPEC 0.231: an input the worker reports `quiet` was written into the agent's history on a
/// Stop, without a turn. It is delivered, not kept as joined, and opens no turn: the session
/// stays idle.
#[tokio::test]
async fn a_quiet_ack_delivers_the_input_and_opens_no_turn() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("quiet").await;
    ack_start(&mut w, &sid).await;
    let mut c = FakeClient::connect(&hub).await;
    c.subscribe(&sid, 0).await;
    let (_, r) = hub
        .post(&format!("/api/sessions/{sid}/input"), json!({"text": "A"}))
        .await;
    let a = r["event"]["event_id"].clone();
    let si = w.expect("session.input").await;
    // The agent's turn that the Stop ended: its answer is stored before the worker acks.
    let stopped = w
        .event(agent_event(
            &sid,
            "agent.message",
            json!({"text": "Stopped.", "final": true}),
        ))
        .await;
    w.reply(&si["id"], "ack", json!({"event_id": a, "quiet": true}))
        .await;
    let d = c.until("delivery").await;
    assert_eq!((&d["event_id"], &d["delivery"]), (&a, &json!("delivered")));
    assert!(d.get("joined").is_none(), "{d}");
    // The delivery notice says so, and so does the stored message (the feed places it by it).
    assert_eq!(d["quiet"], true, "{d}");
    // With the place Claude Code recorded it: the last event stored before the ack.
    assert_eq!(d["joined_after"], stopped["seq"], "{d}");
    // The hub reads a worker's frames in order: once this one is acked, so is the ack.
    w.send(
        "session.state",
        json!({"session_id": sid, "process_state": "running", "locked_by": "hqc"}),
    )
    .await;
    w.expect("ack").await;
    let v = hub.session(&sid).await;
    assert_eq!(
        (v["queue_len"].as_u64(), v["state"].as_str()),
        (Some(0), Some("idle")),
        "{v}"
    );
    let events = hub.events(&sid).await;
    let stored = events.iter().find(|e| e["event_id"] == a).unwrap();
    assert_eq!(stored["delivery"], "delivered");
    assert!(stored["payload"].get("joined").is_none(), "{stored}");
    assert_eq!(stored["payload"]["quiet"], true, "{stored}");
    assert_eq!(
        stored["payload"]["joined_after"], stopped["seq"],
        "{stored}"
    );
    // A plain ack keeps none of them.
    let (_, r) = hub
        .post(&format!("/api/sessions/{sid}/input"), json!({"text": "B"}))
        .await;
    let b = r["event"]["event_id"].clone();
    let si = w.expect("session.input").await;
    w.reply(&si["id"], "ack", json!({"event_id": b})).await;
    let d = c.until("delivery").await;
    assert_eq!(&d["event_id"], &b);
    assert!(d.get("quiet").is_none(), "{d}");
    let events = hub.events(&sid).await;
    let stored = events.iter().find(|e| e["event_id"] == b).unwrap();
    assert!(stored["payload"].get("quiet").is_none(), "{stored}");
    assert!(d.get("joined_after").is_none(), "{d}");
    assert!(stored["payload"].get("joined_after").is_none(), "{stored}");
    hub.finish().await;
}

/// SPEC §5.4, §6: `session.state.subagents` is kept on the session, in the session object and
/// its summary; a report without it is 0 (absent), and so is every session of a restarted
/// worker.
#[tokio::test]
async fn subagents_are_kept_on_the_session() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("Subagents").await;
    ack_start(&mut w, &sid).await;
    assert!(hub.session(&sid).await.get("subagents").is_none());
    let mut c = FakeClient::connect(&hub).await;
    c.send(json!({"type": "subscribe_summary"})).await;
    c.until("summary").await;

    let state = |n: Option<u32>| {
        let mut v = json!({"session_id": sid, "process_state": "running", "locked_by": "hqc"});
        if let Some(n) = n {
            v["subagents"] = json!(n);
        }
        v
    };
    w.send("session.state", state(Some(2))).await;
    w.expect("ack").await;
    assert_eq!(hub.session(&sid).await["subagents"], 2);
    loop {
        let u = c.until("session.summary").await;
        if u["session"]["subagents"] == 2 {
            break;
        }
    }
    w.send("session.state", state(None)).await;
    w.expect("ack").await;
    assert!(hub.session(&sid).await.get("subagents").is_none());

    w.send("session.state", state(Some(3))).await;
    w.expect("ack").await;
    assert_eq!(hub.session(&sid).await["subagents"], 3);
    w.close().await;
    hub.wait_session(&sid, "worker_offline", |v| v["state"] == "worker_offline")
        .await;
    let (_w, _) = FakeWorker::online_boot(&hub, &token, WS_PATH, Uuid::new_v4()).await;
    let v = hub
        .wait_session(&sid, "stopped", |v| {
            v["agent"]["process_state"] == "stopped"
        })
        .await;
    assert!(v.get("subagents").is_none(), "{v}");
    hub.finish().await;
}

/// SPEC §4, §6: `subagents.live` is not stored, and a client that subscribes gets the latest
/// list before `subscribed`. A worker that restarts while a subagent runs never sends the
/// empty list: the hub drops the kept one itself, its subscribers get an empty list, a new
/// subscriber none.
#[tokio::test]
async fn a_worker_restart_drops_the_kept_subagents() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("Subagents").await;
    ack_start(&mut w, &sid).await;
    let mut c = FakeClient::connect(&hub).await;
    c.subscribe(&sid, 0).await;

    let agents = json!([{"task_id": "a1", "description": "Fix the build", "duration_ms": 1000}]);
    let live = agent_event(&sid, "subagents.live", json!({ "agents": agents }));
    let a = w.event(live.clone()).await;
    assert_eq!(a, json!({"event_id": live["event_id"]}), "no seq");
    assert_eq!(c.until("event").await["event"], live);
    let events = hub.events(&sid).await;
    assert!(
        events.iter().all(|e| e["type"] != "subagents.live"),
        "{events:?}"
    );
    let mut late = FakeClient::connect(&hub).await;
    let backlog = late.subscribe(&sid, 0).await;
    let kept = backlog.last().unwrap();
    assert_eq!(kept["type"], "subagents.live", "{backlog:?}");
    assert_eq!(kept["payload"]["agents"][0]["task_id"], "a1");
    assert!(kept["payload"]["agents"][0]["duration_ms"].as_u64() >= Some(1000));

    w.close().await;
    hub.wait_session(&sid, "worker_offline", |v| v["state"] == "worker_offline")
        .await;
    let (_w, _) = FakeWorker::online_boot(&hub, &token, WS_PATH, Uuid::new_v4()).await;
    let gone = loop {
        let e = c.until("event").await["event"].clone();
        if e["type"] == "subagents.live" {
            break e;
        }
    };
    assert_eq!(gone["session_id"], sid.as_str());
    assert_eq!(gone["payload"]["agents"], json!([]), "{gone}");
    let mut fresh = FakeClient::connect(&hub).await;
    let backlog = fresh.subscribe(&sid, 0).await;
    assert!(
        backlog.iter().all(|e| e["type"] != "subagents.live"),
        "{backlog:?}"
    );
    hub.finish().await;
}

/// #220, SPEC 0.256: a worker restart kills the agent's background work, so the hub tells the
/// agent at once: a pending note of the owner naming what was running, which starts the session
/// on the new worker process; a second restart soon after writes no second note.
#[tokio::test]
async fn a_worker_restart_tells_the_agent_what_it_lost() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("Background work").await;
    ack_start(&mut w, &sid).await;
    let agents = json!([{"task_id": "a1", "description": "Review the \"diff\"", "duration_ms": 1000, "kind": "agent"}]);
    w.event(agent_event(
        &sid,
        "subagents.live",
        json!({ "agents": agents }),
    ))
    .await;
    w.send(
        "session.state",
        json!({"session_id": sid, "process_state": "running", "locked_by": "hqc", "subagents": 1,
               "background_tasks": 0}),
    )
    .await;
    w.expect("ack").await;
    // An idle session with nothing running gets nothing.
    let quiet = hub.create_session("Idle").await;
    ack_start(&mut w, &quiet).await;

    w.close().await;
    hub.wait_session(&sid, "worker_offline", |v| v["state"] == "worker_offline")
        .await;
    let (mut w2, _) = FakeWorker::online_boot(&hub, &token, WS_PATH, Uuid::new_v4()).await;
    let start = w2.expect("session.start").await;
    assert_eq!(start["payload"]["session_id"], sid.as_str(), "{start}");
    w2.reply(&start["id"], "ack", json!({})).await;
    let input = w2.expect("session.input").await;
    let text = input["payload"]["text"].as_str().unwrap().to_string();
    assert!(
        text.starts_with("[hqc] The worker running you restarted at "),
        "{text}"
    );
    assert!(
        text.contains(r#"subagent "Review the \"diff\"""#),
        "the description as a JSON string: {text}"
    );
    let events = hub.events(&sid).await;
    let note = events
        .iter()
        .find(|e| e["type"] == "user.message")
        .expect("the note");
    assert_eq!(note["payload"]["restart"], true);
    assert!(hub
        .events(&quiet)
        .await
        .iter()
        .all(|e| e["type"] != "user.message"));

    // The new process runs it and dies at once: no second note within ten minutes.
    w2.reply(
        &input["id"],
        "ack",
        json!({"event_id": input["payload"]["event_id"]}),
    )
    .await;
    w2.send(
        "session.state",
        json!({"session_id": sid, "process_state": "running", "locked_by": "hqc", "subagents": 0,
               "background_tasks": 2}),
    )
    .await;
    w2.close().await;
    hub.wait_session(&sid, "worker_offline", |v| v["state"] == "worker_offline")
        .await;
    let (mut w3, _) = FakeWorker::online_boot(&hub, &token, WS_PATH, Uuid::new_v4()).await;
    w3.expect_silence(Duration::from_millis(500)).await;
    let notes = hub
        .events(&sid)
        .await
        .into_iter()
        .filter(|e| e["type"] == "user.message")
        .count();
    assert_eq!(notes, 1);
    hub.finish().await;
}

/// SPEC §4: the empty list goes directly and is lost with a broken link, and a worker that
/// reconnects without a restart repeats only a list that is not empty. A `session.state` that
/// counts no subagent but a background task keeps the list, which holds the agent's background
/// commands; one that counts neither drops the kept list but its wakeups and cron jobs, one that
/// says the agent stopped drops all, and so does deleting the session; the subscribers get an
/// empty list, a new subscriber none.
#[tokio::test]
async fn a_count_of_none_drops_the_kept_subagents() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("Subagents").await;
    ack_start(&mut w, &sid).await;
    let mut c = FakeClient::connect(&hub).await;
    c.subscribe(&sid, 0).await;
    let agents = json!([{"task_id": "a1", "description": "Fix the build", "duration_ms": 1000}]);
    let live = || agent_event(&sid, "subagents.live", json!({ "agents": agents }));
    async fn next_live(c: &mut FakeClient) -> Value {
        loop {
            let e = c.until("event").await["event"].clone();
            if e["type"] == "subagents.live" {
                break e;
            }
        }
    }

    w.event(live()).await;
    assert_eq!(
        next_live(&mut c).await["payload"]["agents"][0]["task_id"],
        "a1"
    );
    w.send(
        "session.state",
        json!({"session_id": sid, "process_state": "running", "locked_by": "hqc", "subagents": 0,
               "background_tasks": 1}),
    )
    .await;
    w.expect("ack").await;
    let mut kept = FakeClient::connect(&hub).await;
    let backlog = kept.subscribe(&sid, 0).await;
    assert!(
        backlog
            .iter()
            .any(|e| e["type"] == "subagents.live" && e["payload"]["agents"][0]["task_id"] == "a1"),
        "{backlog:?}"
    );
    // No empty list came between: the next one the subscriber gets is the worker's.
    w.event(live()).await;
    assert_eq!(
        next_live(&mut c).await["payload"]["agents"][0]["task_id"],
        "a1"
    );
    w.send(
        "session.state",
        json!({"session_id": sid, "process_state": "running", "locked_by": "hqc", "subagents": 0}),
    )
    .await;
    w.expect("ack").await;
    assert_eq!(next_live(&mut c).await["payload"]["agents"], json!([]));

    // The wakeups and cron jobs the agent armed wait while it is idle: they stay, the rest of
    // the list goes, and the subscribers get the timers only.
    let timers = json!([
        {"task_id": "a1", "description": "Fix the build", "duration_ms": 1000},
        {"task_id": "w1", "description": "Check again", "duration_ms": 1000, "kind": "wakeup",
         "due_in_ms": 60_000},
        {"task_id": "c1", "description": "Poll CI", "activity": "Every 5 minutes",
         "duration_ms": 1000, "kind": "cron", "due_in_ms": 90_000},
    ]);
    w.event(agent_event(
        &sid,
        "subagents.live",
        json!({ "agents": timers }),
    ))
    .await;
    next_live(&mut c).await;
    w.send(
        "session.state",
        json!({"session_id": sid, "process_state": "running", "locked_by": "hqc", "subagents": 0}),
    )
    .await;
    w.expect("ack").await;
    let left = next_live(&mut c).await;
    let ids: Vec<&Value> = left["payload"]["agents"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| &a["task_id"])
        .collect();
    assert_eq!(ids, ["w1", "c1"], "{left}");
    let mut late = FakeClient::connect(&hub).await;
    let backlog = late.subscribe(&sid, 0).await;
    let kept = backlog
        .iter()
        .find(|e| e["type"] == "subagents.live")
        .unwrap();
    assert_eq!(
        kept["payload"]["agents"].as_array().unwrap().len(),
        2,
        "{backlog:?}"
    );
    assert!(kept["payload"]["agents"][0]["due_in_ms"].as_u64() <= Some(60_000));
    // The empty list from the worker ends the timers too.
    w.event(agent_event(&sid, "subagents.live", json!({ "agents": [] })))
        .await;
    assert_eq!(next_live(&mut c).await["payload"]["agents"], json!([]));
    let mut fresh = FakeClient::connect(&hub).await;
    let backlog = fresh.subscribe(&sid, 0).await;
    assert!(
        backlog.iter().all(|e| e["type"] != "subagents.live"),
        "{backlog:?}"
    );
    // A stopped agent's timers died with its process: its `session.state` drops them, its
    // empty list may have been lost with the link.
    w.event(agent_event(
        &sid,
        "subagents.live",
        json!({ "agents": timers }),
    ))
    .await;
    next_live(&mut c).await;
    w.send(
        "session.state",
        json!({"session_id": sid, "process_state": "stopped", "locked_by": "none"}),
    )
    .await;
    w.expect("ack").await;
    assert_eq!(next_live(&mut c).await["payload"]["agents"], json!([]));

    w.event(live()).await;
    assert_eq!(
        next_live(&mut c).await["payload"]["agents"][0]["task_id"],
        "a1"
    );
    assert_eq!(hub.delete(&format!("/api/sessions/{sid}")).await, 204);
    assert_eq!(next_live(&mut c).await["payload"]["agents"], json!([]));
    hub.finish().await;
}

/// SPEC §5.4, §6: `session.state.background_tasks` is kept on the session, in the session object
/// and its summary; the report of a stopped agent is 0 (absent), and so is every session of a
/// restarted worker.
#[tokio::test]
async fn background_tasks_are_kept_on_the_session() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("Background tasks").await;
    ack_start(&mut w, &sid).await;
    assert!(hub.session(&sid).await.get("background_tasks").is_none());
    let mut c = FakeClient::connect(&hub).await;
    c.send(json!({"type": "subscribe_summary"})).await;
    c.until("summary").await;

    let running = json!({"session_id": sid, "process_state": "running", "locked_by": "hqc",
        "background_tasks": 1});
    w.send("session.state", running.clone()).await;
    w.expect("ack").await;
    assert_eq!(hub.session(&sid).await["background_tasks"], 1);
    loop {
        let u = c.until("session.summary").await;
        if u["session"]["background_tasks"] == 1 {
            break;
        }
    }
    w.send(
        "session.state",
        json!({"session_id": sid, "process_state": "stopped", "locked_by": "none"}),
    )
    .await;
    w.expect("ack").await;
    assert!(hub.session(&sid).await.get("background_tasks").is_none());

    w.send("session.state", running).await;
    w.expect("ack").await;
    assert_eq!(hub.session(&sid).await["background_tasks"], 1);
    w.close().await;
    hub.wait_session(&sid, "worker_offline", |v| v["state"] == "worker_offline")
        .await;
    let (_w, _) = FakeWorker::online_boot(&hub, &token, WS_PATH, Uuid::new_v4()).await;
    let v = hub
        .wait_session(&sid, "stopped", |v| {
            v["agent"]["process_state"] == "stopped"
        })
        .await;
    assert!(v.get("background_tasks").is_none(), "{v}");
    hub.finish().await;
}

/// SPEC §5.4, §6: `session.state.background_quiet` is kept on the session, in the session object
/// and its summary; a change of it alone reaches the clients, a report without it and the
/// agent's stop drop it.
#[tokio::test]
async fn background_quiet_is_kept_on_the_session() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("Background quiet").await;
    ack_start(&mut w, &sid).await;
    assert!(hub.session(&sid).await.get("background_quiet").is_none());
    let mut c = FakeClient::connect(&hub).await;
    c.send(json!({"type": "subscribe_summary"})).await;
    c.until("summary").await;

    let state = |quiet: bool| {
        let mut v = json!({"session_id": sid, "process_state": "running", "locked_by": "hqc",
            "background_tasks": 1});
        if quiet {
            v["background_quiet"] = json!(true);
        }
        v
    };
    w.send("session.state", state(false)).await;
    w.expect("ack").await;
    assert!(hub.session(&sid).await.get("background_quiet").is_none());
    w.send("session.state", state(true)).await;
    w.expect("ack").await;
    assert_eq!(hub.session(&sid).await["background_quiet"], true);
    loop {
        let u = c.until("session.summary").await;
        if u["session"]["background_quiet"] == true {
            break;
        }
    }
    w.send("session.state", state(false)).await;
    w.expect("ack").await;
    assert!(hub.session(&sid).await.get("background_quiet").is_none());
    loop {
        let u = c.until("session.summary").await;
        if u["session"].get("background_quiet").is_none() {
            break;
        }
    }

    w.send("session.state", state(true)).await;
    w.expect("ack").await;
    assert_eq!(hub.session(&sid).await["background_quiet"], true);
    w.send(
        "session.state",
        json!({"session_id": sid, "process_state": "stopped", "locked_by": "none",
            "background_quiet": true}),
    )
    .await;
    w.expect("ack").await;
    assert!(hub.session(&sid).await.get("background_quiet").is_none());
    hub.finish().await;
}

/// SPEC §4, §6: `tokens.rate` is transport only (no `seq`, not stored); the hub keeps the rate
/// in memory for the session object and its summary, and 0 drops it (absent).
#[tokio::test]
async fn token_rate_is_kept_on_the_session() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("Token rate").await;
    ack_start(&mut w, &sid).await;
    assert!(hub.session(&sid).await.get("output_per_s").is_none());
    let mut c = FakeClient::connect(&hub).await;
    c.send(json!({"type": "subscribe_summary"})).await;
    c.until("summary").await;

    let rate = agent_event(&sid, "tokens.rate", json!({"output_per_s": 42}));
    let a = w.event(rate.clone()).await;
    assert_eq!(
        a,
        json!({"event_id": rate["event_id"]}),
        "no seq for tokens.rate"
    );
    assert_eq!(hub.session(&sid).await["output_per_s"], 42);
    loop {
        let u = c.until("session.summary").await;
        if u["session"]["output_per_s"] == 42 {
            break;
        }
    }
    w.event(agent_event(&sid, "tokens.rate", json!({"output_per_s": 0})))
        .await;
    assert!(hub.session(&sid).await.get("output_per_s").is_none());
    loop {
        let u = c.until("session.summary").await;
        if u["session"].get("output_per_s").is_none() {
            break;
        }
    }
    // A rate goes with its worker: a 0 sent while it was away would be lost.
    w.event(agent_event(
        &sid,
        "tokens.rate",
        json!({"output_per_s": 42}),
    ))
    .await;
    assert_eq!(hub.session(&sid).await["output_per_s"], 42);
    w.close().await;
    // The hub drops the rates after it has taken the worker off, past a read of the database.
    hub.wait_session(&sid, "worker_offline without a rate", |v| {
        v["state"] == "worker_offline" && v.get("output_per_s").is_none()
    })
    .await;
    // A connection that replaces one the hub still holds: the rates go with the old one.
    let (mut w2, _) = FakeWorker::online_boot(&hub, &token, WS_PATH, Uuid::new_v4()).await;
    w2.event(agent_event(
        &sid,
        "tokens.rate",
        json!({"output_per_s": 42}),
    ))
    .await;
    assert_eq!(hub.session(&sid).await["output_per_s"], 42);
    let (_w3, _) = FakeWorker::online_boot(&hub, &token, WS_PATH, Uuid::new_v4()).await;
    assert!(hub.session(&sid).await.get("output_per_s").is_none());
    let events = hub.events(&sid).await;
    assert!(events.iter().all(|e| e["type"] != "tokens.rate"));
    hub.finish().await;
}

/// SPEC §5.3, §5.4, §6: `session.state.foreground_calls` is kept on the session, in the session
/// object and its summary, and goes when the agent stops and when its worker restarts;
/// `POST .../background` reaches the worker as `session.background`, a `call_id` that is empty,
/// too long or has a NUL is refused.
#[tokio::test]
async fn a_foreground_call_goes_to_the_background() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("Foreground calls").await;
    ack_start(&mut w, &sid).await;
    assert!(hub.session(&sid).await.get("foreground_calls").is_none());
    let mut c = FakeClient::connect(&hub).await;
    c.send(json!({"type": "subscribe_summary"})).await;
    c.until("summary").await;

    let call = "toolu_01FoCFY4DmUbVxXAembc44PX";
    let running = json!({"session_id": sid, "process_state": "running", "locked_by": "hqc",
        "foreground_calls": [call]});
    w.send("session.state", running.clone()).await;
    w.expect("ack").await;
    assert_eq!(hub.session(&sid).await["foreground_calls"], json!([call]));
    loop {
        let u = c.until("session.summary").await;
        if u["session"]["foreground_calls"] == json!([call]) {
            break;
        }
    }

    // The worker is trusted for the list, not for its size: 64 unique ids of 1..=128 bytes
    // without whitespace or control characters are kept.
    let many: Vec<String> = (0..70).map(|i| format!("toolu_{i:02}")).collect();
    let mut flood = vec![
        call.to_string(),
        call.to_string(),
        String::new(),
        "x".repeat(129),
    ];
    flood.push("toolu_\n1".into());
    flood.extend(many.iter().cloned());
    let flooded = json!({"session_id": sid, "process_state": "running", "locked_by": "hqc",
        "foreground_calls": flood});
    w.send("session.state", flooded).await;
    w.expect("ack").await;
    let mut kept = vec![call.to_string()];
    kept.extend(many.iter().take(63).cloned());
    assert_eq!(hub.session(&sid).await["foreground_calls"], json!(kept));
    w.send("session.state", running.clone()).await;
    w.expect("ack").await;

    let path = format!("/api/sessions/{sid}/background");
    let (s, r) = hub.post(&path, json!({"call_id": call})).await;
    assert_eq!((s, r["sent"].as_bool()), (200, Some(true)));
    let f = w.expect("session.background").await;
    assert_eq!(f["payload"], json!({"session_id": sid, "call_id": call}));
    let long = "x".repeat(129);
    for bad in ["", "toolu_\u{0}", long.as_str()] {
        let (s, _) = hub.post(&path, json!({"call_id": bad})).await;
        assert_eq!(s, 400, "{bad:?}");
    }

    w.send(
        "session.state",
        json!({"session_id": sid, "process_state": "stopped", "locked_by": "none"}),
    )
    .await;
    w.expect("ack").await;
    assert!(hub.session(&sid).await.get("foreground_calls").is_none());

    w.send("session.state", running).await;
    w.expect("ack").await;
    assert_eq!(hub.session(&sid).await["foreground_calls"], json!([call]));
    w.close().await;
    hub.wait_session(&sid, "worker_offline", |v| v["state"] == "worker_offline")
        .await;
    let (_w, _) = FakeWorker::online_boot(&hub, &token, WS_PATH, Uuid::new_v4()).await;
    // The list goes right after the process state, outside its statement.
    hub.wait_session(&sid, "stopped, no foreground calls", |v| {
        v["agent"]["process_state"] == "stopped" && v.get("foreground_calls").is_none()
    })
    .await;
    hub.finish().await;
}

/// SPEC 0.232, §5.3, §17.5: `POST .../side_question` stores the owner's `side.question` and
/// sends the worker `session.side_question` with the earlier side questions that got an answer
/// (not one that got an error) after the owner's last message; the worker's `side.answer` is
/// stored, and the agent gets none of it as input.
#[tokio::test]
async fn a_side_question_is_stored_and_asked_of_the_worker() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("Side questions").await;
    ack_start(&mut w, &sid).await;
    let path = format!("/api/sessions/{sid}/side_question");
    let ask = |text: &'static str| {
        let (hub, path) = (&hub, &path);
        async move {
            let (s, r) = hub.post(path, json!({ "text": text })).await;
            assert_eq!(s, 201, "{r}");
            assert_eq!(r["event"]["type"], "side.question", "{r}");
            assert_eq!(r["event"]["author"]["kind"], "user", "{r}");
            assert_eq!(r["event"]["payload"], json!({ "text": text }), "{r}");
            r["event"]["event_id"].clone()
        }
    };

    let q1 = ask("What now?").await;
    let f = w.expect("session.side_question").await;
    assert_eq!(
        f["payload"],
        json!({"session_id": sid, "event_id": q1, "question": "What now?"})
    );
    w.reply(&f["id"], "ack", json!({})).await;
    let ack = w
        .event(agent_event(
            &sid,
            "side.answer",
            json!({"question": q1, "text": "It reads."}),
        ))
        .await;
    assert!(ack["seq"].is_u64(), "{ack}");

    let q2 = ask("And then?").await;
    let f = w.expect("session.side_question").await;
    assert_eq!(f["payload"]["event_id"], q2);
    assert_eq!(
        f["payload"]["history"],
        json!([{"question": "What now?", "response": "It reads."}])
    );
    w.event(agent_event(
        &sid,
        "side.answer",
        json!({"question": q2, "error": "Side question cancelled"}),
    ))
    .await;

    // The failed one is not in the history.
    ask("Once more?").await;
    let f = w.expect("session.side_question").await;
    assert_eq!(
        f["payload"]["history"],
        json!([{"question": "What now?", "response": "It reads."}])
    );

    // A message of the owner starts the history over, and it is the only input the agent gets.
    let (s, r) = hub
        .post(
            &format!("/api/sessions/{sid}/input"),
            json!({"text": "go on"}),
        )
        .await;
    assert_eq!(s, 201, "{r}");
    let input = w.expect("session.input").await;
    assert_eq!(input["payload"]["event_id"], r["event"]["event_id"]);
    ask("After the message?").await;
    let f = w.expect("session.side_question").await;
    assert!(f["payload"].get("history").is_none(), "{f}");
    hub.finish().await;
}

/// SPEC 0.232, §5.3, §17.5: a side question for an agent whose process is not started on this
/// connection (a pause ended it) starts it first, with `session.start`, then asks.
#[tokio::test]
async fn a_side_question_starts_an_agent_that_is_not_started() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("Side start").await;
    ack_start(&mut w, &sid).await;
    let (s, _) = hub
        .post(&format!("/api/sessions/{sid}/pause"), json!({}))
        .await;
    assert_eq!(s, 200);
    w.expect("session.kill").await;
    // The pause is lifted behind the hub's back, so that only the missing start remains.
    sqlx::query("UPDATE sessions SET paused_at = NULL WHERE id = $1")
        .bind(sid.parse::<Uuid>().unwrap())
        .execute(&hub.app.db)
        .await
        .unwrap();
    let (s, r) = hub
        .post(
            &format!("/api/sessions/{sid}/side_question"),
            json!({"text": "Still there?"}),
        )
        .await;
    assert_eq!(s, 201, "{r}");
    let start = ack_start(&mut w, &sid).await;
    assert_eq!(start["payload"]["mode"], "resume");
    assert_eq!(start["payload"]["no_wait"], true, "{start}");
    let f = w.expect("session.side_question").await;
    assert_eq!(f["payload"]["event_id"], r["event"]["event_id"]);
    hub.finish().await;
}

/// SPEC 0.232, §5.3: the `session.start` of an ordinary session does not carry `no_wait`.
#[tokio::test]
async fn an_ordinary_start_does_not_carry_no_wait() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("Ordinary").await;
    let start = ack_start(&mut w, &sid).await;
    assert!(start["payload"].get("no_wait").is_none(), "{start}");
    hub.finish().await;
}

/// SPEC 0.232, §17.5: an `error` the worker answers `session.side_question` with is stored as
/// the question's `side.answer {error}`, so the block does not wait for ever.
#[tokio::test]
async fn a_side_question_the_worker_refuses_gets_its_error() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("Side refused").await;
    ack_start(&mut w, &sid).await;
    let q = ask_side(&hub, &sid, "Why?").await;
    let f = w.expect("session.side_question").await;
    w.reply(
        &f["id"],
        "error",
        json!({"code": "unknown_session", "message": "session is not started on this worker; send session.start first", "retryable": false}),
    )
    .await;
    let events = hub
        .wait_events(&sid, "the error answer", |e| {
            e.iter().any(|e| e["type"] == "side.answer")
        })
        .await;
    let answers: Vec<_> = events
        .iter()
        .filter(|e| e["type"] == "side.answer")
        .collect();
    assert_eq!(answers.len(), 1, "{events:?}");
    assert_eq!(
        answers[0]["payload"],
        json!({"question": q["event_id"], "error": "session is not started on this worker; send session.start first"})
    );
    hub.finish().await;
}

/// SPEC 0.232, §17.5: when the worker's connection closes, every side question of its sessions
/// that has no answer gets the error "The worker went offline before the answer"; an answered
/// one does not.
#[tokio::test]
async fn a_side_question_of_a_worker_that_goes_offline_is_answered_with_an_error() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("Side offline").await;
    ack_start(&mut w, &sid).await;
    let answered = ask_side(&hub, &sid, "Answered?").await;
    w.expect("session.side_question").await;
    w.event(agent_event(
        &sid,
        "side.answer",
        json!({"question": answered["event_id"], "text": "Yes."}),
    ))
    .await;
    let open = ask_side(&hub, &sid, "Open?").await;
    w.expect("session.side_question").await;
    w.close().await;
    let events = hub
        .wait_events(&sid, "the offline answer", |e| {
            e.iter().filter(|e| e["type"] == "side.answer").count() == 2
        })
        .await;
    let answers: Vec<_> = events
        .iter()
        .filter(|e| e["type"] == "side.answer")
        .map(|e| e["payload"].clone())
        .collect();
    assert_eq!(
        answers,
        [
            json!({"question": answered["event_id"], "text": "Yes."}),
            json!({"question": open["event_id"], "error": "The worker went offline before the answer"}),
        ]
    );
    hub.finish().await;
}

/// The `side.answer` payloads among `events`.
fn side_answers(events: &[Value]) -> Vec<Value> {
    events
        .iter()
        .filter(|e| e["type"] == "side.answer")
        .map(|e| e["payload"].clone())
        .collect()
}

/// SPEC 0.232, §17.5: a connection that a second `hello` of the same worker replaces answers
/// none of its open side questions: each gets the error, as when the connection closes alone.
#[tokio::test]
async fn a_side_question_of_a_replaced_connection_is_answered_with_an_error() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w1, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("Side replaced").await;
    ack_start(&mut w1, &sid).await;
    let q = ask_side(&hub, &sid, "Open?").await;
    w1.expect("session.side_question").await;
    // The worker connects again (a network switch): the hub drops the old connection, whose
    // socket the worker then closes.
    let (_w2, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    w1.close().await;
    let events = hub
        .wait_events(&sid, "the offline answer", |e| {
            e.iter().any(|e| e["type"] == "side.answer")
        })
        .await;
    assert_eq!(
        side_answers(&events),
        [json!({"question": q["event_id"], "error": "The worker went offline before the answer"})]
    );
    hub.finish().await;
}

/// SPEC 0.232, §17.5: the cleanup of a replaced connection leaves alone a question asked
/// through the new one before the old one closed.
#[tokio::test]
async fn a_side_question_of_the_new_connection_is_not_touched_by_the_old_ones_cleanup() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w1, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("Side new connection").await;
    ack_start(&mut w1, &sid).await;
    let old = ask_side(&hub, &sid, "Old?").await;
    w1.expect("session.side_question").await;
    let (mut w2, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    // Asked through the new connection while the old one is still open: a cleanup of every
    // question of the worker would answer it too.
    let new = ask_side(&hub, &sid, "New?").await;
    ack_start(&mut w2, &sid).await;
    let f = w2.expect("session.side_question").await;
    assert_eq!(f["payload"]["event_id"], new["event_id"]);
    w1.close().await;
    // The old connection's cleanup has run once its question is answered.
    let events = hub
        .wait_events(&sid, "the offline answer", |e| {
            e.iter().any(|e| e["type"] == "side.answer")
        })
        .await;
    assert_eq!(
        side_answers(&events),
        [
            json!({"question": old["event_id"], "error": "The worker went offline before the answer"})
        ]
    );
    // The new connection answers its own question as usual.
    w2.event(agent_event(
        &sid,
        "side.answer",
        json!({"question": new["event_id"], "text": "Here."}),
    ))
    .await;
    let events = hub
        .wait_events(&sid, "the answer of the new connection", |e| {
            e.iter().filter(|e| e["type"] == "side.answer").count() == 2
        })
        .await;
    assert_eq!(
        side_answers(&events)[1],
        json!({"question": new["event_id"], "text": "Here."})
    );
    hub.finish().await;
}

/// SPEC 0.232, §5.3, §17.5: a side question is refused for an empty text (400), a room (`409
/// room`), an archived session, one VS Code holds, a paused one and one whose worker is away;
/// nothing is stored or sent then.
#[tokio::test]
async fn a_side_question_is_refused_where_it_cannot_be_asked() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let pid = hub.personal_project().await;
    let refused = |sid: String, status: u16, error: &'static str| {
        let hub = &hub;
        async move {
            let (s, r) = hub
                .post(
                    &format!("/api/sessions/{sid}/side_question"),
                    json!({"text": "Why?"}),
                )
                .await;
            assert_eq!((s, r["error"].as_str()), (status, Some(error)), "{r}");
            let events = hub.events(&sid).await;
            assert!(
                events.iter().all(|e| e["type"] != "side.question"),
                "{events:?}"
            );
        }
    };

    let plain = hub.create_session("Plain").await;
    ack_start(&mut w, &plain).await;
    let (s, r) = hub
        .post(
            &format!("/api/sessions/{plain}/side_question"),
            json!({"text": "  "}),
        )
        .await;
    assert_eq!(s, 400, "{r}");

    let (s, room) = hub
        .post(
            &format!("/api/projects/{pid}/rooms"),
            json!({"mode": "council", "agents": [{"model": "opus"}]}),
        )
        .await;
    assert_eq!(s, 201, "{room}");
    refused(room["id"].as_str().unwrap().to_string(), 409, "room").await;

    let held = hub.create_session("Held").await;
    ack_start(&mut w, &held).await;
    sqlx::query("UPDATE sessions SET locked_by = 'vscode' WHERE id = $1")
        .bind(held.parse::<Uuid>().unwrap())
        .execute(&hub.app.db)
        .await
        .unwrap();
    refused(held, 409, "locked_vscode").await;

    let paused = hub.create_session("Paused").await;
    ack_start(&mut w, &paused).await;
    let (s, _) = hub
        .post(&format!("/api/sessions/{paused}/pause"), json!({}))
        .await;
    assert_eq!(s, 200);
    w.expect("session.kill").await;
    refused(paused, 409, "paused").await;

    let archived = hub.create_session("Archived").await;
    ack_start(&mut w, &archived).await;
    let (s, _) = hub
        .post(&format!("/api/sessions/{archived}/archive"), json!({}))
        .await;
    assert_eq!(s, 200);
    refused(archived, 409, "archived").await;

    w.close().await;
    hub.wait_session(&plain, "worker_offline", |v| v["state"] == "worker_offline")
        .await;
    refused(plain, 409, "worker_offline").await;
    hub.finish().await;
}

/// Asks `text` as a side question of session `sid`; the stored `side.question`.
async fn ask_side(hub: &TestHub, sid: &str, text: &str) -> Value {
    let (s, r) = hub
        .post(
            &format!("/api/sessions/{sid}/side_question"),
            json!({ "text": text }),
        )
        .await;
    assert_eq!(s, 201, "{r}");
    r["event"].clone()
}

/// SPEC 0.232, §4, §17.5: the hub stores a worker's `side.answer` only when it names a
/// `side.question` of the same session that has no answer yet; any other is acknowledged
/// without a `seq` and not stored.
#[tokio::test]
async fn a_side_answer_is_stored_only_for_an_open_question_of_its_session() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("Mine").await;
    ack_start(&mut w, &sid).await;
    let other = hub.create_session("Other").await;
    ack_start(&mut w, &other).await;
    let mine = ask_side(&hub, &sid, "Mine?").await;
    w.expect("session.side_question").await;
    let theirs = ask_side(&hub, &other, "Theirs?").await;
    w.expect("session.side_question").await;
    let answer = |q: &Value, text: &str| json!({"question": q, "text": text});

    // The other session's question, named in this session's feed, and one that is not there.
    let ack = w
        .event(agent_event(
            &sid,
            "side.answer",
            answer(&theirs["event_id"], "Not mine."),
        ))
        .await;
    assert!(ack["seq"].is_null(), "{ack}");
    let ack = w
        .event(agent_event(
            &sid,
            "side.answer",
            answer(&json!(Uuid::now_v7()), "No such question."),
        ))
        .await;
    assert!(ack["seq"].is_null(), "{ack}");
    // A message is no question either.
    let (_, r) = hub
        .post(&format!("/api/sessions/{sid}/input"), json!({"text": "hi"}))
        .await;
    w.expect("session.input").await;
    let ack = w
        .event(agent_event(
            &sid,
            "side.answer",
            answer(&r["event"]["event_id"], "Not a question."),
        ))
        .await;
    assert!(ack["seq"].is_null(), "{ack}");

    let first = agent_event(&sid, "side.answer", answer(&mine["event_id"], "First."));
    let ack = w.event(first.clone()).await;
    assert!(ack["seq"].is_u64(), "{ack}");
    // The same answer sent again after a lost ack gets its seq; a second one is dropped.
    let again = w.event(first).await;
    assert_eq!(again["seq"], ack["seq"], "{again}");
    let ack = w
        .event(agent_event(
            &sid,
            "side.answer",
            answer(&mine["event_id"], "Second."),
        ))
        .await;
    assert!(ack["seq"].is_null(), "{ack}");

    let texts = |events: Vec<Value>| -> Vec<Value> {
        events
            .iter()
            .filter(|e| e["type"] == "side.answer")
            .map(|e| e["payload"]["text"].clone())
            .collect()
    };
    assert_eq!(texts(hub.events(&sid).await), [json!("First.")]);
    assert!(texts(hub.events(&other).await).is_empty());
    hub.finish().await;
}

/// SPEC 0.232, §6: a side question asked while the agent's text is being written is marked
/// `during_text`, so clients show its block under that text; once the text is stored, the next
/// has no mark.
#[tokio::test]
async fn a_side_question_during_the_answer_text_is_marked() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("during").await;
    ack_start(&mut w, &sid).await;
    w.event(agent_event(&sid, "agent.delta", json!({"text": "Writ"})))
        .await;
    let during = ask_side(&hub, &sid, "Meanwhile?").await;
    assert_eq!(during["payload"]["during_text"], true, "{during}");
    w.expect("session.side_question").await;
    w.event(agent_event(
        &sid,
        "agent.message",
        json!({"text": "Writing", "final": false}),
    ))
    .await;
    let after = ask_side(&hub, &sid, "After?").await;
    assert!(after["payload"].get("during_text").is_none(), "{after}");
    hub.finish().await;
}

/// SPEC 0.232: a side question is refused with `409 not_askable` for a session whose runtime is
/// not Claude Code, and another owner's session is not found; nothing is stored or sent.
#[tokio::test]
async fn a_side_question_is_not_asked_of_another_runtime_or_owner() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("Acp").await;
    ack_start(&mut w, &sid).await;
    sqlx::query("UPDATE sessions SET runtime = 'acp' WHERE id = $1")
        .bind(sid.parse::<Uuid>().unwrap())
        .execute(&hub.app.db)
        .await
        .unwrap();
    let path = |sid: &str| format!("/api/sessions/{sid}/side_question");
    let (s, r) = hub.post(&path(&sid), json!({"text": "Why?"})).await;
    assert_eq!((s, r["error"].as_str()), (409, Some("not_askable")), "{r}");
    assert!(hub
        .events(&sid)
        .await
        .iter()
        .all(|e| e["type"] != "side.question"));

    let db = &hub.app.db;
    let stranger = hqc_hub::db::ensure_user(db, "stranger-side@example.com")
        .await
        .unwrap();
    let project = hqc_hub::db::create_project(db, stranger.id, "Theirs", "")
        .await
        .unwrap();
    let theirs = hqc_hub::db::create_session(
        db,
        hqc_hub::db::NewSession {
            project_id: project.id,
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
        .post(&path(&theirs.to_string()), json!({"text": "Why?"}))
        .await;
    assert_eq!(s, 404);
    hub.finish().await;
}

/// SPEC §5.3, §6: `POST .../mcp/reconnect` asks the running agent's worker with
/// `session.mcp_reconnect` and answers with what came of it; with no agent running it says so,
/// another user's session is not found, and the server's name is one line.
#[tokio::test]
async fn an_mcp_server_is_reconnected() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, hello) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("Reconnect").await;
    ack_start(&mut w, &sid).await;
    let path = |sid: &str| format!("/api/sessions/{sid}/mcp/reconnect");
    let body = || json!({"server": "gworkspace"});
    let not_running = (
        409,
        json!({
            "error": "not_running",
            "message": "the agent is not running: its next message starts it with all its servers",
        }),
    );

    // The agent has not reported a running process.
    assert_eq!(hub.post(&path(&sid), body()).await, not_running);

    let state = json!({"session_id": sid, "process_state": "running", "locked_by": "hqc"});
    w.send("session.state", state).await;
    w.expect("ack").await;

    let answer = async {
        let f = w.expect("session.mcp_reconnect").await;
        assert_eq!(
            f["payload"],
            json!({"request_id": f["id"], "session_id": sid, "server": "gworkspace"})
        );
        w.reply(
            &f["id"],
            "result",
            json!({"request_id": f["id"], "mcp_status": "connected"}),
        )
        .await;
        w
    };
    let p = path(&sid);
    let (r, mut w) = tokio::join!(hub.post(&p, body()), answer);
    assert_eq!(
        r,
        (200, json!({"server": "gworkspace", "status": "connected"}))
    );

    for (code, message, expected) in [
        (
            "mcp_reconnect_failed",
            "Connection closed",
            (
                422,
                json!({"error": "mcp_reconnect_failed", "message": "Connection closed"}),
            ),
        ),
        // The process stopped before the worker got the frame.
        (
            "not_running",
            "the agent is not running",
            not_running.clone(),
        ),
        // A worker from before the frame.
        (
            "invalid_frame",
            "unknown variant",
            (
                502,
                json!({"error": "invalid_frame", "message": "unknown variant"}),
            ),
        ),
    ] {
        let answer = async {
            let f = w.expect("session.mcp_reconnect").await;
            w.reply(
                &f["id"],
                "error",
                json!({"code": code, "message": message, "retryable": false}),
            )
            .await;
            w
        };
        let (r, back) = tokio::join!(hub.post(&p, body()), answer);
        w = back;
        assert_eq!(r, expected, "{code}");
    }

    for bad in ["".to_string(), "two\nlines".to_string(), "x".repeat(201)] {
        let (s, r) = hub.post(&p, json!({"server": bad})).await;
        assert_eq!(s, 400, "{bad:?} {r}");
    }

    let db = &hub.app.db;
    let stranger = hqc_hub::db::ensure_user(db, "stranger-mcp@example.com")
        .await
        .unwrap();
    let project = hqc_hub::db::create_project(db, stranger.id, "Theirs", "")
        .await
        .unwrap();
    let theirs = hqc_hub::db::create_session(
        db,
        hqc_hub::db::NewSession {
            project_id: project.id,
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
    let (s, _) = hub.post(&path(&theirs.to_string()), body()).await;
    assert_eq!(s, 404);

    // Where the session takes none.
    let refused = |sid: String, error: &'static str| {
        let (hub, path) = (&hub, path(&sid));
        async move {
            let (s, r) = hub.post(&path, json!({"server": "gworkspace"})).await;
            assert_eq!((s, r["error"].as_str()), (409, Some(error)), "{r}");
        }
    };
    refused(
        hello["payload"]["system_session_id"]
            .as_str()
            .unwrap()
            .to_string(),
        "system_session",
    )
    .await;
    let pid = hub.personal_project().await;
    let (s, room) = hub
        .post(
            &format!("/api/projects/{pid}/rooms"),
            json!({"mode": "council", "agents": [{"model": "opus"}]}),
        )
        .await;
    assert_eq!(s, 201, "{room}");
    refused(room["id"].as_str().unwrap().to_string(), "room").await;
    sqlx::query("UPDATE sessions SET locked_by = 'vscode' WHERE id = $1")
        .bind(uuid::Uuid::parse_str(&sid).unwrap())
        .execute(db)
        .await
        .unwrap();
    refused(sid.clone(), "locked_vscode").await;
    sqlx::query("UPDATE sessions SET locked_by = 'hqc', archived = true WHERE id = $1")
        .bind(uuid::Uuid::parse_str(&sid).unwrap())
        .execute(db)
        .await
        .unwrap();
    refused(sid.clone(), "archived").await;
    sqlx::query("UPDATE sessions SET archived = false WHERE id = $1")
        .bind(uuid::Uuid::parse_str(&sid).unwrap())
        .execute(db)
        .await
        .unwrap();

    w.close().await;
    // The connection is dropped a moment after the socket closes.
    let offline = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let (s, r) = hub.post(&p, body()).await;
            if r["error"] == "worker_offline" {
                return s;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    });
    assert_eq!(offline.await.expect("worker_offline"), 409);
    hub.finish().await;
}

/// SPEC §5.3, §6: `POST .../tasks/{task_id}/stop` reaches the worker as `session.stop_task`; a
/// `task_id` that is too long or has a NUL is refused, another user's session is not found,
/// the worker's service session takes none, and with the worker away nothing is sent.
#[tokio::test]
async fn a_task_is_stopped_alone() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, hello) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("Stop a task").await;
    ack_start(&mut w, &sid).await;

    let task = "a52af2b436ded4cea";
    let path = |sid: &str, task: &str| format!("/api/sessions/{sid}/tasks/{task}/stop");
    let (s, r) = hub.post(&path(&sid, task), json!({})).await;
    assert_eq!((s, r["sent"].as_bool()), (200, Some(true)), "{r}");
    let f = w.expect("session.stop_task").await;
    assert_eq!(f["payload"], json!({"session_id": sid, "task_id": task}));
    let long = "x".repeat(129);
    for bad in [long.as_str(), "a52af%00"] {
        let (s, _) = hub.post(&path(&sid, bad), json!({})).await;
        assert_eq!(s, 400, "{bad:?}");
    }

    let db = &hub.app.db;
    let stranger = hqc_hub::db::ensure_user(db, "stranger-stop@example.com")
        .await
        .unwrap();
    let project = hqc_hub::db::create_project(db, stranger.id, "Theirs", "")
        .await
        .unwrap();
    let theirs = hqc_hub::db::create_session(
        db,
        hqc_hub::db::NewSession {
            project_id: project.id,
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
    let (s, _) = hub.post(&path(&theirs.to_string(), task), json!({})).await;
    assert_eq!(s, 404);
    let service = hello["payload"]["system_session_id"].as_str().unwrap();
    let (s, v) = hub.post(&path(service, task), json!({})).await;
    assert_eq!(
        (s, v["error"].as_str()),
        (409, Some("system_session")),
        "{v}"
    );

    w.close().await;
    hub.wait_session(&sid, "worker_offline", |v| v["state"] == "worker_offline")
        .await;
    let (s, r) = hub.post(&path(&sid, task), json!({})).await;
    assert_eq!((s, r["sent"].as_bool()), (200, Some(false)), "{r}");
    hub.finish().await;
}

/// SPEC §5.3, §6: `POST .../tasks/{task_id}/long_run_notes` reaches the worker as
/// `session.long_run_notes` with its `on`; a `task_id` that is too long or has a NUL is
/// refused, a body without `on` is `422`, another user's session is not found, the worker's
/// service session takes none, and with the worker away nothing is sent.
#[tokio::test]
async fn long_run_notes_of_a_task_are_turned_off_and_on() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, hello) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("Notes of a task").await;
    ack_start(&mut w, &sid).await;

    let task = "b8u7w72e4";
    let path = |sid: &str, task: &str| format!("/api/sessions/{sid}/tasks/{task}/long_run_notes");
    for on in [false, true] {
        let (s, r) = hub.post(&path(&sid, task), json!({"on": on})).await;
        assert_eq!((s, r["sent"].as_bool()), (200, Some(true)), "{r}");
        let f = w.expect("session.long_run_notes").await;
        assert_eq!(
            f["payload"],
            json!({"session_id": sid, "task_id": task, "on": on})
        );
    }
    let (s, _) = hub.post(&path(&sid, task), json!({})).await;
    assert_eq!(s, 422);
    let long = "x".repeat(129);
    for bad in [long.as_str(), "b8u%00"] {
        let (s, _) = hub.post(&path(&sid, bad), json!({"on": false})).await;
        assert_eq!(s, 400, "{bad:?}");
    }

    let db = &hub.app.db;
    let stranger = hqc_hub::db::ensure_user(db, "stranger-notes@example.com")
        .await
        .unwrap();
    let project = hqc_hub::db::create_project(db, stranger.id, "Theirs", "")
        .await
        .unwrap();
    let theirs = hqc_hub::db::create_session(
        db,
        hqc_hub::db::NewSession {
            project_id: project.id,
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
        .post(&path(&theirs.to_string(), task), json!({"on": false}))
        .await;
    assert_eq!(s, 404);
    let service = hello["payload"]["system_session_id"].as_str().unwrap();
    let (s, v) = hub.post(&path(service, task), json!({"on": false})).await;
    assert_eq!(
        (s, v["error"].as_str()),
        (409, Some("system_session")),
        "{v}"
    );

    w.close().await;
    hub.wait_session(&sid, "worker_offline", |v| v["state"] == "worker_offline")
        .await;
    let (s, r) = hub.post(&path(&sid, task), json!({"on": false})).await;
    assert_eq!((s, r["sent"].as_bool()), (200, Some(false)), "{r}");
    hub.finish().await;
}

/// SPEC §4, §8.1: `system model_not_switched` from the worker names the model the runtime
/// kept, and the session's model becomes it; a name hqc would not take from the user stays a
/// line. A `retraction` is stored like any event, without the ids of no event of its session.
#[tokio::test]
async fn a_refused_model_switch_corrects_the_session() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("Model").await;
    ack_start(&mut w, &sid).await;
    let (s, v) = hub
        .patch(
            &format!("/api/sessions/{sid}"),
            json!({"model": "claude-nope"}),
        )
        .await;
    assert_eq!(s, 200, "{v}");
    w.expect("session.model").await;
    assert_eq!(hub.session(&sid).await["agent"]["model"], "claude-nope");
    let line = |model: &str| {
        let mut e = agent_event(
            &sid,
            "system",
            json!({"code": "model_not_switched", "model": model,
                "text": "Model not switched: not available. The agent stays on claude-opus-5-5"}),
        );
        e["author"] = json!({"kind": "system"});
        e
    };
    w.event(line("claude opus")).await;
    assert_eq!(hub.session(&sid).await["agent"]["model"], "claude-nope");
    w.event(line("claude-opus-5-5")).await;
    assert_eq!(hub.session(&sid).await["agent"]["model"], "claude-opus-5-5");
    let gone = Uuid::now_v7();
    w.event(agent_event(
        &sid,
        "retraction",
        json!({"event_ids": [gone]}),
    ))
    .await;
    let (_, page) = hub.get(&format!("/api/sessions/{sid}/events")).await;
    let last = page["events"].as_array().unwrap().last().unwrap().clone();
    assert_eq!(last["type"], "retraction", "{page}");
    assert_eq!(last["payload"]["event_ids"], json!([]), "{gone}");
    hub.finish().await;
}

/// SPEC §5.4, §6: `session.state.activity` is kept on the session, in the session object and
/// its summary; a report without it, the end of the turn, the agent's stop, the worker's new
/// `hello` and its disconnect drop it.
#[tokio::test]
async fn the_activity_lasts_until_the_turn_ends() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("Activity").await;
    ack_start(&mut w, &sid).await;
    assert!(hub.session(&sid).await.get("activity").is_none());
    let mut c = FakeClient::connect(&hub).await;
    c.send(json!({"type": "subscribe_summary"})).await;
    c.until("summary").await;

    let retrying = json!({"kind": "retrying", "attempt": 3, "max_retries": 10,
        "retry_delay_ms": 8000, "error_status": 529});
    let thinking = json!({"kind": "thinking", "estimated_tokens": 1200});
    let with = |a: &Value| json!({"session_id": sid, "process_state": "running", "locked_by": "hqc", "activity": a});
    w.send("session.state", with(&retrying)).await;
    w.expect("ack").await;
    assert_eq!(hub.session(&sid).await["activity"], retrying);
    loop {
        let u = c.until("session.summary").await;
        if u["session"]["activity"] == retrying {
            break;
        }
    }
    w.send(
        "session.state",
        json!({"session_id": sid, "process_state": "running", "locked_by": "hqc"}),
    )
    .await;
    w.expect("ack").await;
    assert!(hub.session(&sid).await.get("activity").is_none());

    // A call being written, its tool's name bounded.
    let writing = |tool: String| json!({"kind": "writing", "tool": tool, "estimated_tokens": 700});
    w.send("session.state", with(&writing("ж".repeat(5000))))
        .await;
    w.expect("ack").await;
    assert_eq!(
        hub.session(&sid).await["activity"],
        writing("ж".repeat(200))
    );

    // The end of the turn.
    w.send("session.state", with(&json!({"kind": "compacting"})))
        .await;
    w.expect("ack").await;
    assert_eq!(
        hub.session(&sid).await["activity"],
        json!({"kind": "compacting"})
    );
    w.event(agent_event(&sid, "status", json!({"state": "idle"})))
        .await;
    assert!(hub.session(&sid).await.get("activity").is_none());

    // The agent's stop.
    w.send("session.state", with(&thinking)).await;
    w.expect("ack").await;
    assert_eq!(hub.session(&sid).await["activity"], thinking);
    w.send(
        "session.state",
        json!({"session_id": sid, "process_state": "stopped", "locked_by": "none",
            "activity": thinking}),
    )
    .await;
    w.expect("ack").await;
    assert!(hub.session(&sid).await.get("activity").is_none());

    // A new `hello` of the worker: it reports the activity again.
    w.send("session.state", with(&thinking)).await;
    w.expect("ack").await;
    assert_eq!(hub.session(&sid).await["activity"], thinking);
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    assert!(hub.session(&sid).await.get("activity").is_none());

    // Its disconnect.
    w.send("session.state", with(&thinking)).await;
    w.expect("ack").await;
    assert_eq!(hub.session(&sid).await["activity"], thinking);
    w.close().await;
    hub.wait_session(&sid, "worker_offline, no activity", |v| {
        v["state"] == "worker_offline" && v.get("activity").is_none()
    })
    .await;
    hub.finish().await;
}

/// SPEC 0.267 (§5.4, §6): `session.state.agent_cwd` is kept on the session, in the session
/// object and its summary, past the end of a turn; a report without it, a relative one, the
/// agent's stop and the worker's new `hello` drop it.
#[tokio::test]
async fn the_agent_cwd_lasts_while_the_agent_runs() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("Agent cwd").await;
    ack_start(&mut w, &sid).await;
    assert!(hub.session(&sid).await.get("agent_cwd").is_none());
    let mut c = FakeClient::connect(&hub).await;
    c.send(json!({"type": "subscribe_summary"})).await;
    c.until("summary").await;

    let tree = format!("{WS_PATH}/.claude/worktrees/fix");
    let with = |cwd: &str| json!({"session_id": sid, "process_state": "running", "locked_by": "hqc", "agent_cwd": cwd});
    w.send("session.state", with(&tree)).await;
    w.expect("ack").await;
    assert_eq!(hub.session(&sid).await["agent_cwd"], tree.as_str());
    loop {
        let u = c.until("session.summary").await;
        if u["session"]["agent_cwd"] == tree.as_str() {
            break;
        }
    }
    // The end of the turn keeps it.
    w.event(agent_event(&sid, "status", json!({"state": "idle"})))
        .await;
    assert_eq!(hub.session(&sid).await["agent_cwd"], tree.as_str());
    // A report without it, and a relative one.
    w.send(
        "session.state",
        json!({"session_id": sid, "process_state": "running", "locked_by": "hqc"}),
    )
    .await;
    w.expect("ack").await;
    assert!(hub.session(&sid).await.get("agent_cwd").is_none());
    w.send("session.state", with("sub")).await;
    w.expect("ack").await;
    assert!(hub.session(&sid).await.get("agent_cwd").is_none());

    // The agent's stop.
    w.send("session.state", with(&tree)).await;
    w.expect("ack").await;
    w.send(
        "session.state",
        json!({"session_id": sid, "process_state": "stopped", "locked_by": "none",
            "agent_cwd": tree}),
    )
    .await;
    w.expect("ack").await;
    assert!(hub.session(&sid).await.get("agent_cwd").is_none());

    // A new `hello` of the worker: it reports it again.
    w.send("session.state", with(&tree)).await;
    w.expect("ack").await;
    assert_eq!(hub.session(&sid).await["agent_cwd"], tree.as_str());
    let (_w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    assert!(hub.session(&sid).await.get("agent_cwd").is_none());
    hub.finish().await;
}

/// SPEC §17.3: a long call that prints nothing keeps its turn past the watchdog's limit while
/// the worker sends the session's `tokens.rate` again, unchanged, on each beat of the call
/// (§8.1).
#[tokio::test]
async fn a_silent_call_with_heartbeats_keeps_its_turn() {
    let limit = Duration::from_millis(2500);
    let hub = TestHub::start_timing(hqc_hub::config::Timing {
        expiry_interval: Duration::from_millis(50),
        turn_watchdog: Some(limit),
        ..test_timing()
    })
    .await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("silent call").await;
    ack_start(&mut w, &sid).await;
    let (s, r) = hub
        .post(&format!("/api/sessions/{sid}/input"), json!({"text": "go"}))
        .await;
    assert_eq!(s, 201, "{r}");
    let si = w.expect("session.input").await;
    w.reply(
        &si["id"],
        "ack",
        json!({"event_id": r["event"]["event_id"]}),
    )
    .await;
    hub.wait_session(&sid, "running", |v| v["state"] == "running")
        .await;
    for _ in 0..5 {
        tokio::time::sleep(limit / 2).await;
        w.event(agent_event(&sid, "tokens.rate", json!({"output_per_s": 0})))
            .await;
    }
    assert_eq!(hub.session(&sid).await["state"], "running");
    assert!(hub
        .events(&sid)
        .await
        .iter()
        .all(|e| e["payload"]["code"] != "turn_lost"));
    hub.finish().await;
}

/// SPEC §5.3, §6 (since 0.181): `GET .../subagents/{task_id}/history` asks the session's worker
/// with `session.subagent_history` and answers with its `result` without `request_id`; `?after=`
/// goes into the frame; a `task_id` that is not 1 to 64 bytes of `[A-Za-z0-9_-]`, or an `after`
/// that is not a UUID, is refused and the worker not asked; the worker offline:
/// `409 worker_offline`.
#[tokio::test]
async fn a_subagents_history_comes_from_the_worker() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("Subagent history").await;
    ack_start(&mut w, &sid).await;
    let task = "a52af2b436ded4cea";
    let url = format!("/api/sessions/{sid}/subagents/{task}/history");
    let call = agent_event(
        &sid,
        "tool.call",
        json!({"call_id": "toolu_02", "tool": "Bash", "args_preview": "{\"command\":\"cargo test\"}"}),
    );
    let answer = async {
        let f = w.expect("session.subagent_history").await;
        assert_eq!(
            f["payload"],
            json!({"request_id": f["id"], "session_id": sid, "task_id": task})
        );
        let result = json!({"request_id": f["id"], "events": [call], "truncated": true});
        w.reply(&f["id"], "result", result).await;
        w
    };
    let ((s, v), mut w) = tokio::join!(hub.get(&url), answer);
    assert_eq!(s, 200, "{v}");
    assert_eq!(v, json!({"events": [call], "truncated": true}));

    // `?after=` goes to the worker, and its `continues` to the client.
    let after = call["event_id"].as_str().unwrap();
    let answer = async {
        let f = w.expect("session.subagent_history").await;
        assert_eq!(
            f["payload"],
            json!({"request_id": f["id"], "session_id": sid, "task_id": task, "after": after})
        );
        let result =
            json!({"request_id": f["id"], "events": [], "truncated": false, "continues": true});
        w.reply(&f["id"], "result", result).await;
        w
    };
    let next = format!("{url}?after={after}");
    let ((s, v), mut w) = tokio::join!(hub.get(&next), answer);
    assert_eq!(s, 200, "{v}");
    assert_eq!(
        v,
        json!({"events": [], "truncated": false, "continues": true})
    );

    let long = "a".repeat(65);
    for bad in ["a.b", "a%2Fb", "a%20b", long.as_str()] {
        let (s, v) = hub
            .get(&format!("/api/sessions/{sid}/subagents/{bad}/history"))
            .await;
        assert_eq!(s, 400, "{bad:?}: {v}");
    }
    let (s, v) = hub.get(&format!("{url}?after=toolu_02")).await;
    assert_eq!(s, 400, "{v}");
    w.expect_silence(Duration::from_millis(200)).await;

    w.close().await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let (s, v) = hub.get(&url).await;
        if s == 409 {
            assert_eq!(v["error"], "worker_offline");
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "still online: {s} {v}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    hub.finish().await;
}

/// SPEC §6: `GET /api/sessions` is the union of the lists of the user's projects, archived and
/// service sessions included, the newest `updated_at` first; another user's sessions are not in
/// it.
#[tokio::test]
async fn all_sessions_are_the_union_of_the_projects_lists() {
    let hub = TestHub::start().await;
    let db = &hub.app.db;
    let me = hqc_hub::db::ensure_user(db, &hub.email).await.unwrap();
    let personal = me.personal_project_id.unwrap();
    let boards = hqc_hub::db::create_project(db, me.id, "Boards", "")
        .await
        .unwrap()
        .id;
    let stranger = hqc_hub::db::ensure_user(
        db,
        &format!("stranger-{}@example.com", Uuid::new_v4().simple()),
    )
    .await
    .unwrap();
    let theirs = hqc_hub::db::create_project(db, stranger.id, "Theirs", "")
        .await
        .unwrap()
        .id;
    let new = |owner: Uuid, project: Uuid, title: &'static str| async move {
        hqc_hub::db::create_session(
            db,
            hqc_hub::db::NewSession {
                project_id: project,
                owner_id: owner,
                workspace_id: None,
                worker_id: None,
                cwd: ".",
                title: Some(title),
                model: None,
                auto_approve: false,
                permission_mode: None,
            },
        )
        .await
        .unwrap()
    };
    new(me.id, personal, "Notes").await;
    new(me.id, boards, "Power board").await;
    let archived = new(me.id, boards, "Old layout").await;
    let system = new(me.id, personal, "home-mac").await;
    let foreign = new(stranger.id, theirs, "Not mine").await;
    sqlx::query("UPDATE sessions SET archived = true, archived_at = now() WHERE id = $1")
        .bind(archived)
        .execute(db)
        .await
        .unwrap();
    sqlx::query("UPDATE sessions SET system = true WHERE id = $1")
        .bind(system)
        .execute(db)
        .await
        .unwrap();

    let (s, v) = hub.get("/api/sessions").await;
    assert_eq!(s, 200, "{v}");
    let all = v["sessions"].as_array().unwrap().clone();
    let (_, projects) = hub.get("/api/projects").await;
    let mut union = Vec::new();
    for p in projects["projects"].as_array().unwrap() {
        let (s, l) = hub
            .get(&format!(
                "/api/projects/{}/sessions",
                p["id"].as_str().unwrap()
            ))
            .await;
        assert_eq!(s, 200, "{l}");
        union.extend(l["sessions"].as_array().unwrap().iter().cloned());
    }
    let by_id = |l: &[Value]| {
        let mut l = l.to_vec();
        l.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
        l
    };
    assert_eq!(by_id(&all), by_id(&union));
    assert_eq!(all.len(), 4, "{v}");
    let row = |id: Uuid| all.iter().find(|s| s["id"] == id.to_string().as_str());
    assert_eq!(row(archived).unwrap()["archived"], true);
    assert_eq!(row(system).unwrap()["system"], true);
    assert!(row(foreign).is_none(), "{v}");
    let times: Vec<chrono::DateTime<Utc>> = all
        .iter()
        .map(|s| s["updated_at"].as_str().unwrap().parse().unwrap())
        .collect();
    assert!(times.windows(2).all(|w| w[0] >= w[1]), "{times:?}");
    hub.finish().await;
}

/// SPEC §6: `/api/me` carries the hub's `HQC_LIMIT_NOTICE_PERCENT`, from which the chat shows
/// the limit bar (70 by default, `0` no bar); its `PATCH` answers with the same object.
#[tokio::test]
async fn me_carries_the_limit_bar_threshold_of_the_hub() {
    let hub = TestHub::start().await;
    let (_, me) = hub.get("/api/me").await;
    assert_eq!(me["limit_notice_percent"], 70);
    hub.finish().await;
    let hub = TestHub::start_limited(hqc_hub::config::Limits {
        limit_notice_percent: 0,
        ..Default::default()
    })
    .await;
    let (_, me) = hub.get("/api/me").await;
    assert_eq!(me["limit_notice_percent"], 0);
    let (s, me) = hub.patch("/api/me", json!({"look": "compact"})).await;
    assert_eq!((s, &me["limit_notice_percent"]), (200, &json!(0)), "{me}");
    hub.finish().await;
}
