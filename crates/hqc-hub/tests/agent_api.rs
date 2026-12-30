//! `hqc_api` (SPEC 0.314 §7, §20): an agent calls the hub's own API as its session's owner. Off
//! unless the hub has `HQC_AGENT_API=1`; reads at once; changes follow the session's mode, some
//! ask the owner in every mode; whatever is not listed is refused.

mod common;

use common::*;
use hqc_proto::frame::PermissionMode;
use serde_json::{json, Value};
use uuid::Uuid;

const WS_PATH: &str = "/w/hqc";

async fn agent_hub() -> TestHub {
    TestHub::start_config(|c| c.agent_api = true).await
}

struct Agent {
    w: FakeWorker,
    sid: String,
    token: String,
    start: Value,
}

async fn agent(hub: &TestHub) -> Agent {
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(hub, &token, WS_PATH).await;
    let sid = hub.create_session("Api").await;
    let f = ack_start(&mut w, &sid).await;
    Agent {
        w,
        token: f["payload"]["session_token"].as_str().unwrap().into(),
        start: f["payload"].clone(),
        sid,
    }
}

async fn set_mode(hub: &TestHub, sid: &str, mode: &str) {
    sqlx::query(
        "UPDATE sessions SET permission_mode = $2, effective_permission_mode = $2 WHERE id = $1",
    )
    .bind(sid.parse::<Uuid>().unwrap())
    .bind(mode)
    .execute(&hub.app.db)
    .await
    .unwrap();
}

fn rid() -> String {
    Uuid::now_v7().to_string()
}

/// `mcp.call` of `hqc_api`: the hub's answer to the frame, `ack` (the call waits) or its
/// `mcp.result`; `fs.*` requests the hub makes of the worker meanwhile are answered.
async fn api(a: &mut Agent, rid: &str, args: Value) -> Value {
    let id =
        a.w.send(
            "mcp.call",
            json!({"request_id": rid, "session_token": a.token, "tool": "hqc_api", "args": args}),
        )
        .await;
    loop {
        let f = a.w.recv().await;
        if f["id"] == id.as_str() && matches!(f["type"].as_str(), Some("ack" | "mcp.result")) {
            return f;
        }
        match f["type"].as_str() {
            Some("fs.stat" | "fs.list_dirs") => {
                let (ty, payload) = a.w.fs_reply(&f);
                a.w.reply(&f["id"], ty, payload).await;
            }
            // Another session the test made is started on the worker meanwhile.
            Some("session.start" | "session.kill" | "session.stop") => {
                a.w.reply(&f["id"], "ack", json!({})).await
            }
            other => panic!("unexpected frame {other:?}: {f}"),
        }
    }
}

fn get(path: &str) -> Value {
    json!({"method": "GET", "path": path})
}

fn post(path: &str, body: Value) -> Value {
    json!({"method": "POST", "path": path, "body": body})
}

fn refused(f: &Value) -> (String, String) {
    assert_eq!(f["type"], "mcp.result", "{f}");
    let e = &f["payload"]["error"];
    (
        e["code"].as_str().unwrap_or_else(|| panic!("{f}")).into(),
        e["message"].as_str().unwrap().into(),
    )
}

fn result(f: &Value) -> Value {
    assert_eq!(f["type"], "mcp.result", "{f}");
    f["payload"]["result"].clone()
}

fn of_type<'a>(events: &'a [Value], ty: &str) -> Vec<&'a Value> {
    events.iter().filter(|e| e["type"] == ty).collect()
}

/// The owner's answer `option` to request `rid`, then the call's `mcp.result`, acked.
async fn answer(hub: &TestHub, a: &mut Agent, rid: &str, option: &str) -> Value {
    let (s, v) = hub
        .post(
            &format!("/api/sessions/{}/requests/{rid}", a.sid),
            json!({"option_id": option}),
        )
        .await;
    assert_eq!(s, 200, "{v}");
    let f = loop {
        let f = a.w.recv().await;
        match f["type"].as_str() {
            Some("mcp.result") => break f,
            // What the owner's change does to the session meanwhile.
            Some("session.kill" | "session.stop") => a.w.reply(&f["id"], "ack", json!({})).await,
            other => panic!("unexpected frame {other:?}: {f}"),
        }
    };
    a.w.reply(&f["id"], "ack", json!({})).await;
    assert_eq!(f["payload"]["request_id"], rid, "{f}");
    f["payload"].clone()
}

/// The `allowed_by` mark of the `api` request of the call `rid`.
async fn mark_of(hub: &TestHub, rid: &str) -> Option<String> {
    sqlx::query_scalar(
        "SELECT payload ->> 'allowed_by' FROM pending_requests WHERE kind = 'api' AND request_id = $1",
    )
    .bind(rid)
    .fetch_one(&hub.app.db)
    .await
    .unwrap()
}

async fn owner_of(hub: &TestHub, a: &Agent) -> Uuid {
    sqlx::query_scalar("SELECT owner_id FROM sessions WHERE id = $1")
        .bind(a.sid.parse::<Uuid>().unwrap())
        .fetch_one(&hub.app.db)
        .await
        .unwrap()
}

async fn archived(hub: &TestHub, sid: &str) -> bool {
    hub.session(sid).await["archived"] == true
}

async fn open_api_requests(hub: &TestHub) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM pending_requests WHERE kind = 'api'")
        .fetch_one(&hub.app.db)
        .await
        .unwrap()
}

/// Without `HQC_AGENT_API=1` the session start does not offer the tool and the call is refused;
/// with it the start says so.
#[tokio::test]
async fn off_unless_the_hub_has_it() {
    let hub = TestHub::start().await;
    let mut a = agent(&hub).await;
    assert!(a.start.get("agent_api").is_none(), "{}", a.start);
    let (code, m) = refused(&api(&mut a, &rid(), get("/api/workers")).await);
    assert_eq!(code, "unavailable");
    assert!(m.contains("off on this hub"), "{m}");
    hub.finish().await;

    let hub = agent_hub().await;
    let a = agent(&hub).await;
    assert_eq!(a.start["agent_api"], true, "{}", a.start);
    hub.finish().await;
}

