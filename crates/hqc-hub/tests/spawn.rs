//! T34 (SPEC §7, §13.4, §20): `hqc_spawn` from a session of a fake worker: the new session
//! and its first turn, the spawner on the session, a repeated call, the project and the
//! workspace of the owner only, a missing workspace, the chain and the spawn limits.

mod common;

use std::time::Duration;

use common::*;
use serde_json::{json, Value};
use uuid::Uuid;

const WS_PATH: &str = "/Users/home-mac/work/hqc";
const OTHER_PATH: &str = "/Users/home-mac/work/other";
const MODEL: &str = "claude-haiku-5-5";

/// A started session in the personal project's default workspace.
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

/// `hqc_spawn` with `request_id` `rid`: its `mcp.result` payload and the other frames that
/// came before it (the new session's `session.start`).
async fn spawn_with(
    w: &mut FakeWorker,
    token: &str,
    args: Value,
    rid: &str,
) -> (Value, Vec<Value>) {
    let id = w
        .send(
            "mcp.call",
            json!({"request_id": rid, "session_token": token, "tool": "hqc_spawn", "args": args}),
        )
        .await;
    let mut other = Vec::new();
    loop {
        let f = w.recv().await;
        if f["type"] == "mcp.result" {
            assert_eq!(f["id"], id.as_str(), "{f}");
            assert_eq!(f["payload"]["request_id"], rid);
            return (f["payload"].clone(), other);
        }
        other.push(f);
    }
}

async fn spawn(w: &mut FakeWorker, token: &str, args: Value) -> (Value, Vec<Value>) {
    spawn_with(w, token, args, &Uuid::now_v7().to_string()).await
}

fn code(r: &Value) -> &str {
    assert!(r.get("result").is_none(), "{r}");
    r["error"]["code"].as_str().unwrap()
}

fn address(r: &Value) -> &str {
    assert!(r.get("error").is_none(), "{r}");
    r["result"]["address"].as_str().unwrap()
}

/// The id of the session at `personal/<slug>`.
async fn session_at(hub: &TestHub, slug: &str) -> String {
    let id: Uuid = sqlx::query_scalar("SELECT id FROM sessions WHERE slug = $1")
        .bind(slug)
        .fetch_one(&hub.app.db)
        .await
        .unwrap();
    id.to_string()
}

async fn sessions(hub: &TestHub) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM sessions WHERE NOT system")
        .fetch_one(&hub.app.db)
        .await
        .unwrap()
}

async fn workspaces(hub: &TestHub) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM workspaces")
        .fetch_one(&hub.app.db)
        .await
        .unwrap()
}

/// A human's input to `sid`, delivered: the session's turn is a human's.
async fn human_turn(hub: &TestHub, w: &mut FakeWorker, sid: &str) {
    let (s, v) = hub
        .post(
            &format!("/api/sessions/{sid}/input"),
            json!({"text": "spawn some helpers"}),
        )
        .await;
    assert_eq!(s, 201, "{v}");
    let input = w.expect("session.input").await;
    w.reply(
        &input["id"],
        "ack",
        json!({"event_id": input["payload"]["event_id"]}),
    )
    .await;
    hub.wait_session(sid, "running", |v| v["state"] == "running")
        .await;
}

