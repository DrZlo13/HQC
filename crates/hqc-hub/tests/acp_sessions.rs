//! SPEC 0.266 (iteration 10, §8.2, §6): `POST /api/projects/{id}/sessions` with `runtime: "acp"`
//! and `acp_agent` makes a session of an ACP agent the worker named in `hello`; one it did not
//! name is `422 acp_agent_unavailable`, and a provider never goes with one.

mod common;

use common::*;
use serde_json::{json, Value};

const WS_PATH: &str = "/Users/home-mac/work/lab/acp";

/// A worker whose `hello` names the ACP agent `agy`, its workspace in the personal project:
/// `(worker, project id, workspace id)`.
async fn setup(hub: &TestHub) -> (FakeWorker, String, String) {
    let (_, token) = hub.enroll("home-mac").await;
    let mut w = FakeWorker::connect(hub, &token)
        .await
        .expect("worker connect");
    let capabilities = json!({"claude_code": {"version": "2.1.307"},
        "codex": {"version": "0.172.0", "signed_in": true, "models": []},
        "acp_agents": [
        {"name": "agy", "version": "1.5.18",
         "load_session": true, "resume": true, "image": true}]});
    w.hello_with(
        WS_PATH,
        hub.boot_id,
        json!({ "capabilities": capabilities }),
    )
    .await;
    let pid = hub.personal_project().await;
    let (s, ws) = hub.add_workspace(&mut w, &pid, WS_PATH).await;
    assert_eq!(s, 201, "{ws}");
    (w, pid, ws["id"].as_str().unwrap().to_string())
}

async fn create(hub: &TestHub, pid: &str, body: Value) -> (u16, Value) {
    hub.post(&format!("/api/projects/{pid}/sessions"), body)
        .await
}

#[tokio::test]
async fn a_session_of_an_acp_agent_the_worker_named() {
    let hub = TestHub::start().await;
    let (mut w, pid, ws) = setup(&hub).await;
    let (s, v) = create(
        &hub,
        &pid,
        json!({"workspace_id": ws, "runtime": "acp", "acp_agent": "agy"}),
    )
    .await;
    assert_eq!(s, 201, "{v}");
    assert_eq!(v["agent"]["runtime"], "acp");
    assert_eq!(v["agent"]["acp_agent"], "agy");
    // The agent reports its own session id once it made one.
    assert!(v["agent"]["runtime_session_id"].is_null(), "{v}");
    let sid = v["id"].as_str().unwrap().to_string();
    let start = ack_start(&mut w, &sid).await;
    assert_eq!(start["payload"]["runtime"], "acp");
    assert_eq!(start["payload"]["acp_agent"], "agy");
    assert!(start["payload"]["runtime_session_id"].is_null(), "{start}");
    hub.finish().await;
}

#[tokio::test]
async fn an_agent_the_worker_did_not_name_is_refused() {
    let hub = TestHub::start().await;
    let (_w, pid, ws) = setup(&hub).await;
    let (s, v) = create(
        &hub,
        &pid,
        json!({"workspace_id": ws, "runtime": "acp", "acp_agent": "codex"}),
    )
    .await;
    assert_eq!(s, 422, "{v}");
    assert_eq!(v["error"], "acp_agent_unavailable", "{v}");
    hub.finish().await;
}

#[tokio::test]
async fn an_acp_session_never_takes_a_provider_and_the_pair_goes_together() {
    let hub = TestHub::start().await;
    let (_w, pid, ws) = setup(&hub).await;
    let provider = uuid::Uuid::new_v4().to_string();
    for body in [
        json!({"workspace_id": ws, "runtime": "acp", "acp_agent": "agy", "provider_id": provider}),
        json!({"workspace_id": ws, "runtime": "acp"}),
        json!({"workspace_id": ws, "acp_agent": "agy"}),
        json!({"workspace_id": ws, "runtime": "claude_code", "acp_agent": "agy"}),
        json!({"workspace_id": ws, "runtime": "bare"}),
    ] {
        let (s, v) = create(&hub, &pid, body.clone()).await;
        assert_eq!(s, 400, "{body} -> {v}");
    }
    let (n,): (i64,) = sqlx::query_as("SELECT count(*) FROM sessions WHERE runtime = 'acp'")
        .fetch_one(&hub.app.db)
        .await
        .unwrap();
    assert_eq!(n, 0);
    hub.finish().await;
}