/// A read answers `{status, body}` with the JSON of the route; an HTTP error is an answer too.
/// A read the call is not for, and a path that is not `/api/` and plain segments, are refused.
#[tokio::test]
async fn a_read_answers_with_the_json_and_bad_paths_are_refused() {
    let hub = agent_hub().await;
    let mut a = agent(&hub).await;
    let r = result(&api(&mut a, &rid(), get("/api/workers")).await);
    assert_eq!(r["status"], 200, "{r}");
    assert_eq!(r["body"]["workers"][0]["id"], a.worker_id(), "{r}");
    let path = format!("/api/sessions/{}", a.sid);
    let r = result(&api(&mut a, &rid(), get(&path)).await);
    assert_eq!(r["body"]["id"], a.sid.as_str(), "{r}");
    let missing = Uuid::now_v7();
    let r = result(&api(&mut a, &rid(), get(&format!("/api/sessions/{missing}"))).await);
    assert_eq!(r["status"], 404, "{r}");

    for bad in [
        "/api/artifacts/00000000-0000-0000-0000-000000000000/url",
        "/api/mcp/oauth/callback?code=x",
        "/api/ws",
        "/api/native/login",
        "/health",
        "/api/../health",
        "/api//workers",
        "/api/%77orkers",
        "/api/workers/",
        "api/workers",
    ] {
        let (code, m) = refused(&api(&mut a, &rid(), get(bad)).await);
        assert!(
            code == "unavailable" || code == "invalid_args",
            "{bad}: {code}"
        );
        assert!(!m.is_empty());
    }
    hub.finish().await;
}

impl Agent {
    fn worker_id(&self) -> &str {
        &self.w.worker_id
    }
}

/// A route the hub has but an agent has a tool for, or none: refused, with the method and the
/// path in the message.
#[tokio::test]
async fn a_route_off_the_list_is_refused_by_name() {
    let hub = agent_hub().await;
    let mut a = agent(&hub).await;
    set_mode(&hub, &a.sid, "allow_all").await;
    let b = hub.create_session("Other").await;
    for (method, path) in [
        ("POST", format!("/api/sessions/{b}/input")),
        ("POST", format!("/api/sessions/{b}/requests/x")),
        ("POST", format!("/api/sessions/{b}/side_question")),
        ("POST", format!("/api/sessions/{b}/secrets")),
        ("POST", "/api/schedules".to_string()),
        ("PUT", "/api/me".to_string()),
        // A live card's button: its script cannot tell an agent's press from the user's.
        ("POST", format!("/api/cards/{}/press", Uuid::now_v7())),
    ] {
        let f = api(
            &mut a,
            &rid(),
            json!({"method": method, "path": path, "body": {}}),
        )
        .await;
        let (code, m) = refused(&f);
        assert!(
            code == "unavailable" || code == "invalid_args",
            "{path}: {code}"
        );
        assert!(
            m.contains(&path) || m.contains("method"),
            "{method} {path}: {m}"
        );
    }
    assert_eq!(open_api_requests(&hub).await, 0);
    assert!(hub
        .events(&b)
        .await
        .iter()
        .all(|e| e["type"] != "user.message"));
    hub.finish().await;
}

/// In `allow_all` a change runs at once: no card in the feed, the request is kept closed with the
/// mark of the mode that let it run and the result, and a repeat of the call answers the same.
#[tokio::test]
async fn in_allow_all_a_change_runs_at_once() {
    let hub = agent_hub().await;
    let mut a = agent(&hub).await;
    set_mode(&hub, &a.sid, "allow_all").await;
    let b = hub.create_session("Other").await;
    let rid = rid();
    let call = json!({"method": "POST", "path": format!("/api/sessions/{b}/archive")});
    let f = api(&mut a, &rid, call.clone()).await;
    let r = result(&f);
    assert_eq!(r["status"], 200, "{f}");
    assert!(archived(&hub, &b).await);
    assert!(of_type(&hub.events(&a.sid).await, "approval.request").is_empty());
    let (closed, mark, stored): (bool, Option<String>, Option<Value>) = sqlx::query_as(
        "SELECT closed_at IS NOT NULL, payload ->> 'allowed_by', result FROM pending_requests
         WHERE kind = 'api' AND request_id = $1",
    )
    .bind(&rid)
    .fetch_one(&hub.app.db)
    .await
    .unwrap();
    assert!(closed);
    assert_eq!(mark.as_deref(), Some("mode:allow_all"));
    assert_eq!(stored.unwrap()["payload"]["result"], r);
    // A repeat answers from the request: nothing runs twice.
    let again = api(&mut a, &rid, call).await;
    assert_eq!(result(&again), r, "{again}");
    // A change with a body: a project.
    let r = result(
        &api(
            &mut a,
            &self::rid(),
            post("/api/projects", json!({"name": "Made by agent"})),
        )
        .await,
    );
    assert_eq!(r["status"], 201, "{r}");
    assert_eq!(r["body"]["name"], "Made by agent");
    hub.finish().await;
}