#[tokio::test]
async fn a_spawned_session_runs_its_first_turn_on_the_prompt() {
    let hub = TestHub::start().await;
    let (_, t) = hub.enroll("one").await;
    let (mut w, _) = FakeWorker::online(&hub, &t, WS_PATH).await;
    let (a, ta) = started(&hub, &mut w, "Spawner").await;

    let rid = Uuid::now_v7().to_string();
    let (r, before) = spawn_with(
        &mut w,
        &ta,
        json!({"project": "personal", "prompt": "Count the files and tell me."}),
        &rid,
    )
    .await;
    // "Session N": the spawner is the first one.
    assert_eq!(address(&r), "personal/session-2", "{r}");
    let b = session_at(&hub, "session-2").await;

    // The new session starts on the workspace's worker; its first input is the prompt.
    let mut start = before.into_iter().find(|f| f["type"] == "session.start");
    if start.is_none() {
        start = Some(w.expect("session.start").await);
    }
    let start = start.unwrap();
    assert_eq!(start["payload"]["session_id"], b.as_str());
    assert_eq!(start["payload"]["mode"], "new");
    assert_eq!(start["payload"]["workspace_path"], WS_PATH);
    assert_eq!(start["payload"]["model"], MODEL, "the spawner's model");
    w.reply(&start["id"], "ack", json!({})).await;
    let input = w.expect("session.input").await;
    let p = &input["payload"];
    assert_eq!(p["session_id"], b.as_str());
    assert_eq!(p["text"], "Count the files and tell me.");
    assert_eq!(
        p["peer"],
        json!({"from": "personal/spawner", "mode": "send"})
    );

    let ev = hub
        .events(&b)
        .await
        .into_iter()
        .find(|e| e["type"] == "peer.message")
        .unwrap();
    assert_eq!(ev["event_id"], p["event_id"]);
    assert_eq!(ev["author"], json!({"kind": "agent", "id": a}));
    assert_eq!(ev["payload"]["from"], "personal/spawner");
    assert_eq!(ev["payload"]["mode"], "send");
    assert_eq!(ev["delivery"], "pending");
    assert_eq!(
        (&ev["chain"]["depth"], &ev["chain"]["hops"]),
        (&json!(0), &json!(1))
    );

    // The session records who started it.
    let view = hub.session(&b).await;
    assert_eq!(
        view["spawned_by"],
        json!({"session_id": a, "address": "personal/spawner"})
    );
    assert_eq!(view["owner_id"], hub.session(&a).await["owner_id"]);
    assert!(hub.session(&a).await.get("spawned_by").is_none());

    // The first turn starts with the input's ack.
    w.reply(&input["id"], "ack", json!({"event_id": p["event_id"]}))
        .await;
    hub.wait_session(&b, "the first turn", |v| v["state"] == "running")
        .await;

    // A repeat of the call: the same answer, nothing created or delivered twice.
    let n = sessions(&hub).await;
    let (again, _) = spawn_with(
        &mut w,
        &ta,
        json!({"project": "personal", "prompt": "Count the files and tell me."}),
        &rid,
    )
    .await;
    assert_eq!(again, r);
    assert_eq!(sessions(&hub).await, n);
    let messages = hub
        .events(&b)
        .await
        .into_iter()
        .filter(|e| e["type"] == "peer.message")
        .count();
    assert_eq!(messages, 1);
    w.expect_silence(Duration::from_millis(200)).await;

    // The new agent answers the spawner with hqc_send.
    let tb = start["payload"]["session_token"].as_str().unwrap();
    let id = w
        .send(
            "mcp.call",
            json!({"request_id": "b-1", "session_token": tb, "tool": "hqc_send",
                   "args": {"session": "personal/spawner", "text": "42 files"}}),
        )
        .await;
    // The answer wakes the spawner (T52): its input comes with the call's result.
    let f = [w.recv().await, w.recv().await];
    let res = f.iter().find(|x| x["type"] == "mcp.result").unwrap();
    assert_eq!(res["id"], id.as_str());
    assert_eq!(
        res["payload"]["result"],
        json!({"to": "personal/spawner", "delivery": "queued", "message_seq": 2})
    );
    let input = f.iter().find(|x| x["type"] == "session.input").unwrap();
    assert_eq!(input["payload"]["session_id"], a.as_str());
    assert_eq!(input["payload"]["text"], "42 files");
    hub.finish().await;
}