/// SPEC §8.6: a Codex session on a worker that named Codex; none on one that did not.
#[tokio::test]
async fn a_codex_session_on_a_worker_that_named_codex() {
    let hub = TestHub::start().await;
    let (mut w, pid, ws) = setup(&hub).await;
    let (s, v) = create(&hub, &pid, json!({"workspace_id": ws, "runtime": "codex"})).await;
    assert_eq!(s, 201, "{v}");
    assert_eq!(v["agent"]["runtime"], "codex");
    assert!(v["agent"]["runtime_session_id"].is_null(), "{v}");
    let sid = v["id"].as_str().unwrap().to_string();
    let start = ack_start(&mut w, &sid).await;
    assert_eq!(start["payload"]["runtime"], "codex");
    let provider = uuid::Uuid::new_v4().to_string();
    for body in [
        json!({"workspace_id": ws, "runtime": "codex", "provider_id": provider}),
        json!({"workspace_id": ws, "runtime": "codex", "acp_agent": "agy"}),
    ] {
        let (s, v) = create(&hub, &pid, body.clone()).await;
        assert_eq!(s, 400, "{body} -> {v}");
    }
    hub.finish().await;

    // A worker whose hello has no codex.
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let mut w = FakeWorker::connect(&hub, &token).await.unwrap();
    w.hello_with(
        WS_PATH,
        hub.boot_id,
        json!({"capabilities": {"claude_code": {"version": "2.1.307"}, "acp_agents": []}}),
    )
    .await;
    let pid = hub.personal_project().await;
    let (_, ws) = hub.add_workspace(&mut w, &pid, WS_PATH).await;
    let (s, v) = create(
        &hub,
        &pid,
        json!({"workspace_id": ws["id"], "runtime": "codex"}),
    )
    .await;
    assert_eq!(
        (s, v["error"].as_str()),
        (422, Some("codex_unavailable")),
        "{v}"
    );
    hub.finish().await;
}

/// SPEC 0.338: a configured agent runs in every folder. The `environments` an older worker
/// still sends with an agent are ignored: a session in a folder of an environment they leave out
/// is made, and such a worker refuses the start itself.
#[tokio::test]
async fn an_agents_old_environments_list_is_ignored() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("home-mac").await;
    let mut w = FakeWorker::connect(&hub, &token).await.unwrap();
    let capabilities = json!({"claude_code": {"version": "2.1.307"},
        "codex": {"version": "0.172.0", "signed_in": true, "models": [], "environments": ["default"]},
        "acp_agents": [{"name": "agy", "version": "1.5.18", "environments": ["default"]}]});
    w.hello_with(
        WS_PATH,
        hub.boot_id,
        json!({"capabilities": capabilities, "environments": ["default", "infra"],
            "env_bindings": [{"path": WS_PATH, "environment": "infra"}]}),
    )
    .await;
    let pid = hub.personal_project().await;
    let (s, ws) = hub.add_workspace(&mut w, &pid, WS_PATH).await;
    assert_eq!(s, 201, "{ws}");
    assert_eq!(ws["environment"], "infra", "{ws}");
    for body in [
        json!({"workspace_id": ws["id"], "runtime": "acp", "acp_agent": "agy"}),
        json!({"workspace_id": ws["id"], "runtime": "codex"}),
    ] {
        let (s, v) = create(&hub, &pid, body.clone()).await;
        assert_eq!(s, 201, "{body} -> {v}");
    }
    hub.finish().await;
}