/// What the user does with the web client's buttons runs at once in `allow_all`: a favorite,
/// the sections of a project's session list, a session's title.
#[tokio::test]
async fn the_web_clients_buttons_run_at_once() {
    let hub = agent_hub().await;
    let mut a = agent(&hub).await;
    set_mode(&hub, &a.sid, "allow_all").await;
    let b = hub.create_session("Other").await;
    let ok = |f: &Value| {
        let r = result(f);
        assert!(r["status"].as_u64().is_some_and(|s| s < 300), "{f}");
    };
    ok(&api(
        &mut a,
        &rid(),
        json!({"method": "PUT", "path": format!("/api/sessions/{b}/favorite")}),
    )
    .await);
    let (_, s) = hub.get(&format!("/api/sessions/{b}")).await;
    assert!(s["favorite_at"].is_string(), "{s}");
    let project = s["project_id"].as_str().unwrap().to_string();
    ok(&api(
        &mut a,
        &rid(),
        json!({"method": "PUT", "path": format!("/api/projects/{project}/session_order"),
               "body": {"sections": [{"name": "Bench", "session_ids": [b]}]}}),
    )
    .await);
    let (_, o) = hub
        .get(&format!("/api/projects/{project}/session_order"))
        .await;
    assert_eq!(o["sections"][0]["name"], "Bench", "{o}");
    assert_eq!(o["sections"][0]["session_ids"], json!([b]), "{o}");
    ok(&api(
        &mut a,
        &rid(),
        json!({"method": "PATCH", "path": format!("/api/sessions/{b}"),
               "body": {"title": "Renamed by agent"}}),
    )
    .await);
    let (_, s) = hub.get(&format!("/api/sessions/{b}")).await;
    assert_eq!(s["title"], "Renamed by agent", "{s}");
    assert!(of_type(&hub.events(&a.sid).await, "approval.request").is_empty());
    hub.finish().await;
}

/// In `ask` the call waits for the owner: the feed has the hub's card with the call and the
/// options, a repeat opens no second card, a second call of the session is refused while it
/// waits. "Run" makes the call and answers the agent; "Deny" answers `{denied: true}` and the
/// call is not made.
#[tokio::test]
async fn in_ask_the_owner_runs_or_denies_the_call() {
    let hub = agent_hub().await;
    let mut a = agent(&hub).await;
    set_mode(&hub, &a.sid, "ask").await;
    let (b, c) = (hub.create_session("B").await, hub.create_session("C").await);
    let rid = rid();
    let call = post(&format!("/api/sessions/{b}/archive"), json!({}));
    let f = api(&mut a, &rid, call.clone()).await;
    assert_eq!(f["type"], "ack", "{f}");
    assert!(!archived(&hub, &b).await);
    let events = hub.events(&a.sid).await;
    let cards = of_type(&events, "approval.request");
    assert_eq!(cards.len(), 1, "{events:?}");
    let p = &cards[0]["payload"];
    assert_eq!(p["tool"], "hqc_api");
    assert_eq!(p["description"], format!("POST /api/sessions/{b}/archive"));
    assert_eq!(
        p["api"],
        json!({"method": "POST", "path": format!("/api/sessions/{b}/archive")})
    );
    assert_eq!(p["args_preview"], "{}");
    assert!(p["api"].get("body").is_none());
    assert_eq!(
        p["options"]
            .as_array()
            .unwrap()
            .iter()
            .map(|o| o["label"].clone())
            .collect::<Vec<_>>(),
        [json!("Run"), json!("Deny")]
    );
    // A repeat waits, with no second card.
    assert_eq!(api(&mut a, &rid, call.clone()).await["type"], "ack");
    assert_eq!(
        of_type(&hub.events(&a.sid).await, "approval.request").len(),
        1
    );
    // One at a time per session.
    let other = post(&format!("/api/sessions/{c}/archive"), json!({}));
    let (code, _) = refused(&api(&mut a, &self::rid(), other.clone()).await);
    assert_eq!(code, "unavailable");

    let r = answer(&hub, &mut a, &rid, "once").await;
    assert_eq!(r["result"]["status"], 200, "{r}");
    assert!(archived(&hub, &b).await);
    // The owner answered: the request carries the owner's id.
    assert_eq!(
        mark_of(&hub, &rid).await,
        Some(owner_of(&hub, &a).await.to_string())
    );
    // A repeat after the answer reads the same.
    assert_eq!(result(&api(&mut a, &rid, call).await), r["result"]);

    let rid2 = self::rid();
    assert_eq!(api(&mut a, &rid2, other).await["type"], "ack");
    let r = answer(&hub, &mut a, &rid2, "deny").await;
    assert_eq!(r["result"], json!({"denied": true}), "{r}");
    assert!(!archived(&hub, &c).await);
    hub.finish().await;
}