#[tokio::test]
async fn spawn_takes_the_owners_project_and_workspace_only() {
    let hub = TestHub::start().await;
    let (_, t) = hub.enroll("one").await;
    let (mut w, _) = FakeWorker::online(&hub, &t, WS_PATH).await;
    let (_, ta) = started(&hub, &mut w, "Spawner").await;
    let db = &hub.app.db;

    // Another user's project, an unknown one.
    let stranger = hqc_hub::db::ensure_user(db, "stranger@example.com")
        .await
        .unwrap();
    let theirs = hqc_hub::db::create_project(db, stranger.id, "Theirs", "")
        .await
        .unwrap();
    for p in [theirs.slug.clone(), theirs.id.to_string(), "nope".into()] {
        let (r, _) = spawn(&mut w, &ta, json!({"project": p, "prompt": "hi"})).await;
        assert_eq!(code(&r), "not_found", "{p}: {r}");
    }

    // A project of the owner without a workspace: `workspace` is required, and an unknown
    // one is not found.
    let (s, p) = hub.post("/api/projects", json!({"name": "Bare"})).await;
    assert_eq!(s, 201, "{p}");
    let bare = p["id"].as_str().unwrap().to_string();
    let (r, _) = spawn(&mut w, &ta, json!({"project": "bare", "prompt": "hi"})).await;
    assert_eq!(code(&r), "invalid_args", "{r}");
    assert!(r["error"]["message"]
        .as_str()
        .unwrap()
        .contains("workspace"));
    let (r, _) = spawn(
        &mut w,
        &ta,
        json!({"project": "bare", "workspace": WS_PATH, "prompt": "hi"}),
    )
    .await;
    assert_eq!(code(&r), "not_found", "a workspace of another project: {r}");

    // A workspace of that project on another worker of the owner, by label, path and id;
    // the session starts there.
    let (_, t2) = hub.enroll("two").await;
    let (mut w2, _) = FakeWorker::online_bare(&hub, &t2, OTHER_PATH, hub.boot_id).await;
    let (s, ws) = hub.add_workspace(&mut w2, &bare, OTHER_PATH).await;
    assert_eq!(s, 201, "{ws}");
    let ws_id = ws["id"].as_str().unwrap().to_string();
    let label = ws["label"].as_str().unwrap().to_string();
    for (i, which) in [label, OTHER_PATH.to_string(), ws_id.clone()]
        .into_iter()
        .enumerate()
    {
        let (r, _) = spawn(
            &mut w,
            &ta,
            json!({"project": bare, "workspace": which, "prompt": "hi", "model": "claude-sonnet-5-5"}),
        )
        .await;
        assert_eq!(
            address(&r),
            format!("bare/session-{}", i + 1),
            "{which}: {r}"
        );
    }
    let first = session_at(&hub, "session-1").await;
    let s = hub.session(&first).await;
    assert_eq!(s["workspace_id"], ws_id.as_str());
    let start = w2.expect("session.start").await;
    assert_eq!(start["payload"]["session_id"], first.as_str());
    assert_eq!(start["payload"]["workspace_path"], OTHER_PATH);
    assert_eq!(s["agent"]["model"], "claude-sonnet-5-5");

    // Arguments.
    for bad in [
        json!({"project": "personal", "prompt": "  "}),
        json!({"project": "personal", "prompt": "hi", "runtime": "acp"}),
        json!({"project": "personal", "prompt": "hi", "runtime": "codex"}),
        json!({"project": "personal", "prompt": "hi", "model": "--danger"}),
        json!({"project": "personal", "prompt": "hi", "cwd": "x"}),
        json!({"project": "personal"}),
    ] {
        let (r, _) = spawn(&mut w, &ta, bad.clone()).await;
        assert_eq!(code(&r), "invalid_args", "{bad}: {r}");
    }
    let (r, _) = spawn(
        &mut w,
        &ta,
        json!({"project": "personal", "prompt": "hi", "runtime": "claude_code"}),
    )
    .await;
    assert_eq!(address(&r), "personal/session-2", "{r}");
    hub.finish().await;
}

