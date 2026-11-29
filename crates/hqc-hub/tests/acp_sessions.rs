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
        "codex": {"version": "0.172.0", "signed_in": true, "models": [], "environments": ["default"]},
        "acp_agents": [
        {"name": "agy", "version": "1.5.18", "environments": ["default"],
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

/// SPEC 0.283: an agent whose `environments` leave out the workspace's environment, as the
/// worker's `env_bindings` give it, is refused before the session is made; a worktree's is
/// left to the worker, which knows its folder.
#[tokio::test]
async fn an_agent_not_allowed_in_the_workspaces_environment_is_refused() {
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
    for (body, code, message) in [
        (
            json!({"workspace_id": ws["id"], "runtime": "acp", "acp_agent": "agy"}),
            "acp_agent_not_allowed_here",
            "agy is not allowed in the environment infra on home-mac",
        ),
        (
            json!({"workspace_id": ws["id"], "runtime": "codex"}),
            "codex_not_allowed_here",
            "Codex is not allowed in the environment infra on home-mac",
        ),
    ] {
        let (s, v) = create(&hub, &pid, body.clone()).await;
        assert_eq!((s, v["error"].as_str()), (422, Some(code)), "{body} -> {v}");
        assert_eq!(v["message"], message, "{v}");
    }
    let (n,): (i64,) =
        sqlx::query_as("SELECT count(*) FROM sessions WHERE runtime IN ('acp', 'codex')")
            .fetch_one(&hub.app.db)
            .await
            .unwrap();
    assert_eq!(n, 0);
    // Claude Code runs there.
    let (s, v) = create(&hub, &pid, json!({"workspace_id": ws["id"]})).await;
    assert_eq!(s, 201, "{v}");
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
        {"name": "agy", "version": version, "environments": ["default"],
         "load_session": true, "resume": true, "image": true}]});
    w.hello_with(
        WS_PATH,
        hub.boot_id,
        json!({ "capabilities": capabilities }),
    )
    .await;
    w
}