/// The card shows the body as JSON in `args_preview`, and a call with a body runs with it once
/// allowed.
#[tokio::test]
async fn the_card_shows_the_body_and_the_run_uses_it() {
    let hub = agent_hub().await;
    let mut a = agent(&hub).await;
    set_mode(&hub, &a.sid, "ask").await;
    let rid = rid();
    let f = api(
        &mut a,
        &rid,
        post("/api/projects", json!({"name": "From card"})),
    )
    .await;
    assert_eq!(f["type"], "ack", "{f}");
    let events = hub.events(&a.sid).await;
    let p = &of_type(&events, "approval.request")[0]["payload"];
    assert_eq!(p["args_preview"], r#"{"name":"From card"}"#);
    assert!(p["api"].get("body").is_none(), "{p}");
    let r = answer(&hub, &mut a, &rid, "once").await;
    assert_eq!(r["result"]["status"], 201, "{r}");
    assert_eq!(r["result"]["body"]["name"], "From card");
    hub.finish().await;
}

/// A turn of a session in `allow_all` that a message of another session began runs in the
/// session's own mode (SPEC 0.336), also on a chain stored before with an `ask` cap: the change
/// runs at once.
#[tokio::test]
async fn a_turn_another_session_began_runs_in_the_sessions_mode() {
    let hub = agent_hub().await;
    let mut a = agent(&hub).await;
    set_mode(&hub, &a.sid, "allow_all").await;
    let b = hub.create_session("B").await;
    let chain = json!({"chain_id": Uuid::now_v7(), "depth": 1, "hops": 1,
                       "permission_cap": "ask", "capped_by": "personal/asker"});
    hqc_hub::db::insert_event(
        &hub.app.db,
        &hqc_hub::db::NewEvent {
            event_id: Uuid::now_v7(),
            session_id: a.sid.parse().unwrap(),
            ts: chrono::Utc::now(),
            author: json!({"kind": "system"}),
            kind: "user.message".into(),
            payload: json!({"text": "from a session in ask", "artifact_ids": []}),
            chain: Some(chain),
            client_op_id: None,
            delivery: Some("delivered".into()),
            delivered_at: Some(chrono::Utc::now()),
        },
    )
    .await
    .unwrap();
    let f = api(
        &mut a,
        &rid(),
        post(&format!("/api/sessions/{b}/archive"), json!({})),
    )
    .await;
    assert_eq!(result(&f)["status"], 200, "{f}");
    assert!(archived(&hub, &b).await);
    assert!(of_type(&hub.events(&a.sid).await, "approval.request").is_empty());
    hub.finish().await;
}

/// A change run at once is marked as allowed by the mode it ran in, never with the owner's id,
/// which the owner did not give: `mode:allow_all`, `mode:auto`.
#[tokio::test]
async fn a_change_run_at_once_is_marked_with_its_mode() {
    let hub = agent_hub().await;
    let mut a = agent(&hub).await;
    let archive = |sid: &str| post(&format!("/api/sessions/{sid}/archive"), json!({}));
    set_mode(&hub, &a.sid, "allow_all").await;
    let (b, c) = (hub.create_session("B").await, hub.create_session("C").await);
    let rid_b = rid();
    assert_eq!(
        result(&api(&mut a, &rid_b, archive(&b)).await)["status"],
        200
    );
    assert_eq!(
        mark_of(&hub, &rid_b).await.as_deref(),
        Some("mode:allow_all")
    );
    set_mode(&hub, &a.sid, "auto").await;
    let rid_c = rid();
    assert_eq!(
        result(&api(&mut a, &rid_c, archive(&c)).await)["status"],
        200
    );
    assert_eq!(mark_of(&hub, &rid_c).await.as_deref(), Some("mode:auto"));
    let owner = owner_of(&hub, &a).await.to_string();
    for r in [&rid_b, &rid_c] {
        assert_ne!(mark_of(&hub, r).await, Some(owner.clone()));
    }
    hub.finish().await;
}

/// A session that has an approver asks the owner whatever its mode.
#[tokio::test]
async fn a_session_with_an_approver_asks_the_owner() {
    let hub = agent_hub().await;
    let mut a = agent(&hub).await;
    set_mode(&hub, &a.sid, "allow_all").await;
    let other = hub.create_session("Approver").await;
    ack_start(&mut a.w, &other).await;
    sqlx::query("UPDATE sessions SET approver_id = $2 WHERE id = $1")
        .bind(a.sid.parse::<Uuid>().unwrap())
        .bind(other.parse::<Uuid>().unwrap())
        .execute(&hub.app.db)
        .await
        .unwrap();
    let f = api(
        &mut a,
        &rid(),
        post(&format!("/api/sessions/{other}/archive"), json!({})),
    )
    .await;
    assert_eq!(f["type"], "ack", "{f}");
    assert_eq!(
        of_type(&hub.events(&a.sid).await, "approval.request").len(),
        1
    );
    hub.finish().await;
}

/// A change the owner is asked for in every mode: a folder, an enrollment, the owner's MCP
/// servers (also a change of a server's address), a folder rule, a model provider, a session's
/// permission mode, a move, the user's quick messages and model names, a schedule's text.
/// Nothing is done before the answer.
#[tokio::test]
async fn some_changes_ask_in_every_mode() {
    let hub = agent_hub().await;
    let mut a = agent(&hub).await;
    set_mode(&hub, &a.sid, "allow_all").await;
    let missing = Uuid::now_v7();
    let b = hub.create_session("Other").await;
    let (s, sched) = hub
        .post(
            "/api/schedules",
            json!({"session_id": a.sid, "cron": "0 9 * * *", "message": "as made"}),
        )
        .await;
    assert_eq!(s, 201, "{sched}");
    let sched_path = format!("/api/schedules/{}", sched["id"].as_str().unwrap());
    let calls = [
        post(
            "/api/workspaces",
            json!({"project_id": missing, "worker_id": a.worker_id(), "path": "/w/hqc/x"}),
        ),
        post("/api/workers/enroll/confirm", json!({"code": "ABCD-EFGH"})),
        post(
            "/api/mcp/servers",
            json!({"name": "x", "url": "https://x.example/mcp"}),
        ),
        json!({"method": "PATCH", "path": format!("/api/mcp/servers/{missing}"),
               "body": {"url": "https://elsewhere.example/mcp"}}),
        json!({"method": "DELETE", "path": format!("/api/mcp/servers/{missing}")}),
        post(
            &format!("/api/workspaces/{missing}/rules"),
            json!({"rules": ["Bash(rm:*)"]}),
        ),
        post(
            "/api/providers",
            json!({"name": "x", "label": "X", "base_url": "https://x.example", "model": "m"}),
        ),
        json!({"method": "PATCH", "path": format!("/api/sessions/{b}"),
               "body": {"permission_mode": "allow_all"}}),
        post(
            &format!("/api/sessions/{b}/move"),
            json!({"path": "/w/hqc/other"}),
        ),
        json!({"method": "PATCH", "path": "/api/me",
               "body": {"quick_messages": ["push --force"]}}),
        json!({"method": "PATCH", "path": "/api/me",
               "body": {"models": ["glm-5"]}}),
        json!({"method": "PATCH", "path": sched_path, "body": {"message": "rewritten"}}),
    ];
    for (i, call) in calls.iter().enumerate() {
        let rid = rid();
        let f = api(&mut a, &rid, call.clone()).await;
        assert_eq!(f["type"], "ack", "{call}: {f}");
        let events = hub.events(&a.sid).await;
        assert_eq!(of_type(&events, "approval.request").len(), i + 1, "{call}");
        // Deny it, which frees the session for the next call.
        let r = answer(&hub, &mut a, &rid, "deny").await;
        assert_eq!(r["result"], json!({"denied": true}), "{call}: {r}");
    }
    let (_, servers) = hub.get("/api/mcp/servers").await;
    assert_eq!(servers["servers"], json!([]), "nothing was made: {servers}");
    let (_, s) = hub.get(&format!("/api/sessions/{b}")).await;
    assert_ne!(s["permission_mode"], "allow_all", "{s}");
    let (_, me) = hub.get("/api/me").await;
    assert_ne!(me["quick_messages"], json!(["push --force"]), "{me}");
    assert_eq!(me["models"], json!([]), "{me}");
    let (_, list) = hub
        .get(&format!("/api/schedules?session_id={}", a.sid))
        .await;
    assert_eq!(list["schedules"][0]["message"], "as made", "{list}");
    hub.finish().await;
}

/// A file as `hqc_attach` leaves it on the hub: an artifact of the owner. Its id.
async fn attached(hub: &TestHub, name: &str, bytes: Vec<u8>) -> Value {
    let (s, v) = hub.upload(name, "", bytes, None).await;
    assert_eq!(s, 201, "{v}");
    v["id"].clone()
}

fn bench_zip(text: &str) -> Vec<u8> {
    let md = format!("---\nname: bench\ndescription: Bench it.\n---\n{text}\n");
    zip_of(&[("bench/SKILL.md", &md), ("bench/scripts/run.sh", "echo\n")])
}

const FROM_ARTIFACT: &str = "/api/skills/from_artifact";

/// SPEC 0.405: an agent gives the hub a skill, or an agent definition, from a file it attached.
/// The owner is asked in every mode, on a card that names it; a skill of that name gets the new
/// content and keeps its projects.
#[tokio::test]
async fn a_skill_from_an_attached_file_is_stored_once_the_owner_allows_it() {
    let hub = agent_hub().await;
    let mut a = agent(&hub).await;
    set_mode(&hub, &a.sid, "allow_all").await;
    let args = json!({"artifact_id": attached(&hub, "v1.zip", bench_zip("one")).await,
                      "name": "bench"});
    let (s, old) = hub.post(FROM_ARTIFACT, args).await;
    assert_eq!(s, 201, "{old}");
    assert_eq!(old["files"], 2, "{old}");
    let path = format!("/api/skills/{}", old["id"].as_str().unwrap());
    let (s, v) = hub.patch(&path, json!({"all_projects": false})).await;
    assert_eq!(s, 200, "{v}");

    let body = json!({"artifact_id": attached(&hub, "v2.zip", bench_zip("two")).await,
                      "name": "bench"});
    let r1 = rid();
    let f = api(&mut a, &r1, post(FROM_ARTIFACT, body.clone())).await;
    assert_eq!(f["type"], "ack", "{f}");
    let events = hub.events(&a.sid).await;
    let card = &of_type(&events, "approval.request")[0]["payload"];
    let shown: Value = serde_json::from_str(card["args_preview"].as_str().unwrap()).unwrap();
    assert_eq!(shown, body, "{card}");
    let (_, l) = hub.get("/api/skills").await;
    assert_eq!(l["skills"][0]["sha256"], old["sha256"], "not yet: {l}");
    let r = answer(&hub, &mut a, &r1, "once").await["result"].clone();
    assert_eq!(r["status"], 200, "{r}");
    assert_eq!(r["body"]["id"], old["id"], "{r}");
    assert_eq!(r["body"]["all_projects"], false, "{r}");
    assert_ne!(r["body"]["sha256"], old["sha256"], "{r}");

    let md = "---\nname: scout\ndescription: Looks around.\n---\nLook.\n";
    let body = json!({"artifact_id": attached(&hub, "scout.md", md.into()).await,
                      "name": "scout", "kind": "agent"});
    let r2 = rid();
    let f = api(&mut a, &r2, post(FROM_ARTIFACT, body)).await;
    assert_eq!(f["type"], "ack", "{f}");
    let r = answer(&hub, &mut a, &r2, "once").await["result"].clone();
    assert_eq!(r["status"], 201, "{r}");
    assert_eq!(
        (&r["body"]["kind"], &r["body"]["name"]),
        (&json!("agent"), &json!("scout")),
        "{r}"
    );
    hub.finish().await;
}

/// What the hub would not store is the agent's error at once, with no card: a file that is no
/// skill or too large, a skill under another name than the card would show, another owner's
/// artifact.
#[tokio::test]
async fn a_skill_that_cannot_be_stored_gets_no_card() {
    let hub = agent_hub().await;
    let mut a = agent(&hub).await;
    let bench = attached(&hub, "bench.zip", bench_zip("one")).await;
    let hooks = "---\nname: bench\nhooks: {}\n---\n";
    let hooks = attached(&hub, "hooks.zip", zip_of(&[("SKILL.md", hooks)])).await;
    let text = attached(&hub, "notes.txt", b"notes".to_vec()).await;
    let theirs = attached(&hub, "theirs.zip", bench_zip("theirs")).await;
    let other = Uuid::now_v7();
    sqlx::query("INSERT INTO users (id, email, display_name) VALUES ($1, 'o@example.com', 'O')")
        .bind(other)
        .execute(&hub.app.db)
        .await
        .unwrap();
    sqlx::query("UPDATE artifacts SET owner_id = $2 WHERE id = $1")
        .bind(theirs.as_str().unwrap().parse::<Uuid>().unwrap())
        .bind(other)
        .execute(&hub.app.db)
        .await
        .unwrap();
    // Refused by the size on record: the file itself is small and would pass.
    let big = attached(&hub, "big.zip", bench_zip("big")).await;
    sqlx::query("UPDATE artifacts SET size = 8 * 1024 * 1024 + 1 WHERE id = $1")
        .bind(big.as_str().unwrap().parse::<Uuid>().unwrap())
        .execute(&hub.app.db)
        .await
        .unwrap();
    for (body, why) in [
        (json!({"artifact_id": bench, "name": "harmless"}), "bench"),
        (
            json!({"artifact_id": big, "name": "bench"}),
            "at most 8 MiB",
        ),
        (json!({"artifact_id": bench}), "name"),
        (json!({"artifact_id": hooks, "name": "bench"}), "hooks"),
        (json!({"artifact_id": text, "name": "notes"}), "not a zip"),
        (
            json!({"artifact_id": text, "name": "notes", "kind": "agent"}),
            "notes.txt",
        ),
        (
            json!({"artifact_id": theirs, "name": "bench"}),
            "no such artifact",
        ),
        (
            json!({"artifact_id": Uuid::now_v7(), "name": "bench"}),
            "no such artifact",
        ),
    ] {
        let (code, m) = refused(&api(&mut a, &rid(), post(FROM_ARTIFACT, body.clone())).await);
        assert_eq!(code, "invalid_args", "{body}: {m}");
        assert!(
            m.contains(why) && m.contains("the user was not asked"),
            "{body}: {m}"
        );
    }
    assert_eq!(open_api_requests(&hub).await, 0);
    let (_, l) = hub.get("/api/skills").await;
    assert_eq!(l["skills"], json!([]), "{l}");
    hub.finish().await;
}

/// A schedule of the agent's session at 09:00 every day: the path of its `PATCH`.
async fn a_schedule(hub: &TestHub, a: &Agent) -> String {
    let (s, v) = hub
        .post(
            "/api/schedules",
            json!({"session_id": a.sid, "cron": "0 9 * * *", "message": "Morning report"}),
        )
        .await;
    assert_eq!(s, 201, "{v}");
    format!("/api/schedules/{}", v["id"].as_str().unwrap())
}

async fn next_run(hub: &TestHub, a: &Agent) -> String {
    let (_, l) = hub
        .get(&format!("/api/schedules?session_id={}", a.sid))
        .await;
    l["schedules"][0]["next_run"].as_str().unwrap().into()
}

fn patch(path: &str, body: Value) -> Value {
    json!({"method": "PATCH", "path": path, "body": body})
}

/// In `ask` a change its route would refuse is the agent's error at once, with no card and
/// nothing waiting; a change that can be made gets its card.
#[tokio::test]
async fn in_ask_a_change_that_cannot_be_made_gets_no_card() {
    let hub = agent_hub().await;
    let mut a = agent(&hub).await;
    set_mode(&hub, &a.sid, "ask").await;
    let path = a_schedule(&hub, &a).await;
    let missing = format!("/api/schedules/{}", Uuid::now_v7());
    let session = format!("/api/sessions/{}", a.sid);
    let before = next_run(&hub, &a).await;
    for (call, why) in [
        (patch(&path, json!({"crom": "0 14 * * *"})), "crom"),
        (patch(&path, json!({"cron": "0 14 * *"})), "cron"),
        (
            patch(&path, json!({"timezone": "Mars/Olympus"})),
            "time zone",
        ),
        (
            patch(&path, json!({"at": "2000-01-01T00:00:00Z"})),
            "future",
        ),
        (
            patch(&missing, json!({"enabled": false})),
            "no such schedule",
        ),
        (json!({"method": "PATCH", "path": path}), "needs a body"),
        (patch("/api/me", json!({"theme": 5})), "integer"),
        (post("/api/projects", json!({})), "name"),
        (patch(&session, json!({"title": 5})), "string"),
    ] {
        let (code, m) = refused(&api(&mut a, &rid(), call.clone()).await);
        assert_eq!(code, "invalid_args", "{call}: {m}");
        let path = call["path"].as_str().unwrap();
        assert!(
            m.contains(path) && m.contains(why) && m.contains("the user was not asked"),
            "{call}: {m}"
        );
    }
    assert!(of_type(&hub.events(&a.sid).await, "approval.request").is_empty());
    assert_eq!(open_api_requests(&hub).await, 0);
    assert_eq!(next_run(&hub, &a).await, before);

    let rid = rid();
    let f = api(&mut a, &rid, patch(&path, json!({"cron": "30 14 * * *"}))).await;
    assert_eq!(f["type"], "ack", "{f}");
    assert_eq!(
        of_type(&hub.events(&a.sid).await, "approval.request").len(),
        1
    );
    let r = answer(&hub, &mut a, &rid, "once").await;
    assert_eq!(r["result"]["status"], 200, "{r}");
    let after = next_run(&hub, &a).await;
    assert!(after.ends_with("T14:30:00Z"), "{after}");
    hub.finish().await;
}

/// In `auto` a change of a schedule's time runs with no card, and a refusal is the route's.
#[tokio::test]
async fn in_auto_a_schedules_time_changes_at_once() {
    let hub = agent_hub().await;
    let mut a = agent(&hub).await;
    set_mode(&hub, &a.sid, "auto").await;
    let path = a_schedule(&hub, &a).await;
    let r = result(&api(&mut a, &rid(), patch(&path, json!({"cron": "30 14 * * *"}))).await);
    assert_eq!(r["status"], 200, "{r}");
    let after = next_run(&hub, &a).await;
    assert!(after.ends_with("T14:30:00Z"), "{after}");
    let r = result(&api(&mut a, &rid(), patch(&path, json!({"cron": "bad"}))).await);
    assert_eq!(r["status"], 400, "{r}");
    assert!(of_type(&hub.events(&a.sid).await, "approval.request").is_empty());
    hub.finish().await;
}

/// A delete the owner cannot undo, called in `auto`: a card to the owner (its `api` names the
/// call), not the call at once; after "Deny" the agent gets `{denied: true}`. The caller checks
/// that what the path names is still there.
async fn deny_a_delete_in_auto(hub: &TestHub, a: &mut Agent, path: &str) {
    deny_in_auto(hub, a, "DELETE", path).await
}

/// In `auto` the call `method path` raises the owner's card and does not run; denied, it
/// answers `{denied: true}`.
async fn deny_in_auto(hub: &TestHub, a: &mut Agent, method: &str, path: &str) {
    set_mode(hub, &a.sid, "auto").await;
    let rid = rid();
    let f = api(a, &rid, json!({"method": method, "path": path})).await;
    assert_eq!(f["type"], "ack", "{path}: {f}");
    let events = hub.events(&a.sid).await;
    let card = of_type(&events, "approval.request")
        .into_iter()
        .find(|e| e["payload"]["request_id"] == rid.as_str())
        .unwrap_or_else(|| panic!("{path}: no card in {events:?}"));
    assert_eq!(
        card["payload"]["api"],
        json!({"method": method, "path": path})
    );
    let r = answer(hub, a, &rid, "deny").await;
    assert_eq!(r["result"], json!({"denied": true}), "{path}: {r}");
}

/// A workspace of the agent's worker in the session's project, as a row.
async fn a_workspace(hub: &TestHub, a: &Agent) -> Uuid {
    let (project, owner, worker): (Uuid, Uuid, Uuid) =
        sqlx::query_as("SELECT project_id, owner_id, worker_id FROM sessions WHERE id = $1")
            .bind(a.sid.parse::<Uuid>().unwrap())
            .fetch_one(&hub.app.db)
            .await
            .unwrap();
    let ws = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO workspaces (id, project_id, owner_id, worker_id, path)
         VALUES ($1, $2, $3, $4, '/w/victim')",
    )
    .bind(ws)
    .bind(project)
    .bind(owner)
    .bind(worker)
    .execute(&hub.app.db)
    .await
    .unwrap();
    ws
}