#[tokio::test]
async fn spawns_are_limited_per_chain_and_per_hour() {
    let hub = TestHub::start().await;
    let (_, t) = hub.enroll("one").await;
    let (mut w, _) = FakeWorker::online(&hub, &t, WS_PATH).await;
    let (a, ta) = started(&hub, &mut w, "Spawner").await;
    let per_chain = hqc_hub::config::Limits::default().spawns_per_chain;
    let per_hour = hqc_hub::config::Limits::default().spawns_per_hour;

    // One human turn is one chain: its spawns count together.
    human_turn(&hub, &mut w, &a).await;
    let mut first = Vec::new();
    for i in 0..per_chain {
        let (r, other) = spawn(&mut w, &ta, json!({"project": "personal", "prompt": "go"})).await;
        address(&r);
        if i == 0 {
            first = other;
        }
    }
    let (r, _) = spawn(&mut w, &ta, json!({"project": "personal", "prompt": "go"})).await;
    assert_eq!(code(&r), "limit_exceeded", "{r}");
    let chains: Vec<Uuid> =
        sqlx::query_scalar("SELECT DISTINCT spawn_chain_id FROM sessions WHERE spawned_by = $1")
            .bind(a.parse::<Uuid>().unwrap())
            .fetch_all(&hub.app.db)
            .await
            .unwrap();
    assert_eq!(chains.len(), 1);

    // A spawned agent's spawns continue the chain (hops + 1), so they count there too.
    let b = session_at(&hub, "session-2").await;
    let mut start = first
        .into_iter()
        .find(|f| f["type"] == "session.start" && f["payload"]["session_id"] == b.as_str());
    while start.is_none() {
        let f = w.recv().await;
        if f["type"] == "session.start" && f["payload"]["session_id"] == b.as_str() {
            start = Some(f);
        }
    }
    let start = start.unwrap();
    let tb = start["payload"]["session_token"]
        .as_str()
        .unwrap()
        .to_string();
    w.reply(&start["id"], "ack", json!({})).await;
    let input = loop {
        let f = w.recv().await;
        if f["type"] == "session.input" && f["payload"]["session_id"] == b.as_str() {
            break f;
        }
    };
    w.reply(
        &input["id"],
        "ack",
        json!({"event_id": input["payload"]["event_id"]}),
    )
    .await;
    hub.wait_session(&b, "B's turn", |v| v["state"] == "running")
        .await;
    let (r, _) = spawn(&mut w, &tb, json!({"project": "personal", "prompt": "go"})).await;
    assert_eq!(code(&r), "limit_exceeded", "{r}");

    // Per owner and hour, whatever the chains.
    sqlx::query(
        "UPDATE sessions SET spawn_chain_id = gen_random_uuid() WHERE spawn_chain_id IS NOT NULL",
    )
    .execute(&hub.app.db)
    .await
    .unwrap();
    for _ in per_chain..per_hour {
        let (r, _) = spawn(&mut w, &tb, json!({"project": "personal", "prompt": "go"})).await;
        address(&r);
        sqlx::query("UPDATE sessions SET spawn_chain_id = gen_random_uuid() WHERE spawn_chain_id IS NOT NULL")
            .execute(&hub.app.db)
            .await
            .unwrap();
    }
    let (r, _) = spawn(&mut w, &ta, json!({"project": "personal", "prompt": "go"})).await;
    assert_eq!(code(&r), "limit_exceeded", "{r}");
    assert!(r["error"]["message"].as_str().unwrap().contains("hour"));
    sqlx::query("UPDATE sessions SET created_at = now() - interval '61 minutes'")
        .execute(&hub.app.db)
        .await
        .unwrap();
    let (r, _) = spawn(&mut w, &ta, json!({"project": "personal", "prompt": "go"})).await;
    address(&r);

    // The chain's hop limit holds for spawns too.
    sqlx::query("UPDATE events SET chain = jsonb_set(chain, '{hops}', '20') WHERE event_id = $1")
        .bind(
            input["payload"]["event_id"]
                .as_str()
                .unwrap()
                .parse::<Uuid>()
                .unwrap(),
        )
        .execute(&hub.app.db)
        .await
        .unwrap();
    let (r, _) = spawn(&mut w, &tb, json!({"project": "personal", "prompt": "go"})).await;
    assert_eq!(code(&r), "limit_exceeded", "{r}");
    assert!(r["error"]["message"].as_str().unwrap().contains("20"));
    hub.finish().await;
}