/// SPEC 0.281 (§5.3, §5.4, §6): what an ACP agent offers for its model and thinking level
/// (`session.state.agent_options`) is on its session while it runs and, without what is set,
/// on its worker's `acp_agents[].config`, which a new `hello` keeps; `PATCH {agent_config}`
/// merges a thinking level into the session and sends the whole map in
/// `session.agent_config`; a category that is not one of the menus', or the model, is refused.
#[tokio::test]
async fn an_acp_agents_options_and_its_thinking_level() {
    let hub = TestHub::start().await;
    let (_, token) = hub.enroll("acp-worker").await;
    let mut w = agy_worker(&hub, &token, "1.5.20").await;
    let pid = hub.personal_project().await;
    let (s, ws) = hub.add_workspace(&mut w, &pid, WS_PATH).await;
    assert_eq!(s, 201, "{ws}");
    let ws = ws["id"].as_str().unwrap().to_string();
    let (s, v) = create(
        &hub,
        &pid,
        json!({"workspace_id": ws, "runtime": "acp", "acp_agent": "agy"}),
    )
    .await;
    assert_eq!(s, 201, "{v}");
    let sid = v["id"].as_str().unwrap().to_string();
    ack_start(&mut w, &sid).await;
    let options = json!([
        {"id": "model", "category": "model", "name": "Model", "current": "m2",
         "values": [{"value": "m1", "name": "M1"}, {"value": "m2", "name": "M2"}]},
        {"id": "effort", "category": "thought_level", "current": "medium",
         "values": [{"value": "low"}, {"value": "medium"}, {"value": "high"}]},
        {"id": "mode", "category": "mode", "current": "default",
         "values": [{"value": "default"}]}
    ]);
    w.send(
        "session.state",
        json!({"session_id": sid, "process_state": "running", "locked_by": "hqc",
            "agent_options": options}),
    )
    .await;
    w.expect("ack").await;
    let kept = json!([options[0], options[1]]);
    assert_eq!(hub.session(&sid).await["agent_options"], kept);
    let config = |v: &Value| v["workers"][0]["capabilities"]["acp_agents"][0]["config"].clone();
    let (_, workers) = hub.get("/api/workers").await;
    let mut want = kept.clone();
    for o in want.as_array_mut().unwrap() {
        o.as_object_mut().unwrap().remove("current");
    }
    assert_eq!(config(&workers), want);

    let url = format!("/api/sessions/{sid}");
    let (s, v) = hub
        .patch(&url, json!({"agent_config": {"thought_level": "high"}}))
        .await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["agent"]["agent_config"], json!({"thought_level": "high"}));
    let f = w.expect("session.agent_config").await;
    assert_eq!(
        f["payload"]["agent_config"],
        json!({"thought_level": "high"})
    );
    for bad in [
        json!({"model": "m1"}),
        json!({"mode": "plan"}),
        json!({"thought_level": ""}),
    ] {
        let (s, v) = hub.patch(&url, json!({"agent_config": bad})).await;
        assert_eq!(s, 400, "{bad}: {v}");
    }
    let (s, v) = hub
        .patch(&url, json!({"agent_config": {"thought_level": null}}))
        .await;
    assert_eq!(s, 200, "{v}");
    assert!(v["agent"].get("agent_config").is_none(), "{v}");
    let f = w.expect("session.agent_config").await;
    assert_eq!(f["payload"]["agent_config"], json!({}));

    // The agent's stop drops the session's; the worker's stay, through a new `hello` too.
    w.send(
        "session.state",
        json!({"session_id": sid, "process_state": "stopped", "locked_by": "none"}),
    )
    .await;
    w.expect("ack").await;
    assert!(hub.session(&sid).await.get("agent_options").is_none());
    let _w2 = agy_worker(&hub, &token, "1.5.21").await;
    let (_, workers) = hub.get("/api/workers").await;
    assert_eq!(config(&workers), want);
    hub.finish().await;
}

/// A worker whose `hello` names the ACP agent `agy` of `version`.
async fn agy_worker(hub: &TestHub, token: &str, version: &str) -> FakeWorker {
    let mut w = FakeWorker::connect(hub, token)
        .await
        .expect("worker connect");
    let capabilities = json!({"claude_code": {"version": "2.1.307"},
        "acp_agents": [
        {"name": "agy", "version": version,
         "load_session": true, "resume": true, "image": true}]});
    w.hello_with(
        WS_PATH,
        hub.boot_id,
        json!({ "capabilities": capabilities }),
    )
    .await;
    w
}

/// A started session of `body`'s runtime whose turn is open.
async fn session_in_a_turn(
    hub: &TestHub,
    w: &mut FakeWorker,
    pid: &str,
    ws: &str,
    body: Value,
) -> String {
    let mut body = body;
    body["workspace_id"] = json!(ws);
    let (s, v) = create(hub, pid, body).await;
    assert_eq!(s, 201, "{v}");
    let sid = v["id"].as_str().unwrap().to_string();
    ack_start(w, &sid).await;
    // The hub reads a worker's frames in order: once this event is acked, the start's ack has
    // been handled, and the delivery it kicks has run, so an input stored from here on is not
    // handed by it.
    w.event(agent_event(&sid, "status", json!({"state": "running"})))
        .await;
    sqlx::query("UPDATE sessions SET turn_open = true WHERE id = $1")
        .bind(sid.parse::<uuid::Uuid>().unwrap())
        .execute(&hub.app.db)
        .await
        .unwrap();
    sid
}