async fn rows(hub: &TestHub, table: &str, id: &str) -> i64 {
    sqlx::query_scalar(&format!("SELECT count(*) FROM {table} WHERE id = $1"))
        .bind(id.parse::<Uuid>().unwrap())
        .fetch_one(&hub.app.db)
        .await
        .unwrap()
}

/// A session's delete asks the owner in `auto`; denied, the session stays.
#[tokio::test]
async fn deleting_a_session_asks_in_auto() {
    let hub = agent_hub().await;
    let mut a = agent(&hub).await;
    let b = hub.create_session("Victim").await;
    deny_a_delete_in_auto(&hub, &mut a, &format!("/api/sessions/{b}")).await;
    assert_eq!(rows(&hub, "sessions", &b).await, 1);
    hub.finish().await;
}

/// A project's delete asks the owner in `auto`; denied, the project stays.
#[tokio::test]
async fn deleting_a_project_asks_in_auto() {
    let hub = agent_hub().await;
    let mut a = agent(&hub).await;
    let (s, p) = hub.post("/api/projects", json!({"name": "Victim"})).await;
    assert_eq!(s, 201, "{p}");
    let id = p["id"].as_str().unwrap();
    deny_a_delete_in_auto(&hub, &mut a, &format!("/api/projects/{id}")).await;
    assert_eq!(rows(&hub, "projects", id).await, 1);
    hub.finish().await;
}