/// SPEC 0.144: `hqc_spawn(provider)` names a provider of the owner; without `model` and
/// `provider` the new session runs on the caller's provider, or, when its workspace's machine
/// does not allow that one, on the runtime's own endpoint; both at once, or an unknown name,
/// is refused.
#[tokio::test]
async fn spawn_on_a_provider() {
    let hub = TestHub::start().await;
    let (_, t) = hub.enroll("one").await;
    let mut w = FakeWorker::connect(&hub, &t).await.expect("worker connect");
    w.hello_with(WS_PATH, hub.boot_id, json!({"providers": ["qwen-local"]}))
        .await;
    let pid = hub.personal_project().await;
    let (s, v) = hub.add_workspace(&mut w, &pid, WS_PATH).await;
    assert_eq!(s, 201, "{v}");
    let (s, p) = hub
        .post(
            "/api/providers",
            json!({"name": "qwen-local", "label": "Qwen", "base_url": "http://192.168.1.229:8082",
                   "model": "qwen3.8-27b"}),
        )
        .await;
    assert_eq!(s, 201, "{p}");
    let (_, glm) = hub
        .post(
            "/api/providers",
            json!({"name": "zai", "label": "GLM", "base_url": "https://api.z.ai/api/anthropic",
                   "model": "glm-5"}),
        )
        .await;
    let (_, ta) = started(&hub, &mut w, "Spawner").await;
    let start_of = |frames: Vec<Value>| frames.into_iter().find(|f| f["type"] == "session.start");

    let (r, before) = spawn(
        &mut w,
        &ta,
        json!({"project": "personal", "provider": "qwen-local", "prompt": "Read the code."}),
    )
    .await;
    let b = session_at(&hub, address(&r).trim_start_matches("personal/")).await;
    let start = match start_of(before) {
        Some(f) => f,
        None => w.expect("session.start").await,
    };
    assert_eq!(
        start["payload"]["provider"]["name"], "qwen-local",
        "{start}"
    );
    assert!(start["payload"].get("model").is_none(), "{start}");
    assert_eq!(hub.session(&b).await["agent"]["provider"]["id"], p["id"]);
    w.reply(&start["id"], "ack", json!({})).await;
    w.expect("session.input").await;

    for (args, why) in [
        (
            json!({"project": "personal", "provider": "qwen-local", "model": "opus", "prompt": "x"}),
            "both",
        ),
        (
            json!({"project": "personal", "provider": "nope", "prompt": "x"}),
            "unknown",
        ),
        (
            json!({"project": "personal", "provider": "zai", "prompt": "x"}),
            "not allowed",
        ),
    ] {
        let (r, _) = spawn(&mut w, &ta, args).await;
        assert_eq!(code(&r), "invalid_args", "{why}: {r}");
    }

    // A session on a provider passes it on; one on a provider its machine no longer allows
    // spawns on the runtime's own endpoint.
    sqlx::query("UPDATE sessions SET provider_id = $2 WHERE id = $1")
        .bind(Uuid::parse_str(&b).unwrap())
        .bind(Uuid::parse_str(glm["id"].as_str().unwrap()).unwrap())
        .execute(&hub.app.db)
        .await
        .unwrap();
    let tb = start["payload"]["session_token"]
        .as_str()
        .unwrap()
        .to_string();
    let (r, before) = spawn(
        &mut w,
        &tb,
        json!({"project": "personal", "prompt": "Help."}),
    )
    .await;
    let c = session_at(&hub, address(&r).trim_start_matches("personal/")).await;
    assert!(hub.session(&c).await["agent"].get("provider").is_none());
    if let Some(f) = start_of(before) {
        assert!(f["payload"].get("provider").is_none(), "{f}");
    }
    hub.finish().await;
}

/// `hqc_spawn` with `args`: the new session and its `session.start`, which may come before or
/// after the result; `frames` keeps the other frames for the next call.
async fn spawned(
    hub: &TestHub,
    w: &mut FakeWorker,
    token: &str,
    frames: &mut Vec<Value>,
    args: Value,
) -> (Value, Value) {
    let (r, before) = spawn(w, token, args).await;
    frames.extend(before);
    let sid = session_at(hub, address(&r).trim_start_matches("personal/")).await;
    let start = loop {
        if let Some(i) = frames.iter().position(|f| {
            f["type"] == "session.start" && f["payload"]["session_id"] == sid.as_str()
        }) {
            break frames.remove(i);
        }
        frames.push(w.expect("session.start").await);
    };
    (hub.session(&sid).await, start)
}