/// A request of the hub's own (an `hqc_api` call waiting for the owner), `r1`.
async fn open_api_request(hub: &TestHub, sid: &str) {
    sqlx::query(
        "INSERT INTO pending_requests (id, kind, session_id, request_id, payload)
         VALUES (gen_random_uuid(), 'api', $1, 'r1', '{}'::jsonb)",
    )
    .bind(sid.parse::<uuid::Uuid>().unwrap())
    .execute(&hub.app.db)
    .await
    .unwrap();
}

async fn switch_mode(hub: &TestHub, sid: &str, mode: &str) {
    let (s, v) = hub
        .patch(
            &format!("/api/sessions/{sid}"),
            json!({"permission_mode": mode}),
        )
        .await;
    assert_eq!(s, 200, "{v}");
}

/// SPEC 0.363 (§5.3, §6, §17.2): a switch of the mode during a turn of an ACP agent or Codex tells
/// the worker to stop that turn (`restart_turn`); when it acks `turn_cut`, the hub stores a note
/// that starts the next one in the new mode and cancels its own open requests of the session.
async fn a_switch_during_a_turn_restarts_it(body: Value, mode: &str, name: &str) {
    let hub = TestHub::start().await;
    let (mut w, pid, ws) = setup(&hub).await;
    let sid = session_in_a_turn(&hub, &mut w, &pid, &ws, body).await;
    open_api_request(&hub, &sid).await;
    switch_mode(&hub, &sid, mode).await;
    let f = w.expect("session.permission_mode").await;
    assert_eq!(
        f["payload"],
        json!({"session_id": sid, "permission_mode": mode, "restart_turn": true})
    );
    // Until the worker says it cut the turn there is no note.
    assert!(!hub
        .events(&sid)
        .await
        .iter()
        .any(|e| e["payload"]["mode_note"] == true));
    w.reply(&f["id"], "ack", json!({"turn_cut": true})).await;
    let input = next_of(&mut w, "session.input").await;
    let text = input["payload"]["text"].as_str().unwrap();
    assert!(
        text.starts_with(&format!(
            "[hqc] Your permission mode was switched to {name} during your turn."
        )),
        "{text}"
    );
    let events = hub.events(&sid).await;
    let note = events
        .iter()
        .find(|e| e["payload"]["mode_note"] == true)
        .unwrap_or_else(|| panic!("no mode note in {events:?}"));
    assert_eq!(note["payload"]["text"], text);
    // The request of the hub's own is cancelled as a Stop's is.
    let events = hub
        .wait_events(&sid, "the cancel", |e| {
            e.iter().any(|e| e["type"] == "approval.cancel")
        })
        .await;
    let cancel = events
        .iter()
        .find(|e| e["type"] == "approval.cancel")
        .expect("waited for");
    assert_eq!(
        cancel["payload"],
        json!({"request_id": "r1", "reason": "stopped"})
    );
    // The stop is the worker's: the hub sends no `session.stop`.
    w.reply(&input["id"], "ack", json!({})).await;
    let rest = w.within(std::time::Duration::from_millis(300)).await;
    assert!(rest.iter().all(|f| f["type"] != "session.stop"), "{rest:?}");
    hub.finish().await;
}

#[tokio::test]
async fn a_mode_switched_during_an_acp_turn_restarts_the_turn() {
    a_switch_during_a_turn_restarts_it(
        json!({"runtime": "acp", "acp_agent": "agy"}),
        "allow_all",
        "Allow all",
    )
    .await;
}

#[tokio::test]
async fn a_mode_switched_during_a_codex_turn_restarts_the_turn() {
    a_switch_during_a_turn_restarts_it(json!({"runtime": "codex"}), "auto", "Auto").await;
}