/// A workspace's delete asks the owner in `auto`, also of the record alone and with its sessions
/// archived, and with the folder removed; denied, the workspace stays.
#[tokio::test]
async fn deleting_a_workspace_asks_in_auto() {
    let hub = agent_hub().await;
    let mut a = agent(&hub).await;
    let ws = a_workspace(&hub, &a).await;
    for q in ["", "?archive_sessions=true", "?remove_folder=1"] {
        deny_a_delete_in_auto(&hub, &mut a, &format!("/api/workspaces/{ws}{q}")).await;
    }
    assert_eq!(rows(&hub, "workspaces", &ws.to_string()).await, 1);
    hub.finish().await;
}

/// A workspace key's delete asks the owner in `auto`; denied, nothing goes to the worker.
#[tokio::test]
async fn deleting_a_workspace_key_asks_in_auto() {
    let hub = agent_hub().await;
    let mut a = agent(&hub).await;
    let ws = a_workspace(&hub, &a).await;
    deny_a_delete_in_auto(
        &hub,
        &mut a,
        &format!("/api/workspaces/{ws}/keys/id_ed25519"),
    )
    .await;
    let frames = a.w.within(std::time::Duration::from_millis(300)).await;
    assert!(
        frames.iter().all(|f| f["type"] != "workspace.key_delete"),
        "{frames:?}"
    );
    hub.finish().await;
}