/// SPEC 0.343: `hqc_spawn` starts a session on Codex or an ACP agent the workspace's worker
/// offers, as a room's agent; such a session takes only its own model, never the caller's
/// Claude model, and a runtime with a provider, an unknown runtime or ACP agent fail the call
/// (with isolation, before a worktree is made). A caller on Codex passes its model to no Claude
/// Code session.
#[tokio::test]
async fn spawn_on_codex_and_an_acp_agent() {
    let hub = TestHub::start().await;
    let (_, t) = hub.enroll("one").await;
    let mut w = FakeWorker::connect(&hub, &t).await.expect("worker connect");
    let capabilities = json!({"claude_code": {"version": "2.1.307"},
        "codex": {"version": "0.172.0", "signed_in": true, "models": []},
        "acp_agents": [{"name": "agy", "version": "1.5.22"}]});
    w.hello_with(
        WS_PATH,
        hub.boot_id,
        json!({"capabilities": capabilities, "providers": ["qwen-local"]}),
    )
    .await;
    let pid = hub.personal_project().await;
    let (s, v) = hub.add_workspace(&mut w, &pid, WS_PATH).await;
    assert_eq!(s, 201, "{v}");
    let (s, p) = hub
        .post(
            "/api/providers",
            json!({"name": "qwen-local", "label": "Qwen", "base_url": "http://192.168.1.229:8082",
                   "model": "qwen3.8-27b"}),
        )
        .await;
    assert_eq!(s, 201, "{p}");
    let (_, ta) = started(&hub, &mut w, "Spawner").await;

    let mut frames = Vec::new();
    let (s, start) = spawned(
        &hub,
        &mut w,
        &ta,
        &mut frames,
        json!({"project": "personal", "runtime": "codex", "prompt": "Flash it."}),
    )
    .await;
    assert_eq!(s["agent"]["runtime"], "codex", "{s}");
    assert!(s["agent"]["model"].is_null(), "not the caller's model: {s}");
    assert_eq!(start["payload"]["runtime"], "codex", "{start}");
    assert!(start["payload"]["model"].is_null(), "{start}");

    let (s, start) = spawned(
        &hub,
        &mut w,
        &ta,
        &mut frames,
        json!({"project": "personal", "runtime": "codex", "model": "gpt-6.2-sol",
               "prompt": "Flash it."}),
    )
    .await;
    assert_eq!(
        (&s["agent"]["runtime"], &s["agent"]["model"]),
        (&json!("codex"), &json!("gpt-6.2-sol")),
        "{s}"
    );
    assert_eq!(start["payload"]["model"], "gpt-6.2-sol", "{start}");

    let (s, start) = spawned(
        &hub,
        &mut w,
        &ta,
        &mut frames,
        json!({"project": "personal", "runtime": "acp", "acp_agent": "agy",
               "prompt": "Review it."}),
    )
    .await;
    assert_eq!(
        (&s["agent"]["runtime"], &s["agent"]["acp_agent"]),
        (&json!("acp"), &json!("agy")),
        "{s}"
    );
    assert_eq!(start["payload"]["acp_agent"], "agy", "{start}");

    let before = sessions(&hub).await;
    for bad in [
        json!({"project": "personal", "prompt": "x", "runtime": "codex", "provider": "qwen-local"}),
        json!({"project": "personal", "prompt": "x", "runtime": "acp"}),
        json!({"project": "personal", "prompt": "x", "runtime": "acp", "acp_agent": "nope"}),
        json!({"project": "personal", "prompt": "x", "runtime": "codex", "acp_agent": "agy"}),
        json!({"project": "personal", "prompt": "x", "runtime": "gemini"}),
    ] {
        let (r, _) = spawn(&mut w, &ta, bad.clone()).await;
        assert_eq!(code(&r), "invalid_args", "{bad}: {r}");
    }
    assert_eq!(sessions(&hub).await, before);

    // With isolation, an ACP agent the worker does not offer fails before a worktree is made.
    let worktrees = workspaces(&hub).await;
    let (r, _) = spawn(
        &mut w,
        &ta,
        json!({"project": "personal", "prompt": "x", "runtime": "acp", "acp_agent": "nope",
               "isolation": "worktree"}),
    )
    .await;
    assert_eq!(code(&r), "invalid_args", "{r}");
    assert_eq!(workspaces(&hub).await, worktrees);

    // A caller on Codex gives a Claude Code session it starts neither its model nor a provider.
    let (s, v) = hub
        .post(
            &format!("/api/projects/{pid}/sessions"),
            json!({"title": "Codex spawner", "runtime": "codex", "model": "gpt-6.2-sol"}),
        )
        .await;
    assert_eq!(s, 201, "{v}");
    let cid = v["id"].as_str().unwrap().to_string();
    let start = loop {
        if let Some(i) = frames.iter().position(|f| {
            f["type"] == "session.start" && f["payload"]["session_id"] == cid.as_str()
        }) {
            break frames.remove(i);
        }
        frames.push(w.expect("session.start").await);
    };
    w.reply(&start["id"], "ack", json!({})).await;
    let tc = start["payload"]["session_token"]
        .as_str()
        .unwrap()
        .to_string();
    let (s, start) = spawned(
        &hub,
        &mut w,
        &tc,
        &mut frames,
        json!({"project": "personal", "prompt": "Read it."}),
    )
    .await;
    assert_eq!(s["agent"]["runtime"], "claude_code", "{s}");
    assert!(
        s["agent"]["model"].is_null(),
        "not the Codex caller's model: {s}"
    );
    assert!(start["payload"]["model"].is_null(), "{start}");
    hub.finish().await;
}