/// A worker that cut no turn (it is old, the mode did not change under `[permissions]`, a Stop
/// was under way) acks without `turn_cut`: no note, nothing cancelled.
#[tokio::test]
async fn a_switch_the_worker_did_not_cut_a_turn_for_stores_no_note() {
    let hub = TestHub::start().await;
    let (mut w, pid, ws) = setup(&hub).await;
    let sid = session_in_a_turn(
        &hub,
        &mut w,
        &pid,
        &ws,
        json!({"runtime": "acp", "acp_agent": "agy"}),
    )
    .await;
    open_api_request(&hub, &sid).await;
    switch_mode(&hub, &sid, "allow_all").await;
    let f = w.expect("session.permission_mode").await;
    assert_eq!(f["payload"]["restart_turn"], true);
    w.reply(&f["id"], "ack", json!({})).await;
    let rest = w.within(std::time::Duration::from_millis(500)).await;
    assert!(rest.is_empty(), "{rest:?}");
    let events = hub.events(&sid).await;
    assert!(!events.iter().any(|e| e["payload"]["mode_note"] == true));
    assert!(!events.iter().any(|e| e["type"] == "approval.cancel"));
    hub.finish().await;
}

/// A Stop that comes after the switch but before the worker's `ack {turn_cut}` leaves the
/// agent stopped: the ack that follows stores no note.
#[tokio::test]
async fn a_stop_after_the_switch_leaves_no_note_for_the_late_ack() {
    let hub = TestHub::start().await;
    let (mut w, pid, ws) = setup(&hub).await;
    let sid = session_in_a_turn(
        &hub,
        &mut w,
        &pid,
        &ws,
        json!({"runtime": "acp", "acp_agent": "agy"}),
    )
    .await;
    switch_mode(&hub, &sid, "allow_all").await;
    let f = w.expect("session.permission_mode").await;
    let (s, r) = hub
        .post(&format!("/api/sessions/{sid}/stop"), json!({}))
        .await;
    assert_eq!((s, r["sent"].as_bool()), (200, Some(true)));
    w.expect("session.stop").await;
    w.reply(&f["id"], "ack", json!({"turn_cut": true})).await;
    let rest = w.within(std::time::Duration::from_millis(500)).await;
    assert!(
        rest.iter().all(|f| f["type"] != "session.input"),
        "{rest:?}"
    );
    assert!(!hub
        .events(&sid)
        .await
        .iter()
        .any(|e| e["payload"]["mode_note"] == true));
    hub.finish().await;
}

/// The delivery state of event `event_id`.
async fn delivery_of(hub: &TestHub, event_id: &str) -> Option<String> {
    sqlx::query_scalar("SELECT delivery FROM events WHERE event_id = $1")
        .bind(event_id.parse::<uuid::Uuid>().unwrap())
        .fetch_one(&hub.app.db)
        .await
        .unwrap()
}

/// An ACP session whose mode was switched during its turn, the worker having cut the turn: the
/// note is with the worker, which has not acked it. Returns the session and the note's event id.
async fn session_with_a_note_the_worker_holds(
    hub: &TestHub,
    w: &mut FakeWorker,
    pid: &str,
    ws: &str,
) -> (String, String) {
    let sid = session_in_a_turn(
        hub,
        w,
        pid,
        ws,
        json!({"runtime": "acp", "acp_agent": "agy"}),
    )
    .await;
    switch_mode(hub, &sid, "allow_all").await;
    let f = w.expect("session.permission_mode").await;
    w.reply(&f["id"], "ack", json!({"turn_cut": true})).await;
    let input = next_of(w, "session.input").await;
    let note_id = input["payload"]["event_id"].as_str().unwrap().to_string();
    (sid, note_id)
}