/// A schedule's delete asks the owner in `auto`; denied, the schedule stays.
#[tokio::test]
async fn deleting_a_schedule_asks_in_auto() {
    let hub = agent_hub().await;
    let mut a = agent(&hub).await;
    let (s, v) = hub
        .post(
            "/api/schedules",
            json!({"session_id": a.sid, "cron": "0 9 * * *", "message": "Morning report"}),
        )
        .await;
    assert_eq!(s, 201, "{v}");
    let id = v["id"].as_str().unwrap();
    deny_a_delete_in_auto(&hub, &mut a, &format!("/api/schedules/{id}")).await;
    assert_eq!(rows(&hub, "scheduled_messages", id).await, 1);
    hub.finish().await;
}

/// Unpublishing a page asks in `auto`: its public link would answer 404 for good, and publishing
/// it again gives another link.
#[tokio::test]
async fn unpublishing_asks_in_auto() {
    let hub = agent_hub().await;
    let mut a = agent(&hub).await;
    let path = format!("/api/artifacts/{}/publication", Uuid::now_v7());
    deny_in_auto(&hub, &mut a, "DELETE", &path).await;
    hub.finish().await;
}

/// Taking back a waiting message of the owner asks in `auto`: a message taken back is shown by
/// no client and delivered to nobody.
#[tokio::test]
async fn taking_back_a_waiting_message_asks_in_auto() {
    let hub = agent_hub().await;
    let mut a = agent(&hub).await;
    let b = hub.create_session("B").await;
    let path = format!("/api/sessions/{b}/inputs/{}/withdraw", Uuid::now_v7());
    deny_in_auto(&hub, &mut a, "POST", &path).await;
    hub.finish().await;
}

/// A room's agent is refused.
#[tokio::test]
async fn a_rooms_agent_is_refused() {
    let hub = agent_hub().await;
    let mut a = agent(&hub).await;
    let sid: Uuid = a.sid.parse().unwrap();
    let room = hub.create_session("Room").await;
    ack_start(&mut a.w, &room).await;
    sqlx::query("UPDATE sessions SET room_id = $2 WHERE id = $1")
        .bind(sid)
        .bind(room.parse::<Uuid>().unwrap())
        .execute(&hub.app.db)
        .await
        .unwrap();
    let (code, m) = refused(&api(&mut a, &rid(), get("/api/workers")).await);
    assert_eq!(code, "unavailable");
    assert!(m.contains("room"), "{m}");
    assert_eq!(open_api_requests(&hub).await, 0);
    hub.finish().await;
}

/// An answer over 64 KiB is cut to 64 KiB of text with `truncated` and the full size.
#[tokio::test]
async fn an_answer_over_64_kib_is_cut() {
    let hub = agent_hub().await;
    let mut a = agent(&hub).await;
    let long = "x".repeat(10_000);
    let (s, v) = hub
        .patch("/api/me", json!({"quick_messages": vec![long; 30]}))
        .await;
    assert_eq!(s, 200, "{v}");
    let f = api(&mut a, &rid(), get("/api/me")).await;
    let r = result(&f);
    assert_eq!(r["status"], 200);
    assert_eq!(r["truncated"], true, "{r}");
    assert_eq!(r["body"].as_str().unwrap().len(), 64 * 1024);
    assert!(r["bytes"].as_u64().unwrap() > 300_000, "{}", r["bytes"]);
    let small = result(&api(&mut a, &rid(), get("/api/projects")).await);
    assert!(
        small.get("truncated").is_none() && small["status"] == 200,
        "{small}"
    );
    hub.finish().await;
}

/// A remote MCP server's address is its scheme and host in what the agent reads: a key may sit in
/// its path or its query.
#[tokio::test]
async fn an_mcp_servers_url_is_its_host_to_the_agent() {
    let hub = agent_hub().await;
    let mut a = agent(&hub).await;
    let (s, v) = hub
        .post(
            "/api/mcp/servers",
            json!({"name": "keyed", "url": "http://127.0.0.1:9/s/p4th/mcp?key=s3cret#frag"}),
        )
        .await;
    assert_eq!(s, 201, "{v}");
    let (_, own) = hub.get("/api/mcp/servers").await;
    assert!(
        own.to_string().contains("s3cret") && own.to_string().contains("p4th"),
        "the owner's client reads it whole: {own}"
    );
    let r = result(&api(&mut a, &rid(), get("/api/mcp/servers")).await);
    let text = r["body"].to_string();
    assert!(
        text.contains("http://127.0.0.1:9/…") && !text.contains("s3cret") && !text.contains("p4th"),
        "{text}"
    );
    hub.finish().await;
}

/// A route that asks the caller's own worker (`fs.list_dirs`) is answered while the worker's
/// connection goes on reading frames: no wait for the hub's timeout.
#[tokio::test]
async fn a_read_that_asks_the_calling_worker_does_not_wait_for_a_timeout() {
    let hub = agent_hub().await;
    let mut a = agent(&hub).await;
    let wid = a.worker_id().to_string();
    let started = std::time::Instant::now();
    let r = result(&api(&mut a, &rid(), get(&format!("/api/workers/{wid}/dirs"))).await);
    assert!(
        started.elapsed() < std::time::Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(r["status"], 200, "{r}");
    assert!(
        r["body"]["entries"]
            .as_array()
            .is_some_and(|e| !e.is_empty()),
        "{r}"
    );
    hub.finish().await;
}

/// Only the hub's own request carries `api`: a worker's `approval.request` loses it before it is
/// stored, so the client cannot show it as the hub's card.
#[tokio::test]
async fn a_workers_approval_request_loses_its_api() {
    let hub = agent_hub().await;
    let mut a = agent(&hub).await;
    let id = a
        .w
        .send(
            "event",
            json!({"event": agent_event(
                &a.sid,
                "approval.request",
                json!({"request_id": "w1", "tool": "hqc_api", "description": "DELETE /api/sessions/x",
                       "options": [{"id": "allow", "label": "Run", "canonical": "once"},
                                   {"id": "deny", "label": "Deny", "canonical": "deny"}],
                       "expires_at": "2099-01-01T00:00:00Z",
                       "api": {"method": "DELETE", "path": "/api/sessions/x"}}),
            )}),
        )
        .await;
    loop {
        let f = a.w.recv().await;
        if f["type"] == "ack" && f["id"] == id.as_str() {
            assert!(f["payload"]["seq"].is_number(), "{f}");
            break;
        }
    }
    let events = hub.events(&a.sid).await;
    let req = of_type(&events, "approval.request");
    assert_eq!(req.len(), 1, "{events:?}");
    assert!(req[0]["payload"].get("api").is_none(), "{}", req[0]);
    hub.finish().await;
}

/// A change cut off by a hub restart is not made again: its call answers with an error that says
/// so; one that ran before the stop answers as a repeat.
#[tokio::test]
async fn a_change_cut_off_by_a_restart_is_not_made_again() {
    let hub = agent_hub().await;
    let mut a = agent(&hub).await;
    set_mode(&hub, &a.sid, "allow_all").await;
    let b = hub.create_session("Other").await;
    let rid = rid();
    let call = post(&format!("/api/sessions/{b}/archive"), json!({}));
    let stored = json!({"request_id": rid, "tool": "hqc_api", "description": "x",
                        "api": {"method": "POST", "path": format!("/api/sessions/{b}/archive")}});
    // Run at once, the process stopped before it stored a result.
    hqc_hub::db::open_request_allowed(
        &hub.app.db,
        "api",
        a.sid.parse().unwrap(),
        &rid,
        &stored,
        None,
        PermissionMode::AllowAll,
    )
    .await
    .unwrap();
    hqc_hub::agent_api::left_on_start(&hub.app).await;
    let f = api(&mut a, &rid, call).await;
    let (code, m) = refused(&f);
    assert_eq!(code, "unavailable");
    assert!(m.contains("restarted"), "{m}");
    assert!(!archived(&hub, &b).await, "not made again");
    hub.finish().await;
}