/// SPEC 0.369 (§17.2): a Stop after the worker's `ack {turn_cut}` takes back the note the agent has
/// not taken: the worker, which holds it, is asked to let go of it (`session.withdraw`) before
/// `session.stop`, so the note starts no turn after the Stop. `session.stop` follows without
/// waiting for the worker's answer, which is settled after the Stop returned.
#[tokio::test]
async fn a_stop_takes_back_the_note_the_worker_holds() {
    let hub = TestHub::start().await;
    let (mut w, pid, ws) = setup(&hub).await;
    let (sid, note_id) = session_with_a_note_the_worker_holds(&hub, &mut w, &pid, &ws).await;
    let path = format!("/api/sessions/{sid}/stop");
    let answer = async {
        let f = w.expect("session.withdraw").await;
        assert_eq!(f["payload"]["event_id"], note_id);
        w.expect("session.stop").await;
        w.reply(
            &f["id"],
            "result",
            json!({"request_id": f["id"], "withdrawn": true}),
        )
        .await;
    };
    let ((s, r), ()) = tokio::join!(hub.post(&path, json!({})), answer);
    assert_eq!((s, r["sent"].as_bool()), (200, Some(true)), "{r}");
    let settled = async {
        while delivery_of(&hub, &note_id).await.as_deref() != Some("withdrawn") {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(WAIT, settled)
        .await
        .expect("the note is withdrawn once the worker answered");
    hub.finish().await;
}

/// A worker that does not let go of the note (the agent took it already, or an `error`) does not
/// hold the Stop back: it answers `sent`, `session.stop` follows the `session.withdraw` without
/// waiting for the answer, and the note stays.
async fn a_stop_the_worker_does_not_let_the_note_go_for(answer: &str, payload: Value) {
    let hub = TestHub::start().await;
    let (mut w, pid, ws) = setup(&hub).await;
    let (sid, note_id) = session_with_a_note_the_worker_holds(&hub, &mut w, &pid, &ws).await;
    let path = format!("/api/sessions/{sid}/stop");
    let reply = async {
        let f = w.expect("session.withdraw").await;
        assert_eq!(f["payload"]["event_id"], note_id);
        let mut payload = payload;
        payload["request_id"] = f["id"].clone();
        w.expect("session.stop").await;
        w.reply(&f["id"], answer, payload).await;
    };
    let ((s, r), ()) = tokio::join!(hub.post(&path, json!({})), reply);
    assert_eq!((s, r["sent"].as_bool()), (200, Some(true)), "{r}");
    // The answer is settled by a task of its own: give it a moment.
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(
        delivery_of(&hub, &note_id).await.as_deref(),
        Some("pending")
    );
    hub.finish().await;
}

/// A worker that does not answer the `session.withdraw` does not hold the Stop back either: it
/// answers `sent` well within the worker request timeout, `session.stop` arrives, and the note
/// stays.
#[tokio::test]
async fn a_stop_does_not_wait_for_a_worker_that_does_not_answer() {
    let hub = TestHub::start().await;
    let (mut w, pid, ws) = setup(&hub).await;
    let (sid, note_id) = session_with_a_note_the_worker_holds(&hub, &mut w, &pid, &ws).await;
    let path = format!("/api/sessions/{sid}/stop");
    let silent = async {
        let f = w.expect("session.withdraw").await;
        assert_eq!(f["payload"]["event_id"], note_id);
        w.expect("session.stop").await;
    };
    let stopped = tokio::time::timeout(WAIT, async {
        tokio::join!(hub.post(&path, json!({})), silent)
    })
    .await
    .expect("the Stop does not wait for the worker's answer");
    let ((s, r), ()) = stopped;
    assert_eq!((s, r["sent"].as_bool()), (200, Some(true)), "{r}");
    assert_eq!(
        delivery_of(&hub, &note_id).await.as_deref(),
        Some("pending")
    );
    hub.finish().await;
}

#[tokio::test]
async fn a_stop_goes_on_when_the_worker_says_the_agent_took_the_note() {
    a_stop_the_worker_does_not_let_the_note_go_for("result", json!({"withdrawn": false})).await;
}

#[tokio::test]
async fn a_stop_goes_on_when_the_worker_refuses_to_give_the_note_back() {
    a_stop_the_worker_does_not_let_the_note_go_for(
        "error",
        json!({"code": "worker_busy", "message": "busy", "retryable": true}),
    )
    .await;
}

/// A note the hub has not handed to the worker yet is withdrawn on the hub at a Stop, and the
/// worker is never given it.
#[tokio::test]
async fn a_stop_takes_back_the_note_the_hub_has_not_handed() {
    let hub = TestHub::start().await;
    let (mut w, pid, ws) = setup(&hub).await;
    let sid = session_in_a_turn(
        &hub,
        &mut w,
        &pid,
        &ws,
        json!({"runtime": "acp", "acp_agent": "agy"}),
    )
    .await;
    let note_id: uuid::Uuid = sqlx::query_scalar(
        "INSERT INTO events (event_id, session_id, seq, ts, author, type, payload, delivery)
         SELECT gen_random_uuid(), $1, COALESCE(max(seq), 0) + 1, now(), '{\"kind\": \"system\"}',
                'user.message', '{\"text\": \"note\", \"artifact_ids\": [], \"mode_note\": true}',
                'pending'
         FROM events WHERE session_id = $1 RETURNING event_id",
    )
    .bind(sid.parse::<uuid::Uuid>().unwrap())
    .fetch_one(&hub.app.db)
    .await
    .unwrap();
    let (s, r) = hub
        .post(&format!("/api/sessions/{sid}/stop"), json!({}))
        .await;
    assert_eq!((s, r["sent"].as_bool()), (200, Some(true)), "{r}");
    let rest = w.within(std::time::Duration::from_millis(500)).await;
    assert!(
        rest.iter().all(|f| f["type"] != "session.input"),
        "{rest:?}"
    );
    assert_eq!(
        delivery_of(&hub, &note_id.to_string()).await.as_deref(),
        Some("withdrawn")
    );
    hub.finish().await;
}

/// The note names the mode the session has when the ack comes: a second switch that cut
/// nothing (Ask, back from Auto) is the mode the note says.
#[tokio::test]
async fn the_note_names_the_mode_the_session_has_when_the_ack_comes() {
    let hub = TestHub::start().await;
    let (mut w, pid, ws) = setup(&hub).await;
    let sid = session_in_a_turn(
        &hub,
        &mut w,
        &pid,
        &ws,
        json!({"runtime": "acp", "acp_agent": "agy"}),
    )
    .await;
    switch_mode(&hub, &sid, "auto").await;
    let first = w.expect("session.permission_mode").await;
    switch_mode(&hub, &sid, "ask").await;
    let second = w.expect("session.permission_mode").await;
    w.reply(&first["id"], "ack", json!({"turn_cut": true}))
        .await;
    w.reply(&second["id"], "ack", json!({})).await;
    let input = next_of(&mut w, "session.input").await;
    let text = input["payload"]["text"].as_str().unwrap();
    assert!(
        text.starts_with("[hqc] Your permission mode was switched to Ask during your turn."),
        "{text}"
    );
    hub.finish().await;
}

/// Where the switch stops nothing: a runtime that applies a mode mid-turn, the mode the session
/// has already, no turn, a paused session, an agent of a room.
#[tokio::test]
async fn a_mode_switch_that_stops_no_turn_sends_no_note() {
    let hub = TestHub::start().await;
    let (mut w, pid, ws) = setup(&hub).await;
    let agy = json!({"runtime": "acp", "acp_agent": "agy"});
    let claude = session_in_a_turn(&hub, &mut w, &pid, &ws, json!({})).await;
    let same = session_in_a_turn(&hub, &mut w, &pid, &ws, agy.clone()).await;
    let idle = session_in_a_turn(&hub, &mut w, &pid, &ws, agy.clone()).await;
    let paused = session_in_a_turn(&hub, &mut w, &pid, &ws, agy.clone()).await;
    let room_agent = session_in_a_turn(&hub, &mut w, &pid, &ws, agy).await;
    let id = |s: &str| s.parse::<uuid::Uuid>().unwrap();
    sqlx::query("UPDATE sessions SET turn_open = false WHERE id = $1")
        .bind(id(&idle))
        .execute(&hub.app.db)
        .await
        .unwrap();
    sqlx::query("UPDATE sessions SET paused_at = now() WHERE id = $1")
        .bind(id(&paused))
        .execute(&hub.app.db)
        .await
        .unwrap();
    sqlx::query("UPDATE sessions SET room_id = $2 WHERE id = $1")
        .bind(id(&room_agent))
        .bind(id(&claude))
        .execute(&hub.app.db)
        .await
        .unwrap();
    switch_mode(&hub, &same, "ask").await;
    for sid in [&claude, &idle, &paused, &room_agent] {
        switch_mode(&hub, sid, "allow_all").await;
    }
    // One frame per switch, none with the flag, and no input.
    let frames = w.within(std::time::Duration::from_millis(500)).await;
    assert_eq!(frames.len(), 5, "{frames:?}");
    for f in &frames {
        assert_eq!(f["type"], "session.permission_mode", "{f}");
        assert!(f["payload"].get("restart_turn").is_none(), "{f}");
    }
    hub.finish().await;
}
