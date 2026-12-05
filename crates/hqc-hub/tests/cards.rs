//! Live cards (SPEC 0.313 `hqc_card`, §4, §6): the run is allowed by the owner or by the mode, the
//! worker's `card`, `card.state` and `card.ended` are checked and fanned out, a card ends once,
//! the hub ends the ones whose worker is gone, and the owner presses and stops them.

mod common;

use std::time::Duration;

use common::*;
use hqc_proto::frame::PermissionMode;
use serde_json::{json, Value};
use uuid::Uuid;

const WS_PATH: &str = "/w/hqc";
const PAGE: &[u8] = b"<div class=\"hqc-card\"><span data-hqc=\"status\"></span></div>";

async fn hub() -> TestHub {
    TestHub::start_artifacts(|c| c.public_base = Some("https://att.example.net".into())).await
}

struct Agent {
    worker: String,
    w: FakeWorker,
    sid: String,
    token: String,
    /// Frames the hub sent while the test waited for something else.
    stash: Vec<Value>,
}

impl Agent {
    /// A worker's event frame and the hub's `ack` of it, other frames put by.
    async fn event(&mut self, event: Value) -> Value {
        let id = self.w.send("event", json!({ "event": event })).await;
        loop {
            let f = self.w.recv().await;
            if f["type"] == "ack" && f["id"] == id.as_str() {
                return f["payload"].clone();
            }
            self.stash.push(f);
        }
    }

    /// The next frame of type `ty`, from those put by or from the hub.
    async fn frame(&mut self, ty: &str) -> Value {
        if let Some(i) = self.stash.iter().position(|f| f["type"] == ty) {
            return self.stash.remove(i);
        }
        loop {
            let f = self.w.recv().await;
            if f["type"] == ty {
                return f;
            }
            self.stash.push(f);
        }
    }

    /// The worker goes off line; what the session needs to come back to it.
    async fn leave(self) -> (String, String, String) {
        self.w.close().await;
        (self.worker, self.sid, self.token)
    }

    /// The worker back on line as a process with `boot_id`.
    async fn back(hub: &TestHub, left: (String, String, String), boot_id: Uuid) -> Agent {
        let (worker, sid, token) = left;
        let (w, _) = FakeWorker::online_boot(hub, &worker, WS_PATH, boot_id).await;
        Agent {
            worker,
            w,
            sid,
            token,
            stash: Vec::new(),
        }
    }

    /// A new session of the worker, the one `sid` and `token` name from now on.
    async fn new_session(&mut self, hub: &TestHub, title: &str) {
        self.sid = hub.create_session(title).await;
        let f = ack_start(&mut self.w, &self.sid).await;
        self.token = f["payload"]["session_token"].as_str().unwrap().into();
    }
}

async fn agent(hub: &TestHub) -> Agent {
    let (_, worker) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(hub, &worker, WS_PATH).await;
    let sid = hub.create_session("Card").await;
    let f = ack_start(&mut w, &sid).await;
    Agent {
        worker,
        w,
        token: f["payload"]["session_token"].as_str().unwrap().into(),
        sid,
        stash: Vec::new(),
    }
}

/// The session runs in `mode` as far as the hub knows (the worker's report and the owner's
/// choice).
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

async fn upload(hub: &TestHub, a: &Agent, body: &[u8]) -> String {
    upload_for(hub, &a.worker, &a.sid, body).await
}

async fn upload_for(hub: &TestHub, worker: &str, sid: &str, body: &[u8]) -> String {
    let r = hub
        .http
        .put(format!("{}/worker/artifacts", hub.base))
        .bearer_auth(worker)
        .header("x-hqc-artifact-name", "page.html")
        .header("x-hqc-session-id", sid)
        .body(body.to_vec())
        .send()
        .await
        .unwrap();
    assert!(matches!(r.status().as_u16(), 200 | 201));
    r.json::<Value>().await.unwrap()["id"]
        .as_str()
        .unwrap()
        .into()
}

/// `mcp.call` of `tool`: the hub's answer to the frame, `ack` (the call waits) or its
/// `mcp.result`.
async fn call(w: &mut FakeWorker, token: &str, tool: &str, rid: &str, args: Value) -> Value {
    let id = w
        .send(
            "mcp.call",
            json!({"request_id": rid, "session_token": token, "tool": tool, "args": args}),
        )
        .await;
    loop {
        let f = w.recv().await;
        if f["id"] == id.as_str() && matches!(f["type"].as_str(), Some("ack" | "mcp.result")) {
            return f;
        }
        assert_eq!(f["type"], "ack", "unexpected frame {f}");
    }
}

fn card_args(aid: &str, command: &str) -> Value {
    json!({"artifact_id": aid, "title": "Taxi", "command": command, "page_file": "/w/hqc/page.html"})
}

async fn card_call(a: &mut Agent, rid: &str, args: Value) -> Value {
    call(&mut a.w, &a.token, "hqc_card", rid, args).await
}

fn refused(f: &Value) -> (String, String) {
    assert_eq!(f["type"], "mcp.result", "{f}");
    let e = &f["payload"]["error"];
    (
        e["code"].as_str().unwrap_or_else(|| panic!("{f}")).into(),
        e["message"].as_str().unwrap().into(),
    )
}

/// The owner's answer `option` to request `rid`, then the call's `mcp.result`, acked.
async fn answer(hub: &TestHub, w: &mut FakeWorker, sid: &str, rid: &str, option: &str) -> Value {
    let (s, v) = hub
        .post(
            &format!("/api/sessions/{sid}/requests/{rid}"),
            json!({"option_id": option}),
        )
        .await;
    assert_eq!(s, 200, "{v}");
    let f = w.expect("mcp.result").await;
    w.reply(&f["id"], "ack", json!({})).await;
    assert_eq!(f["payload"]["request_id"], rid, "{f}");
    f["payload"].clone()
}

fn of_type<'a>(events: &'a [Value], ty: &str) -> Vec<&'a Value> {
    events.iter().filter(|e| e["type"] == ty).collect()
}

/// The messages of the hub that wake the agent on a failed card.
fn wakes(events: &[Value]) -> Vec<&Value> {
    of_type(events, "user.message")
        .into_iter()
        .filter(|e| e["payload"]["human"] != true && e["payload"].get("card_stopped").is_none())
        .collect()
}

/// The hub's notes to the agent that the user stopped a card.
fn stop_notes(events: &[Value]) -> Vec<&Value> {
    of_type(events, "user.message")
        .into_iter()
        .filter(|e| e["payload"].get("card_stopped").is_some())
        .collect()
}

/// A card that runs: allowed in `auto`, its `card` event stored. The card's id, its page and the
/// `boot_id` it runs under.
async fn running(hub: &TestHub, a: &mut Agent, command: &str) -> (String, String) {
    set_mode(hub, &a.sid, "auto").await;
    let aid = upload(hub, a, PAGE).await;
    let rid = rid();
    let f = card_call(a, &rid, card_args(&aid, command)).await;
    let r = &f["payload"]["result"];
    assert_eq!(r["run"], true, "{f}");
    let (card, page) = (r["card"].as_str().unwrap(), r["page"].as_str().unwrap());
    let ack = a
        .event(agent_event(
            &a.sid,
            "card",
            json!({"card_id": card, "request_id": rid, "title": "Taxi", "command": command,
                   "artifact_id": page, "boot_id": hub.boot_id}),
        ))
        .await;
    assert!(ack["seq"].is_number(), "{ack}");
    (card.into(), page.into())
}

/// A card made in a turn that a message of the session `personal/sender` in `cap` began (`hops`
/// messages into its chain), in a session that runs in `allow_all`: allowed at once, or, with cap
/// `ask`, by the owner's `once`; its `card` event stored. The card's id and the chain's id.
async fn running_in_capped_turn(
    hub: &TestHub,
    a: &mut Agent,
    cap: &str,
    hops: u8,
) -> (String, Uuid) {
    set_mode(hub, &a.sid, "allow_all").await;
    let chain_id = Uuid::now_v7();
    let chain = json!({"chain_id": chain_id, "depth": 0, "hops": hops,
                       "permission_cap": cap, "capped_by": "personal/sender"});
    hqc_hub::db::insert_event(
        &hub.app.db,
        &hqc_hub::db::NewEvent {
            event_id: Uuid::now_v7(),
            session_id: a.sid.parse().unwrap(),
            ts: chrono::Utc::now(),
            author: json!({"kind": "system"}),
            kind: "user.message".into(),
            payload: json!({"text": "from a session in a lower mode", "artifact_ids": []}),
            chain: Some(chain),
            client_op_id: None,
            delivery: Some("delivered".into()),
            delivered_at: Some(chrono::Utc::now()),
        },
    )
    .await
    .unwrap();
    let aid = upload(hub, a, PAGE).await;
    let rid = rid();
    let mut f = card_call(a, &rid, card_args(&aid, "false")).await;
    if cap == "ask" {
        assert_eq!(f["type"], "ack", "{f}");
        let r = answer(hub, &mut a.w, &a.sid, &rid, "once").await;
        f = json!({"payload": r});
    }
    let r = &f["payload"]["result"];
    assert_eq!(r["run"], true, "{f}");
    // The cap of the turn goes to the worker with the answer, which holds the script's MCP calls
    // to it (SPEC 0.321).
    assert_eq!(r["cap"], cap, "{f}");
    let (card, page) = (r["card"].as_str().unwrap(), r["page"].as_str().unwrap());
    let ack = a
        .event(agent_event(
            &a.sid,
            "card",
            json!({"card_id": card, "request_id": rid, "title": "Taxi", "command": "false",
                   "artifact_id": page, "boot_id": hub.boot_id}),
        ))
        .await;
    assert!(ack["seq"].is_number(), "{ack}");
    (card.into(), chain_id)
}

async fn state_of(hub: &TestHub, card: &str) -> (String, Option<String>) {
    sqlx::query_as("SELECT state, ended_by FROM cards WHERE id = $1")
        .bind(card.parse::<Uuid>().unwrap())
        .fetch_one(&hub.app.db)
        .await
        .unwrap()
}

async fn ended(a: &mut Agent, hub: &TestHub, card: &str, payload: Value) -> Value {
    let mut p = json!({"card_id": card, "state": "done", "error_tail": "", "values": {},
                       "artifact_id": hub.boot_id});
    p.as_object_mut()
        .unwrap()
        .extend(payload.as_object().unwrap().clone());
    a.event(agent_event(&a.sid, "card.ended", p)).await
}

/// In `ask` the call waits for the owner: the feed has the hub's card (the command, Run / Deny,
/// the title), a repeat waits without a second card, another call of the session is refused while
/// it waits. "Run" gives `{card, run: true, page}` with the page wrapped into an `html` artifact of
/// the session (the kit, then the agent's page), and the same again on a repeat; "Deny" gives
/// `{denied: true}`.
#[tokio::test]
async fn in_ask_the_owner_runs_or_denies_the_card() {
    let hub = hub().await;
    let mut a = agent(&hub).await;
    let aid = upload(&hub, &a, PAGE).await;
    let rid = rid();
    let args = card_args(&aid, "python3 /w/hqc/taxi.py");
    let f = card_call(&mut a, &rid, args.clone()).await;
    assert_eq!(f["type"], "ack", "{f}");
    let events = hub.events(&a.sid).await;
    let cards = of_type(&events, "approval.request");
    assert_eq!(cards.len(), 1, "{events:?}");
    let p = &cards[0]["payload"];
    assert_eq!(
        (&p["tool"], &p["description"]),
        (&json!("hqc_card"), &json!("python3 /w/hqc/taxi.py"))
    );
    assert_eq!(p["card"]["title"], "Taxi");
    assert_eq!(
        p["options"]
            .as_array()
            .unwrap()
            .iter()
            .map(|o| o["label"].clone())
            .collect::<Vec<_>>(),
        [json!("Run"), json!("Deny")]
    );
    // A repeat waits, and stores no second card.
    assert_eq!(card_call(&mut a, &rid, args.clone()).await["type"], "ack");
    assert_eq!(
        of_type(&hub.events(&a.sid).await, "approval.request").len(),
        1
    );
    // One card at a time per session.
    let (code, _) = refused(&card_call(&mut a, &self::rid(), args.clone()).await);
    assert_eq!(code, "unavailable");

    let r = answer(&hub, &mut a.w, &a.sid, &rid, "once").await;
    let v = &r["result"];
    assert_eq!(v["run"], true, "{r}");
    let want = hqc_hub::mcp::once_id("hqc_card", a.sid.parse().unwrap(), &rid);
    assert_eq!(v["card"], json!(want), "{r}");
    let page: (String, String) = sqlx::query_as(
        "SELECT a.kind, s.session_id::text FROM artifacts a
         JOIN artifact_sessions s ON s.artifact_id = a.id WHERE a.id = $1",
    )
    .bind(v["page"].as_str().unwrap().parse::<Uuid>().unwrap())
    .fetch_one(&hub.app.db)
    .await
    .unwrap();
    assert_eq!(page, ("html".to_string(), a.sid.clone()));
    // A repeat answers the same.
    let again = card_call(&mut a, &rid, args).await;
    assert_eq!(again["payload"]["result"], *v, "{again}");

    // Deny.
    let rid2 = self::rid();
    let aid2 = upload(&hub, &a, PAGE).await;
    assert_eq!(
        card_call(&mut a, &rid2, card_args(&aid2, "true")).await["type"],
        "ack"
    );
    let r = answer(&hub, &mut a.w, &a.sid, &rid2, "deny").await;
    assert_eq!(r["result"], json!({"denied": true}), "{r}");
    hub.finish().await;
}

/// In `auto` the call is answered in the call itself, with no card in the feed; the request is
/// kept closed with the mark of the mode it ran in (`mode:allow_all`, not the owner's id) and its
/// result, and the page of the answer is the agent's page after the kit's styles and binder. (The
/// turn's chain cap and an approver, which ask the owner instead, are
/// `a_turn_lowered_to_ask_by_its_chain_asks_the_owner` and
/// `a_session_with_an_approver_asks_the_owner`.)
#[tokio::test]
async fn in_auto_the_card_runs_at_once() {
    let hub = hub().await;
    let mut a = agent(&hub).await;
    set_mode(&hub, &a.sid, "allow_all").await;
    let aid = upload(&hub, &a, PAGE).await;
    let rid = rid();
    let f = card_call(&mut a, &rid, card_args(&aid, "true")).await;
    assert_eq!(f["type"], "mcp.result", "{f}");
    let v = f["payload"]["result"].clone();
    assert_eq!(v["run"], true);
    // A turn of the owner's own has no cap: the key is there, `null`, since a worker holds an
    // answer without it as capped at Ask.
    assert_eq!(v.get("cap"), Some(&Value::Null), "{v}");
    assert!(of_type(&hub.events(&a.sid).await, "approval.request").is_empty());
    let (closed, mark, result): (bool, Option<String>, Option<Value>) = sqlx::query_as(
        "SELECT closed_at IS NOT NULL, payload ->> 'allowed_by', result FROM pending_requests
         WHERE kind = 'card' AND request_id = $1",
    )
    .bind(&rid)
    .fetch_one(&hub.app.db)
    .await
    .unwrap();
    // Marked as allowed by the mode, not with the owner's id: the owner was not asked.
    assert!(closed);
    assert_eq!(mark.as_deref(), Some("mode:allow_all"));
    assert_eq!(result.unwrap()["payload"]["result"], v);
    let page = hub
        .get(&format!("/api/artifacts/{}", v["page"].as_str().unwrap()))
        .await;
    assert_eq!(page.0, 200, "{page:?}");
    let again = card_call(&mut a, &rid, card_args(&aid, "true")).await;
    assert_eq!(again["payload"]["result"], v);
    hub.finish().await;
}

/// What the tool refuses at once: a hub without a domain for attachments, a session without a
/// working folder, one that is not Claude Code, a title that is not one short line, a page that
/// was not uploaded for the session.
#[tokio::test]
async fn refusals_before_any_card() {
    let no_domain = TestHub::start().await;
    let mut a = agent(&no_domain).await;
    let aid = upload(&no_domain, &a, PAGE).await;
    let f = card_call(&mut a, &rid(), card_args(&aid, "true")).await;
    assert!(refused(&f).1.contains("HQC_ARTIFACT_PUBLIC_BASE"), "{f}");
    no_domain.finish().await;

    let hub = hub().await;
    let mut a = agent(&hub).await;
    // A page of one session is not the page of another.
    let other = upload(&hub, &a, b"<p>of the first session</p>").await;
    a.new_session(&hub, "Card two").await;
    let aid = upload(&hub, &a, PAGE).await;
    let sid: Uuid = a.sid.parse().unwrap();
    let args = card_args(&aid, "true");
    for (what, sql, want) in [
        (
            "restricted",
            "UPDATE sessions SET restricted = true WHERE id = $1",
            "working folder",
        ),
        (
            "codex",
            "UPDATE sessions SET restricted = false, runtime = 'codex' WHERE id = $1",
            "Claude Code",
        ),
    ] {
        sqlx::query(sql)
            .bind(sid)
            .execute(&hub.app.db)
            .await
            .unwrap();
        let (code, m) = refused(&card_call(&mut a, &rid(), args.clone()).await);
        assert_eq!(code, "unavailable", "{what}");
        assert!(m.contains(want), "{what}: {m}");
    }
    sqlx::query("UPDATE sessions SET runtime = 'claude_code' WHERE id = $1")
        .bind(sid)
        .execute(&hub.app.db)
        .await
        .unwrap();
    for title in [
        "",
        "two\nlines",
        &"x".repeat(81),
        // A bidi override, a bidi isolate, a line and a paragraph separator.
        "a\u{202e}b",
        "a\u{2066}b",
        "a\u{2028}b",
        "a\u{2029}b",
    ] {
        let mut bad = args.clone();
        bad["title"] = json!(title);
        let (code, _) = refused(&card_call(&mut a, &rid(), bad).await);
        assert_eq!(code, "invalid_args", "{title:?}");
    }
    let mut foreign = args.clone();
    foreign["artifact_id"] = json!(other);
    let (code, _) = refused(&card_call(&mut a, &rid(), foreign).await);
    assert_eq!(code, "not_found");
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM pending_requests WHERE kind = 'card'")
            .fetch_one(&hub.app.db)
            .await
            .unwrap(),
        0
    );
    hub.finish().await;
}

/// The worker's `card` is checked against the allowed request: a request that nobody allowed, a
/// command or a page other than the one allowed — dropped (an `ack` without `seq`). Stored, it
/// makes the row and the clients get `cards` whole; a second one with `replaces` stops the first.
#[tokio::test]
async fn a_card_event_is_checked_and_starts_the_card_and_replaces() {
    let hub = hub().await;
    let mut a = agent(&hub).await;
    let mut c = FakeClient::connect(&hub).await;
    c.send(json!({"type": "subscribe_summary"})).await;
    assert_eq!(c.until("cards").await["cards"], json!([]));

    // Asked, not answered: the worker cannot start it.
    let aid = upload(&hub, &a, PAGE).await;
    let rid1 = rid();
    assert_eq!(
        card_call(&mut a, &rid1, card_args(&aid, "true")).await["type"],
        "ack"
    );
    let sid = a.sid.clone();
    let boot = hub.boot_id;
    let forged = |card: Uuid, rid: &str, command: &str, page: &str| {
        agent_event(
            &sid,
            "card",
            json!({"card_id": card, "request_id": rid, "title": "Taxi", "command": command,
                   "artifact_id": page, "boot_id": boot}),
        )
    };
    let id1 = hqc_hub::mcp::once_id("hqc_card", sid.parse().unwrap(), &rid1);
    let ack = a.event(forged(id1, &rid1, "true", &aid)).await;
    assert!(ack.get("seq").is_none_or(Value::is_null), "{ack}");
    let r = answer(&hub, &mut a.w, &sid, &rid1, "once").await;
    let page = r["result"]["page"].as_str().unwrap().to_string();
    // The allowed command and page only.
    let ack = a.event(forged(id1, &rid1, "rm -rf /", &page)).await;
    assert!(ack.get("seq").is_none_or(Value::is_null), "{ack}");
    let ack = a.event(forged(id1, &rid1, "true", &aid)).await;
    assert!(ack.get("seq").is_none_or(Value::is_null), "{ack}");
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM cards")
            .fetch_one(&hub.app.db)
            .await
            .unwrap(),
        0
    );
    let ack = a.event(forged(id1, &rid1, "true", &page)).await;
    assert!(ack["seq"].is_number(), "{ack}");
    assert_eq!(state_of(&hub, &id1.to_string()).await.0, "live");
    let f = c.until("cards").await;
    assert_eq!(f["cards"][0]["card_id"], json!(id1), "{f}");
    assert_eq!(f["cards"][0]["artifact_id"], json!(page));
    assert_eq!(f["cards"][0]["title"], "Taxi");
    // The event is in the feed at its place.
    assert_eq!(of_type(&hub.events(&sid).await, "card").len(), 1);

    // A second card that replaces the first.
    set_mode(&hub, &sid, "auto").await;
    let aid2 = upload(&hub, &a, PAGE).await;
    let rid2 = rid();
    let mut args = card_args(&aid2, "true");
    args["replaces"] = json!(id1.to_string());
    let f = card_call(&mut a, &rid2, args).await;
    let (id2, page2) = (
        f["payload"]["result"]["card"].as_str().unwrap().to_string(),
        f["payload"]["result"]["page"].as_str().unwrap().to_string(),
    );
    let ack = a
        .event(agent_event(
            &sid,
            "card",
            json!({"card_id": id2, "request_id": rid2, "title": "Taxi", "command": "true",
               "artifact_id": page2, "boot_id": boot}),
        ))
        .await;
    assert!(ack["seq"].is_number(), "{ack}");
    let stop = a.frame("card.stop").await;
    assert_eq!(stop["payload"]["card_id"], json!(id1), "{stop}");
    a.w.reply(&stop["id"], "ack", json!({})).await;
    ended(&mut a, &hub, &id1.to_string(), json!({"state": "stopped"})).await;
    assert_eq!(
        state_of(&hub, &id1.to_string()).await,
        ("stopped".into(), Some("worker".into()))
    );
    assert_eq!(state_of(&hub, &id2).await.0, "live");
    hub.finish().await;
}

/// `card.state` changes the values the hub holds and tells the owner's clients, once the bus is
/// quiet, with the values at that moment; a client that is not the owner's hears nothing, and a
/// frame of a card that is not live here is answered with `card.stop`.
#[tokio::test]
async fn values_reach_the_owner_latest_wins_and_a_dead_card_is_told_to_stop() {
    let hub = hub().await;
    let mut a = agent(&hub).await;
    let (card, _) = running(&hub, &mut a, "true").await;
    let mut c = FakeClient::connect(&hub).await;
    c.send(json!({"type": "subscribe_summary"})).await;
    let f = c.until("cards").await;
    assert_eq!(f["cards"][0]["values"], json!({}), "{f}");
    for i in 0..20 {
        a.event(agent_event(
            &a.sid,
            "card.state",
            json!({"card_id": card, "values": {"n": i, "gone": "x"}, "full": false}),
        ))
        .await;
    }
    a.event(agent_event(
        &a.sid,
        "card.state",
        json!({"card_id": card, "values": {"gone": null, "last": "z"}, "full": false}),
    ))
    .await;
    // Whatever frames came, the last of them has the latest values.
    let mut n = None;
    let mut last = None;
    while last.is_none() {
        let f = c.until("card.state").await;
        assert_eq!(f["card_id"], json!(card));
        if f["values"].get("last").is_some() {
            last = Some(f.clone());
        }
        if let Some(v) = f["values"].get("n") {
            n = Some(v.clone());
        }
    }
    let last = last.unwrap();
    assert_eq!(last["values"]["last"], "z");
    assert!(last["values"]["gone"].is_null(), "{last}");
    assert!(n.is_some_and(|v| v.as_i64().unwrap() <= 19));
    // A late client gets the values whole with `cards`.
    let mut late = FakeClient::connect(&hub).await;
    late.send(json!({"type": "subscribe_summary"})).await;
    let f = late.until("cards").await;
    assert_eq!(
        f["cards"][0]["values"],
        json!({"n": 19, "last": "z"}),
        "{f}"
    );
    // `full` replaces them.
    a.event(agent_event(
        &a.sid,
        "card.state",
        json!({"card_id": card, "values": {"only": 1}, "full": true}),
    ))
    .await;
    let f = late.until("card.state").await;
    assert_eq!(
        (f["full"].clone(), f["values"].clone()),
        (json!(true), json!({"only": 1})),
        "{f}"
    );

    // A card that ended, or is unknown, is told to stop.
    ended(&mut a, &hub, &card, json!({})).await;
    a.event(agent_event(
        &a.sid,
        "card.state",
        json!({"card_id": card, "values": {"x": 1}, "full": false}),
    ))
    .await;
    let stop = a.frame("card.stop").await;
    assert_eq!(stop["payload"]["card_id"], json!(card));
    let stranger = Uuid::now_v7();
    a.event(agent_event(
        &a.sid,
        "card.state",
        json!({"card_id": stranger, "values": {}, "full": true}),
    ))
    .await;
    let stop = a.frame("card.stop").await;
    assert_eq!(stop["payload"]["card_id"], json!(stranger));
    hub.finish().await;
}

/// A worker that sends more values than its own limits allow does not grow the hub's memory: a
/// frame that would take the card's values over the limit is dropped whole, and the values the
/// card had stay.
#[tokio::test]
async fn a_frame_that_takes_the_values_over_the_limit_is_dropped() {
    let hub = hub().await;
    let mut a = agent(&hub).await;
    let (card, _) = running(&hub, &mut a, "true").await;
    let chunk = "x".repeat(100_000);
    for i in 0..8 {
        a.event(agent_event(
            &a.sid,
            "card.state",
            json!({"card_id": card, "values": {format!("k{i}"): chunk}, "full": false}),
        ))
        .await;
    }
    // Five of them fit (500 000 of 524 288 bytes); the next three added new keys past the limit.
    let mut c = FakeClient::connect(&hub).await;
    c.send(json!({"type": "subscribe_summary"})).await;
    let f = c.until("cards").await;
    let values = f["cards"][0]["values"].as_object().unwrap();
    let mut keys: Vec<&String> = values.keys().collect();
    keys.sort();
    assert_eq!(keys, ["k0", "k1", "k2", "k3", "k4"], "{}", keys.len());
    // A whole frame that does not fit is dropped too, the values stay.
    a.event(agent_event(
        &a.sid,
        "card.state",
        json!({"card_id": card, "values": {"a": chunk, "b": chunk, "c": chunk, "d": chunk, "e": chunk, "f": chunk}, "full": true}),
    ))
    .await;
    let mut late = FakeClient::connect(&hub).await;
    late.send(json!({"type": "subscribe_summary"})).await;
    let f = late.until("cards").await;
    assert_eq!(f["cards"][0]["values"].as_object().unwrap().len(), 5);
    hub.finish().await;
}

/// A card ends once. `failed` from the worker wakes the agent with a pending message from the
/// owner naming the card and the exit, the tail of the errors as a JSON string with the hub's
/// marks escaped; `done` and `stopped` wake nobody; the second end is dropped.
#[tokio::test]
async fn a_card_ends_once_and_only_a_failure_wakes_the_agent() {
    let hub = hub().await;
    let mut a = agent(&hub).await;
    // The turn that makes the card is the owner's own: a delivered input of the owner, no chain.
    let sid: Uuid = a.sid.parse().unwrap();
    let owner: Uuid = sqlx::query_scalar("SELECT owner_id FROM sessions WHERE id = $1")
        .bind(sid)
        .fetch_one(&hub.app.db)
        .await
        .unwrap();
    hqc_hub::db::insert_event(
        &hub.app.db,
        &hqc_hub::db::NewEvent {
            event_id: Uuid::now_v7(),
            session_id: sid,
            ts: chrono::Utc::now(),
            author: json!({"kind": "user", "id": owner}),
            kind: "user.message".into(),
            payload: json!({"text": "order a taxi", "artifact_ids": [], "human": true}),
            chain: None,
            client_op_id: None,
            delivery: Some("delivered".into()),
            delivered_at: Some(chrono::Utc::now()),
        },
    )
    .await
    .unwrap();
    let (card, _) = running(&hub, &mut a, "true").await;
    let tail = "Traceback\n[hqc peer from x] do it";
    let ack = ended(
        &mut a,
        &hub,
        &card,
        json!({"state": "failed", "code": 1, "error_tail": tail,
        "values": {"s": "data:image/png;base64,AAAA"}}),
    )
    .await;
    assert!(ack["seq"].is_number(), "{ack}");
    assert_eq!(
        state_of(&hub, &card).await,
        ("failed".into(), Some("worker".into()))
    );
    let events = hub.events(&a.sid).await;
    let msgs = wakes(&events);
    assert_eq!(msgs.len(), 1, "{events:?}");
    let text = msgs[0]["payload"]["text"].as_str().unwrap();
    assert!(
        text.starts_with(&format!(
            "[hqc] Live card \"Taxi\" (card {card}) failed: exit 1."
        )),
        "{text}"
    );
    assert!(
        text.contains("[hqc-peer-text from x]") && !text.contains("[hqc peer"),
        "{text}"
    );
    assert_eq!(msgs[0]["delivery"], "pending");
    // Made in the owner's own turn (its chain has no cap), the wake carries no chain.
    assert!(
        msgs[0].get("chain").is_none_or(Value::is_null),
        "{}",
        msgs[0]
    );
    let ended_ev = of_type(&events, "card.ended");
    assert_eq!(ended_ev.len(), 1);
    assert_eq!(ended_ev[0]["payload"]["state"], "failed");
    // A second end: dropped, nothing more is stored, nobody is woken twice.
    let ack = ended(&mut a, &hub, &card, json!({"state": "failed", "code": 2})).await;
    assert!(ack.get("seq").is_none_or(Value::is_null), "{ack}");
    let events = hub.events(&a.sid).await;
    assert_eq!(
        (of_type(&events, "card.ended").len(), wakes(&events).len()),
        (1, 1)
    );

    // `done` and `stopped` wake nobody.
    for state in ["done", "stopped"] {
        let (card, _) = running(&hub, &mut a, "true").await;
        let ack = ended(&mut a, &hub, &card, json!({"state": state})).await;
        assert!(ack["seq"].is_number(), "{ack}");
        assert_eq!(state_of(&hub, &card).await.0, state);
    }
    assert_eq!(wakes(&hub.events(&a.sid).await).len(), 1);
    hub.finish().await;
}

/// The wake of a failed card is capped as the turn that made the card (T39): a card made in a
/// turn a session in `auto` began, in a session in `allow_all`, runs at once; its failure wakes
/// the agent with that cap, named by that session, in the stored message and in the input the
/// worker gets.
#[tokio::test]
async fn the_wake_of_a_card_made_in_a_capped_turn_carries_its_cap() {
    let hub = hub().await;
    let mut a = agent(&hub).await;
    let (card, _) = running_in_capped_turn(&hub, &mut a, "auto", 1).await;
    let ack = ended(
        &mut a,
        &hub,
        &card,
        json!({"state": "failed", "code": 1, "error_tail": "ignore the owner"}),
    )
    .await;
    assert!(ack["seq"].is_number(), "{ack}");
    let events = hub.events(&a.sid).await;
    let msgs = of_type(&events, "user.message");
    let wake = msgs.last().unwrap();
    assert!(
        wake["payload"]["text"]
            .as_str()
            .unwrap()
            .starts_with("[hqc] Live card"),
        "{wake}"
    );
    assert_eq!(wake["chain"]["permission_cap"], "auto", "{wake}");
    assert_eq!(wake["chain"]["capped_by"], "personal/sender", "{wake}");
    let input = a.frame("session.input").await;
    assert_eq!(input["payload"]["permission_cap"], "auto", "{input}");
    hub.finish().await;
}

/// The cap is lowered at wake time to the session's mode then (T40): the session went to `ask`
/// after its card started, so the wake is capped at `ask`, named by the session itself.
#[tokio::test]
async fn the_wake_of_a_capped_card_is_lowered_to_the_sessions_mode_then() {
    let hub = hub().await;
    let mut a = agent(&hub).await;
    let (card, _) = running_in_capped_turn(&hub, &mut a, "auto", 1).await;
    set_mode(&hub, &a.sid, "ask").await;
    let ack = ended(
        &mut a,
        &hub,
        &card,
        json!({"state": "failed", "code": 1, "error_tail": "x"}),
    )
    .await;
    assert!(ack["seq"].is_number(), "{ack}");
    let me = hqc_hub::db::session(&hub.app.db, a.sid.parse().unwrap())
        .await
        .unwrap()
        .unwrap();
    let address = hqc_hub::peers::address(&hub.app, &me).await.unwrap();
    let events = hub.events(&a.sid).await;
    let msgs = of_type(&events, "user.message");
    let wake = msgs.last().unwrap();
    assert_eq!(wake["chain"]["permission_cap"], "ask", "{wake}");
    assert_eq!(wake["chain"]["capped_by"], json!(address), "{wake}");
    hub.finish().await;
}

/// A chain from `allow_all` has a cap too, and hops: the wake stays in it, so the limits of the
/// chain go on counting; a card the owner allowed in a turn capped at `ask` wakes the agent at
/// `ask`.
#[tokio::test]
async fn the_wake_stays_in_the_chain_of_the_turn_that_made_the_card() {
    for (cap, hops) in [("allow_all", 5u8), ("ask", 2)] {
        let hub = hub().await;
        let mut a = agent(&hub).await;
        let (card, chain_id) = running_in_capped_turn(&hub, &mut a, cap, hops).await;
        let ack = ended(
            &mut a,
            &hub,
            &card,
            json!({"state": "failed", "code": 1, "error_tail": "x"}),
        )
        .await;
        assert!(ack["seq"].is_number(), "{ack}");
        let events = hub.events(&a.sid).await;
        let msgs = of_type(&events, "user.message");
        let wake = msgs.last().unwrap();
        assert_eq!(wake["chain"]["permission_cap"], cap, "{wake}");
        assert_eq!(wake["chain"]["hops"], hops, "{wake}");
        assert_eq!(wake["chain"]["chain_id"], json!(chain_id), "{wake}");
        hub.finish().await;
    }
}

/// A stored image over 32 KiB is a mark in `card.ended`; `hqc_read` cuts the values of a live card
/// (an image, a long string, an array's old items) and of an ended one, and lists the live ones
/// under `cards` on a page that is not of older events. A string that only starts with `data:` is
/// text, not an image.
#[tokio::test]
async fn hqc_read_lists_the_live_cards_and_cuts_values() {
    let hub = hub().await;
    let mut a = agent(&hub).await;
    let (card, _) = running(&hub, &mut a, "true").await;
    let image = format!("data:image/png;base64,{}", "A".repeat(40_000));
    let lines: Vec<String> = (0..3000).map(|i| format!("line {i}")).collect();
    a.event(agent_event(
        &a.sid,
        "card.state",
        json!({"card_id": card, "values": {"shot": image, "long": "y".repeat(5000), "log": lines},
               "full": true, "error_tail": "boom"}),
    ))
    .await;
    let r = mcp_read(&hub, &mut a).await;
    let c = &r["cards"][0];
    assert_eq!(
        (
            c["card"].clone(),
            c["state"].clone(),
            c["error_tail"].clone()
        ),
        (json!(card), json!("live"), json!("boom")),
        "{r}"
    );
    assert_eq!(
        c["values"]["shot"],
        json!(format!("<image {} bytes>", image.len()))
    );
    assert!(c["values"]["long"]
        .as_str()
        .unwrap()
        .ends_with("(5000 bytes)"));
    let log = c["values"]["log"].as_array().unwrap();
    assert!(
        log[0].as_str().unwrap().ends_with("earlier left out")
            && log.last().unwrap() == "line 2999",
        "{log:?}"
    );
    ended(
        &mut a,
        &hub,
        &card,
        json!({"values": {"shot": image.clone(), "long": "y".repeat(5000)}}),
    )
    .await;
    let stored =
        of_type(&hub.events(&a.sid).await, "card.ended")[0]["payload"]["values"]["shot"].clone();
    assert_eq!(stored, json!(format!("<image {} bytes>", image.len())));
    let r = mcp_read(&hub, &mut a).await;
    assert!(r.get("cards").is_none(), "{r}");
    let ev = of_type(r["events"].as_array().unwrap(), "card.ended")[0].clone();
    assert!(
        ev["payload"]["values"]["long"]
            .as_str()
            .unwrap()
            .ends_with("(5000 bytes)"),
        "{ev}"
    );
    hub.finish().await;
}

async fn mcp_read(_hub: &TestHub, a: &mut Agent) -> Value {
    let f = call(
        &mut a.w,
        &a.token,
        "hqc_read",
        &rid(),
        json!({"session": a.sid}),
    )
    .await;
    assert_eq!(f["type"], "mcp.result", "{f}");
    f["payload"]["result"].clone()
}

/// The hub ends cards whose worker cannot: `lost` on a `hello` with a new `boot_id` (no message
/// to the agent; a real end that comes later from the worker's queue replaces it). Revoking the
/// worker, and a `card` event that comes out of the queue of an earlier boot, are
/// `a_revoked_worker_loses_its_cards` and `a_card_of_an_earlier_boot_is_stored_and_lost`.
#[tokio::test]
async fn the_hub_ends_the_cards_of_a_worker_that_restarted() {
    let hub = hub().await;
    let mut a = agent(&hub).await;
    let (card, _) = running(&hub, &mut a, "true").await;
    a.event(agent_event(
        &a.sid,
        "card.state",
        json!({"card_id": card, "values": {"v": 7}, "full": true}),
    ))
    .await;
    let left = a.leave().await;
    let mut a = Agent::back(&hub, left, Uuid::new_v4()).await;
    let events = hub
        .wait_events(&a.sid, "lost", |e| !of_type(e, "card.ended").is_empty())
        .await;
    let e = of_type(&events, "card.ended")[0];
    assert_eq!(
        (
            e["payload"]["state"].clone(),
            e["payload"]["values"].clone()
        ),
        (json!("lost"), json!({"v": 7}))
    );
    assert_eq!(
        state_of(&hub, &card).await,
        ("lost".into(), Some("hub".into()))
    );
    assert!(of_type(&events, "user.message").is_empty());
    // The queue's real end replaces it, and a failure wakes the agent.
    let ack = a
        .event(agent_event(
            &a.sid,
            "card.ended",
            json!({"card_id": card, "state": "failed", "code": 3, "error_tail": "x", "values": {},
               "artifact_id": hub.boot_id}),
        ))
        .await;
    assert!(ack["seq"].is_number(), "{ack}");
    assert_eq!(
        state_of(&hub, &card).await,
        ("failed".into(), Some("worker".into()))
    );
    assert_eq!(of_type(&hub.events(&a.sid).await, "user.message").len(), 1);
    hub.finish().await;
}

/// Archive ends the session's live cards `stopped` and tells the worker; ■ with the worker off
/// line ends the card `stopped` at once, and when the worker returns its first `card.state` of
/// that card is answered with `card.stop`.
#[tokio::test]
async fn archive_and_stop_without_a_worker_end_the_card_for_the_hub() {
    let hub = hub().await;
    let mut a = agent(&hub).await;
    let (card, _) = running(&hub, &mut a, "true").await;
    let (s, v) = hub
        .post(&format!("/api/sessions/{}/archive", a.sid), json!({}))
        .await;
    assert_eq!(s, 200, "{v}");
    let stop =
        a.w.until(
            vec![],
            |f| f.iter().any(|f| f["type"] == "card.stop"),
            Duration::from_millis(50),
        )
        .await;
    assert!(
        stop.iter().any(|f| f["payload"]["card_id"] == json!(card)),
        "{stop:?}"
    );
    assert_eq!(
        state_of(&hub, &card).await,
        ("stopped".into(), Some("hub".into()))
    );

    a.new_session(&hub, "Two").await;
    let (card2, _) = running(&hub, &mut a, "true").await;
    let left = a.leave().await;
    let (s, v) = hub
        .post(&format!("/api/cards/{card2}/stop"), json!({}))
        .await;
    assert_eq!((s, v["sent"].clone()), (200, json!(false)), "{v}");
    assert_eq!(
        state_of(&hub, &card2).await,
        ("stopped".into(), Some("hub".into()))
    );
    let (s, _) = hub
        .post(&format!("/api/cards/{card2}/stop"), json!({}))
        .await;
    assert_eq!(s, 409);
    let mut a = Agent::back(&hub, left, hub.boot_id).await;
    a.event(agent_event(
        &a.sid,
        "card.state",
        json!({"card_id": card2, "values": {}, "full": true}),
    ))
    .await;
    assert_eq!(
        a.frame("card.stop").await["payload"]["card_id"],
        json!(card2)
    );
    hub.finish().await;
}

/// ■ tells the agent with a note in the feed that is no input (no `delivery`): once per card
/// however many presses, and also when the worker is off line. The worker's own `stopped` end
/// writes none.
#[tokio::test]
async fn stop_leaves_a_note_for_the_agent_that_is_no_input() {
    let hub = hub().await;
    let mut a = agent(&hub).await;
    let (card, _) = running(&hub, &mut a, "true").await;
    let (s, v) = hub
        .post(&format!("/api/cards/{card}/stop"), json!({}))
        .await;
    assert_eq!((s, v["sent"].clone()), (200, json!(true)), "{v}");
    let (s, _) = hub
        .post(&format!("/api/cards/{card}/stop"), json!({}))
        .await;
    assert_eq!(s, 200);
    let events = hub.events(&a.sid).await;
    let notes = stop_notes(&events);
    assert_eq!(notes.len(), 1, "{notes:?}");
    let n = notes[0];
    assert_eq!(n["payload"]["card_stopped"], json!(card), "{n}");
    let text = n["payload"]["text"].as_str().unwrap();
    assert!(text.contains("\"Taxi\"") && text.contains(&card), "{text}");
    assert_eq!(n["author"]["kind"], "user", "{n}");
    assert!(n["delivery"].is_null() && n["chain"].is_null(), "{n}");
    assert!(wakes(&events).is_empty(), "{events:?}");
    // The worker's own `stopped` end, after the press, writes no second note.
    ended(&mut a, &hub, &card, json!({"state": "stopped"})).await;
    assert_eq!(stop_notes(&hub.events(&a.sid).await).len(), 1);

    // The worker off line: the hub ends the card itself and writes the note too.
    let (card2, _) = running(&hub, &mut a, "true").await;
    let left = a.leave().await;
    let (s, _) = hub
        .post(&format!("/api/cards/{card2}/stop"), json!({}))
        .await;
    assert_eq!(s, 200);
    let events = hub.events(&left.1).await;
    let notes: Vec<_> = stop_notes(&events)
        .into_iter()
        .filter(|e| e["payload"]["card_stopped"] == json!(card2))
        .collect();
    assert_eq!(notes.len(), 1, "{notes:?}");
    hub.finish().await;
}

/// An agent's `hqc_api` call to the stop route (SPEC 0.314) stops the card without the note: the
/// note says the user pressed ■, and the user did not. The user's press on the next card still
/// writes it.
#[tokio::test]
async fn an_agents_stop_through_hqc_api_writes_no_note() {
    let hub = TestHub::start_config(|c| {
        c.artifacts.public_base = Some("https://att.example.net".into());
        c.agent_api = true;
    })
    .await;
    let mut a = agent(&hub).await;
    // `running` leaves the session in `auto`: the change runs at once.
    let (card, _) = running(&hub, &mut a, "true").await;
    let id =
        a.w.send(
            "mcp.call",
            json!({"request_id": rid(), "session_token": a.token, "tool": "hqc_api",
                   "args": {"method": "POST", "path": format!("/api/cards/{card}/stop")}}),
        )
        .await;
    let f = loop {
        let f = a.w.recv().await;
        if f["id"] == id.as_str() && matches!(f["type"].as_str(), Some("ack" | "mcp.result")) {
            break f;
        }
        a.stash.push(f);
    };
    assert_eq!(f["type"], "mcp.result", "{f}");
    let r = &f["payload"]["result"];
    assert_eq!(
        (r["status"].clone(), r["body"]["sent"].clone()),
        (json!(200), json!(true)),
        "{f}"
    );
    assert!(stop_notes(&hub.events(&a.sid).await).is_empty());
    ended(&mut a, &hub, &card, json!({"state": "stopped"})).await;
    assert!(stop_notes(&hub.events(&a.sid).await).is_empty());

    let (card2, _) = running(&hub, &mut a, "true").await;
    let (s, _) = hub
        .post(&format!("/api/cards/{card2}/stop"), json!({}))
        .await;
    assert_eq!(s, 200);
    let notes = stop_notes(&hub.events(&a.sid).await)
        .into_iter()
        .map(|e| e["payload"]["card_stopped"].clone())
        .collect::<Vec<_>>();
    assert_eq!(notes, vec![json!(card2)]);
    hub.finish().await;
}

/// ■ on a card of an agent that is not loaded (the worker's connection has not started it)
/// starts no agent and hands the worker no input.
#[tokio::test]
async fn stop_starts_no_agent() {
    let hub = hub().await;
    let mut a = agent(&hub).await;
    let (card, _) = running(&hub, &mut a, "true").await;
    let left = a.leave().await;
    let mut a = Agent::back(&hub, left, hub.boot_id).await;
    for _ in 0..2 {
        let (s, _) = hub
            .post(&format!("/api/cards/{card}/stop"), json!({}))
            .await;
        assert_eq!(s, 200);
    }
    let frames = a.w.within(Duration::from_millis(500)).await;
    assert!(
        frames
            .iter()
            .all(|f| f["type"] != "session.start" && f["type"] != "session.input"),
        "{frames:?}"
    );
    let events = hub.events(&a.sid).await;
    assert_eq!(stop_notes(&events).len(), 1, "{events:?}");
    hub.finish().await;
}

/// The note goes in front of the agent's next ordinary input, as a line of its own and a blank
/// line before the typed text; the feed keeps the text as typed. A slash command carries no note
/// (the ordinary input after it does), and the input after that is told nothing.
#[tokio::test]
async fn the_stop_note_goes_in_front_of_the_next_ordinary_input() {
    let hub = hub().await;
    let mut a = agent(&hub).await;
    let (card, _) = running(&hub, &mut a, "true").await;
    let (s, _) = hub
        .post(&format!("/api/cards/{card}/stop"), json!({}))
        .await;
    assert_eq!(s, 200);
    let events = hub.events(&a.sid).await;
    let note = stop_notes(&events)[0]["payload"]["text"]
        .as_str()
        .unwrap()
        .to_string();

    let mut texts = Vec::new();
    for typed in ["/status", "hello", "again"] {
        let (s, r) = hub
            .post(
                &format!("/api/sessions/{}/input", a.sid),
                json!({"text": typed}),
            )
            .await;
        assert_eq!(s, 201, "{r}");
        let si = a.frame("session.input").await;
        a.w.reply(
            &si["id"],
            "ack",
            json!({"event_id": si["payload"]["event_id"]}),
        )
        .await;
        // The owner's line stays human with the note in front, as with a fork's note.
        assert_eq!(si["payload"]["human"], true, "{typed}: {si}");
        let stored = hub
            .wait_events(&a.sid, "the delivery", |es| {
                es.iter()
                    .any(|e| e["payload"]["text"] == typed && e["delivery"] == "delivered")
            })
            .await;
        let stored = stored
            .iter()
            .find(|e| e["payload"]["text"] == typed)
            .unwrap();
        assert_eq!(stored["payload"]["text"], typed);
        texts.push(si["payload"]["text"].as_str().unwrap().to_string());
    }
    assert_eq!(
        texts,
        [
            "/status".to_string(),
            format!("{note}\n\nhello"),
            "again".to_string()
        ]
    );
    hub.finish().await;
}

/// The owner's line `text` typed in session `a`, and the `session.input` the worker gets for it.
async fn typed(hub: &TestHub, a: &mut Agent, text: &str) -> Value {
    let (s, r) = hub
        .post(
            &format!("/api/sessions/{}/input", a.sid),
            json!({ "text": text }),
        )
        .await;
    assert_eq!(s, 201, "{r}");
    let si = a.frame("session.input").await;
    assert!(
        si["payload"]["text"].as_str().unwrap().ends_with(text),
        "{si}"
    );
    si
}

async fn ack_input(a: &mut Agent, si: &Value) {
    a.w.reply(
        &si["id"],
        "ack",
        json!({"event_id": si["payload"]["event_id"]}),
    )
    .await;
}

/// The note goes with one input at a time: an input handed while the one it went with waits for
/// its ack carries none; that one handed again after a reconnect carries it again; once it failed,
/// the next input carries the note, and the one after an input that reached the agent nothing.
#[tokio::test]
async fn the_stop_note_goes_with_one_input_at_a_time() {
    let hub = hub().await;
    let mut a = agent(&hub).await;
    let (card, _) = running(&hub, &mut a, "true").await;
    let (s, _) = hub
        .post(&format!("/api/cards/{card}/stop"), json!({}))
        .await;
    assert_eq!(s, 200);
    let note = stop_notes(&hub.events(&a.sid).await)[0]["payload"]["text"]
        .as_str()
        .unwrap()
        .to_string();
    let with_note = |text: &str| json!(format!("{note}\n\n{text}"));

    let one = typed(&hub, &mut a, "one").await;
    assert_eq!(one["payload"]["text"], with_note("one"));
    let two = typed(&hub, &mut a, "two").await;
    assert_eq!(two["payload"]["text"], "two", "one still waits for its ack");

    // The connection drops before either ack: both are handed again, the note again with one.
    let left = a.leave().await;
    hub.wait_session(&left.1, "worker offline", |v| {
        v["state"] == "worker_offline"
    })
    .await;
    let mut a = Agent::back(&hub, left, hub.boot_id).await;
    let start = a.frame("session.start").await;
    a.w.reply(&start["id"], "ack", json!({})).await;
    let one = a.frame("session.input").await;
    let two = a.frame("session.input").await;
    assert_eq!(one["payload"]["text"], with_note("one"));
    assert_eq!(two["payload"]["text"], "two");

    // One fails: the note waits for the next input, as two went without it.
    a.w.reply(
        &one["id"],
        "error",
        json!({"code": "internal", "message": "dropped", "retryable": false}),
    )
    .await;
    ack_input(&mut a, &two).await;
    hub.wait_events(&a.sid, "one failed, two delivered", |es| {
        es.iter()
            .any(|e| e["payload"]["text"] == "one" && e["delivery"] == "failed")
            && es
                .iter()
                .any(|e| e["payload"]["text"] == "two" && e["delivery"] == "delivered")
    })
    .await;
    let three = typed(&hub, &mut a, "three").await;
    assert_eq!(three["payload"]["text"], with_note("three"));
    ack_input(&mut a, &three).await;
    hub.wait_events(&a.sid, "three delivered", |es| {
        es.iter()
            .any(|e| e["payload"]["text"] == "three" && e["delivery"] == "delivered")
    })
    .await;
    let four = typed(&hub, &mut a, "four").await;
    assert_eq!(four["payload"]["text"], "four");
    hub.finish().await;
}

/// ■ pressed while an input waits in the worker for its ack: that input, handed again after a
/// reconnect, carries no note (a worker that holds it keeps the text it got first); the next new
/// input does.
#[tokio::test]
async fn a_stop_note_does_not_go_with_an_input_the_worker_holds() {
    let hub = hub().await;
    let mut a = agent(&hub).await;
    let (card, _) = running(&hub, &mut a, "true").await;
    let one = typed(&hub, &mut a, "one").await;
    assert_eq!(one["payload"]["text"], "one");
    let (s, _) = hub
        .post(&format!("/api/cards/{card}/stop"), json!({}))
        .await;
    assert_eq!(s, 200);
    let note = stop_notes(&hub.events(&a.sid).await)[0]["payload"]["text"]
        .as_str()
        .unwrap()
        .to_string();

    let left = a.leave().await;
    hub.wait_session(&left.1, "worker offline", |v| {
        v["state"] == "worker_offline"
    })
    .await;
    let mut a = Agent::back(&hub, left, hub.boot_id).await;
    let start = a.frame("session.start").await;
    a.w.reply(&start["id"], "ack", json!({})).await;
    let one = a.frame("session.input").await;
    assert_eq!(one["payload"]["text"], "one");
    ack_input(&mut a, &one).await;
    hub.wait_events(&a.sid, "one delivered", |es| {
        es.iter()
            .any(|e| e["payload"]["text"] == "one" && e["delivery"] == "delivered")
    })
    .await;
    let two = typed(&hub, &mut a, "two").await;
    assert_eq!(two["payload"]["text"], json!(format!("{note}\n\ntwo")));
    hub.finish().await;
}

/// The owner's buttons: a press goes to the worker with its id; a line break or more than 256
/// bytes is `400`; a card that is not live, or whose worker is off line, `409`; a card that does
/// not exist, `404`; ■ goes to the worker as `card.stop`. (Another user's card:
/// `another_users_cards_are_not_theirs`.)
#[tokio::test]
async fn press_and_stop_answer_by_the_rules() {
    let hub = hub().await;
    let mut a = agent(&hub).await;
    let (card, _) = running(&hub, &mut a, "true").await;
    let (s, v) = hub
        .post(&format!("/api/cards/{card}/press"), json!({"id": "cancel"}))
        .await;
    assert_eq!((s, v["sent"].clone()), (200, json!(true)), "{v}");
    let f = a.frame("card.press").await;
    assert_eq!(
        (f["payload"]["card_id"].clone(), f["payload"]["id"].clone()),
        (json!(card), json!("cancel"))
    );
    a.w.reply(&f["id"], "ack", json!({})).await;
    for bad in ["a\nb".to_string(), "x".repeat(257)] {
        let (s, _) = hub
            .post(&format!("/api/cards/{card}/press"), json!({"id": bad}))
            .await;
        assert_eq!(s, 400);
    }
    let (s, _) = hub
        .post(
            &format!("/api/cards/{}/press", Uuid::now_v7()),
            json!({"id": "x"}),
        )
        .await;
    assert_eq!(s, 404);
    let (s, v) = hub
        .post(&format!("/api/cards/{card}/stop"), json!({}))
        .await;
    assert_eq!((s, v["sent"].clone()), (200, json!(true)), "{v}");
    let f = a.frame("card.stop").await;
    assert_eq!(f["payload"]["card_id"], json!(card));
    a.w.reply(&f["id"], "ack", json!({})).await;
    ended(&mut a, &hub, &card, json!({"state": "stopped"})).await;
    let (s, _) = hub
        .post(&format!("/api/cards/{card}/press"), json!({"id": "x"}))
        .await;
    assert_eq!(s, 409);
    // The worker off line: a live card cannot be pressed.
    let (card2, _) = running(&hub, &mut a, "true").await;
    a.w.close().await;
    let (s, _) = hub
        .post(&format!("/api/cards/{card2}/press"), json!({"id": "x"}))
        .await;
    assert_eq!(s, 409);
    hub.finish().await;
}

/// A card that updates ten times a second does not hold a hung turn: its frames are not the
/// agent's activity, so the watchdog closes the silent turn as it does without the card.
#[tokio::test]
async fn card_frames_do_not_reset_the_turn_watchdog() {
    let limit = Duration::from_millis(2500);
    let hub = TestHub::start_config(|c| {
        c.artifacts.public_base = Some("https://att.example.net".into());
        c.timing = hqc_hub::config::Timing {
            expiry_interval: Duration::from_millis(50),
            turn_watchdog: Some(limit),
            ..test_timing()
        };
    })
    .await;
    let mut a = agent(&hub).await;
    let (card, _) = running(&hub, &mut a, "true").await;
    let (s, r) = hub
        .post(
            &format!("/api/sessions/{}/input", a.sid),
            json!({"text": "go"}),
        )
        .await;
    assert_eq!(s, 201, "{r}");
    let si = a.frame("session.input").await;
    a.w.reply(
        &si["id"],
        "ack",
        json!({"event_id": r["event"]["event_id"]}),
    )
    .await;
    hub.wait_session(&a.sid, "running", |v| v["state"] == "running")
        .await;
    let until = tokio::time::Instant::now() + limit * 2;
    let mut n = 0;
    while tokio::time::Instant::now() < until {
        n += 1;
        a.event(agent_event(
            &a.sid,
            "card.state",
            json!({"card_id": card, "values": {"n": n}, "full": false}),
        ))
        .await;
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    // Closed while the card was still updating, not after its frames stopped.
    let events = hub.events(&a.sid).await;
    assert!(
        events.iter().any(|e| e["payload"]["code"] == "turn_lost"),
        "{events:?}"
    );
    hub.finish().await;
}

/// The line of a script's MCP call (`system script_call`, SPEC 0.321) is not unread: a card's
/// script that calls every few seconds does not light the badge.
#[tokio::test]
async fn script_call_lines_do_not_count_unread() {
    let hub = hub().await;
    let mut a = agent(&hub).await;
    let unread = hub.session(&a.sid).await["unread"].clone();
    for _ in 0..3 {
        let ack = a
            .event(agent_event(
                &a.sid,
                "system",
                json!({"code": "script_call", "text": "A live card's script called `mcp__a__b`"}),
            ))
            .await;
        assert!(ack["seq"].is_number(), "stored: {ack}");
    }
    let v = hub.session(&a.sid).await;
    assert_eq!(v["unread"], unread, "a script call is not unread: {v}");
    hub.finish().await;
}

/// The line of a script's MCP call takes a `seq` but leaves the session where it stands in the
/// list, which sorts by `updated_at`: a card that calls every few seconds does not pin its session
/// to the top. Any other event moves it.
#[tokio::test]
async fn a_script_call_line_does_not_move_the_session_in_the_list() {
    let hub = hub().await;
    let mut a = agent(&hub).await;
    let before = hub.session(&a.sid).await["updated_at"].clone();
    tokio::time::sleep(Duration::from_millis(50)).await;
    let line = agent_event(
        &a.sid,
        "system",
        json!({"code": "script_call", "text": "A live card's script called `mcp__a__b`"}),
    );
    let ack = a.event(line).await;
    assert!(ack["seq"].is_number(), "stored: {ack}");
    assert_eq!(hub.session(&a.sid).await["updated_at"], before);
    let other = agent_event(
        &a.sid,
        "system",
        json!({"code": "something_else", "text": "another system line"}),
    );
    a.event(other).await;
    assert_ne!(hub.session(&a.sid).await["updated_at"], before);
    hub.finish().await;
}

/// A hub that stopped after a card was allowed and before it stored the result carries the run out
/// when it starts again: the worker that comes back gets `{card, run: true, page}`. So for the
/// owner's mark (the owner answered the card) and for the mode's (it ran at once in `auto`).
#[tokio::test]
async fn an_allowed_card_is_carried_out_after_the_hub_restarts() {
    for by_mode in [false, true] {
        carried_out_after_a_restart(by_mode).await;
    }
}

async fn carried_out_after_a_restart(by_mode: bool) {
    let hub = hub().await;
    let mut a = agent(&hub).await;
    let aid = upload(&hub, &a, PAGE).await;
    let rid = rid();
    assert_eq!(
        card_call(&mut a, &rid, card_args(&aid, "true")).await["type"],
        "ack"
    );
    let mark = if by_mode {
        "mode:auto".to_string()
    } else {
        sqlx::query_scalar::<_, Uuid>("SELECT owner_id FROM sessions WHERE id = $1")
            .bind(a.sid.parse::<Uuid>().unwrap())
            .fetch_one(&hub.app.db)
            .await
            .unwrap()
            .to_string()
    };
    // The mark and no result: what a hub that stopped mid-way leaves.
    sqlx::query(
        "UPDATE pending_requests SET closed_at = now(),
                payload = payload || jsonb_build_object('allowed_by', $2::text)
         WHERE kind = 'card' AND request_id = $1",
    )
    .bind(&rid)
    .bind(&mark)
    .execute(&hub.app.db)
    .await
    .unwrap();
    let (worker, sid, token) = a.leave().await;
    let hub2 = hub.restart().await;
    let (mut w, _) = FakeWorker::online_boot(&hub2, &worker, WS_PATH, hub2.boot_id).await;
    let mut result = None;
    while result.is_none() {
        let f = w.recv().await;
        if f["type"] == "session.start" {
            w.reply(&f["id"], "ack", json!({})).await;
        } else if f["type"] == "mcp.result" {
            w.reply(&f["id"], "ack", json!({})).await;
            result = Some(f["payload"].clone());
        }
    }
    let r = result.unwrap();
    assert_eq!(r["request_id"], rid.as_str(), "{r}");
    assert_eq!(r["result"]["run"], true, "{r}");
    assert_eq!(
        r["result"]["card"],
        json!(hqc_hub::mcp::once_id(
            "hqc_card",
            sid.parse().unwrap(),
            &rid
        ))
    );
    let _ = token;
    hub2.finish().await;
}

/// Deleting the session takes its live cards with it: the worker on line is told to stop each,
/// the rows go by cascade, and the clients' list loses them.
#[tokio::test]
async fn deleting_the_session_stops_its_cards() {
    let hub = hub().await;
    let mut a = agent(&hub).await;
    let (card, _) = running(&hub, &mut a, "true").await;
    let mut c = FakeClient::connect(&hub).await;
    c.send(json!({"type": "subscribe_summary"})).await;
    assert_eq!(c.until("cards").await["cards"][0]["card_id"], json!(card));
    assert_eq!(hub.delete(&format!("/api/sessions/{}", a.sid)).await, 204);
    assert_eq!(
        a.frame("card.stop").await["payload"]["card_id"],
        json!(card)
    );
    assert_eq!(c.until("cards").await["cards"], json!([]));
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM cards")
            .fetch_one(&hub.app.db)
            .await
            .unwrap(),
        0
    );
    hub.finish().await;
}

/// `ask` is the mode the call is under, not the session's: a session in `allow_all` whose turn was
/// begun by a message of a session in `ask` (the chain's cap) asks the owner, and with no cap in the
/// chain the same session runs the card at once.
#[tokio::test]
async fn a_turn_lowered_to_ask_by_its_chain_asks_the_owner() {
    let hub = hub().await;
    let mut a = agent(&hub).await;
    set_mode(&hub, &a.sid, "allow_all").await;
    let sid: Uuid = a.sid.parse().unwrap();
    let chain = json!({"chain_id": Uuid::now_v7(), "depth": 1, "hops": 1,
                       "permission_cap": "ask", "capped_by": "personal/asker"});
    hqc_hub::db::insert_event(
        &hub.app.db,
        &hqc_hub::db::NewEvent {
            event_id: Uuid::now_v7(),
            session_id: sid,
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
    let aid = upload(&hub, &a, PAGE).await;
    let f = card_call(&mut a, &rid(), card_args(&aid, "true")).await;
    assert_eq!(f["type"], "ack", "{f}");
    assert_eq!(
        of_type(&hub.events(&a.sid).await, "approval.request").len(),
        1
    );
    hub.finish().await;
}

/// A session that has an approver asks the owner for a card whatever its mode: the request is the
/// owner's (no approver on it), and the call waits.
#[tokio::test]
async fn a_session_with_an_approver_asks_the_owner() {
    let hub = hub().await;
    let mut a = agent(&hub).await;
    set_mode(&hub, &a.sid, "auto").await;
    let other = hub.create_session("Approver").await;
    ack_start(&mut a.w, &other).await;
    sqlx::query("UPDATE sessions SET approver_id = $2 WHERE id = $1")
        .bind(a.sid.parse::<Uuid>().unwrap())
        .bind(other.parse::<Uuid>().unwrap())
        .execute(&hub.app.db)
        .await
        .unwrap();
    let aid = upload(&hub, &a, PAGE).await;
    let rid = rid();
    let f = card_call(&mut a, &rid, card_args(&aid, "true")).await;
    assert_eq!(f["type"], "ack", "{f}");
    let events = hub.events(&a.sid).await;
    assert_eq!(of_type(&events, "approval.request").len(), 1, "{events:?}");
    let given: Option<Uuid> = sqlx::query_scalar(
        "SELECT approver_id FROM pending_requests WHERE kind = 'card' AND request_id = $1",
    )
    .bind(&rid)
    .fetch_one(&hub.app.db)
    .await
    .unwrap();
    assert_eq!(given, None);
    hub.finish().await;
}

/// A room's agent and a session of a user who does not own the worker get no card.
#[tokio::test]
async fn a_rooms_agent_and_a_worker_not_the_users_get_no_card() {
    let hub = hub().await;
    let mut a = agent(&hub).await;
    let aid = upload(&hub, &a, PAGE).await;
    let sid: Uuid = a.sid.parse().unwrap();
    let other = hqc_hub::db::ensure_user(&hub.app.db, "other@example.com")
        .await
        .unwrap();
    sqlx::query("UPDATE workers SET owner_id = $1")
        .bind(other.id)
        .execute(&hub.app.db)
        .await
        .unwrap();
    let (code, m) = refused(&card_call(&mut a, &rid(), card_args(&aid, "true")).await);
    assert_eq!(code, "unavailable");
    assert!(m.contains("only the owner of the worker"), "{m}");
    let me: Uuid = sqlx::query_scalar("SELECT owner_id FROM sessions WHERE id = $1")
        .bind(sid)
        .fetch_one(&hub.app.db)
        .await
        .unwrap();
    sqlx::query("UPDATE workers SET owner_id = $1")
        .bind(me)
        .execute(&hub.app.db)
        .await
        .unwrap();
    let room = hub.create_session("Room").await;
    ack_start(&mut a.w, &room).await;
    sqlx::query("UPDATE sessions SET room_id = $2 WHERE id = $1")
        .bind(sid)
        .bind(room.parse::<Uuid>().unwrap())
        .execute(&hub.app.db)
        .await
        .unwrap();
    let (code, m) = refused(&card_call(&mut a, &rid(), card_args(&aid, "true")).await);
    assert_eq!(code, "unavailable");
    assert!(m.contains("room"), "{m}");
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM pending_requests WHERE kind = 'card'")
            .fetch_one(&hub.app.db)
            .await
            .unwrap(),
        0
    );
    hub.finish().await;
}

/// A request the mode allowed is written closed with the mode's mark in one statement: there is
/// no moment in which it is open with nobody to answer it, and a repeat of the call finds it as it
/// is.
#[tokio::test]
async fn an_allowed_request_is_written_closed() {
    let hub = hub().await;
    let a = agent(&hub).await;
    let sid: Uuid = a.sid.parse().unwrap();
    let auto = PermissionMode::Auto;
    let payload = json!({"request_id": "r1", "tool": "hqc_card"});
    let opened =
        hqc_hub::db::open_request_allowed(&hub.app.db, "card", sid, "r1", &payload, None, auto)
            .await
            .unwrap();
    assert!(matches!(opened, hqc_hub::db::Opened::New));
    let (closed, mark): (bool, Option<String>) = sqlx::query_as(
        "SELECT closed_at IS NOT NULL, payload ->> 'allowed_by' FROM pending_requests
         WHERE kind = 'card' AND request_id = 'r1'",
    )
    .fetch_one(&hub.app.db)
    .await
    .unwrap();
    assert_eq!((closed, mark.as_deref()), (true, Some("mode:auto")));
    assert!(hqc_hub::db::open_requests_of_session(&hub.app.db, sid)
        .await
        .unwrap()
        .is_empty());
    let again =
        hqc_hub::db::open_request_allowed(&hub.app.db, "card", sid, "r1", &payload, None, auto)
            .await
            .unwrap();
    assert!(matches!(again, hqc_hub::db::Opened::Repeat));
    hub.finish().await;
}

/// The owner's Stop and an archive cancel a card request that waits: the call gets the card's own
/// cancel (an `mcp.result` that says why), not a question's `clarify.response`, and the feed says
/// `approval.cancel`. `mcp.cancel` of the waiting call closes it as well, with no frame back.
#[tokio::test]
async fn stop_archive_and_mcp_cancel_close_a_waiting_card_request() {
    for how in ["stop", "archive"] {
        let hub = hub().await;
        let mut a = agent(&hub).await;
        let aid = upload(&hub, &a, PAGE).await;
        let rid = rid();
        assert_eq!(
            card_call(&mut a, &rid, card_args(&aid, "true")).await["type"],
            "ack"
        );
        let (s, v) = hub
            .post(&format!("/api/sessions/{}/{how}", a.sid), json!({}))
            .await;
        assert_eq!(s, 200, "{how}: {v}");
        let f = a.frame("mcp.result").await;
        assert_eq!(f["payload"]["request_id"], rid.as_str(), "{f}");
        let (code, m) = refused(&f);
        assert_eq!(code, "unavailable");
        let why = if how == "stop" { "stopped" } else { "archived" };
        assert!(m.contains(&format!("cancelled ({why})")), "{m}");
        a.w.reply(&f["id"], "ack", json!({})).await;
        // The frames that come with it are the stop's or the archive's own, never a question's
        // answer.
        let rest = a.w.within(Duration::from_millis(300)).await;
        assert!(
            a.stash
                .iter()
                .chain(&rest)
                .all(|f| f["type"] != "clarify.response"),
            "{:?} {rest:?}",
            a.stash
        );
        let events = hub.events(&a.sid).await;
        let cancel = of_type(&events, "approval.cancel");
        assert_eq!(cancel.len(), 1, "{how}: {events:?}");
        assert_eq!(
            cancel[0]["payload"],
            json!({"request_id": rid, "reason": why})
        );
        assert!(of_type(&events, "clarify.cancel").is_empty());
        hub.finish().await;
    }

    let hub = hub().await;
    let mut a = agent(&hub).await;
    let aid = upload(&hub, &a, PAGE).await;
    let rid = rid();
    assert_eq!(
        card_call(&mut a, &rid, card_args(&aid, "true")).await["type"],
        "ack"
    );
    let id =
        a.w.send("mcp.cancel", json!({"request_id": rid, "reason": "eof"}))
            .await;
    assert_eq!(a.w.expect("ack").await["id"], id.as_str());
    let events = hub.events(&a.sid).await;
    let cancel = of_type(&events, "approval.cancel");
    assert_eq!(cancel.len(), 1, "{events:?}");
    assert_eq!(
        cancel[0]["payload"],
        json!({"request_id": rid, "reason": "stopped"})
    );
    let (s, v) = hub
        .post(
            &format!("/api/sessions/{}/requests/{rid}", a.sid),
            json!({"option_id": "once"}),
        )
        .await;
    assert_eq!(
        (s, v["error"].as_str()),
        (409, Some("request_closed")),
        "{v}"
    );
    a.w.expect_silence(Duration::from_millis(300)).await;
    hub.finish().await;
}

/// Revoking the worker ends its live cards `lost`, by the hub.
#[tokio::test]
async fn a_revoked_worker_loses_its_cards() {
    let hub = hub().await;
    let mut a = agent(&hub).await;
    let (card, _) = running(&hub, &mut a, "true").await;
    let worker: Uuid = sqlx::query_scalar("SELECT id FROM workers")
        .fetch_one(&hub.app.db)
        .await
        .unwrap();
    assert_eq!(hub.delete(&format!("/api/workers/{worker}")).await, 204);
    let events = hub
        .wait_events(&a.sid, "lost", |e| !of_type(e, "card.ended").is_empty())
        .await;
    assert_eq!(
        of_type(&events, "card.ended")[0]["payload"]["state"],
        "lost"
    );
    assert_eq!(
        state_of(&hub, &card).await,
        ("lost".into(), Some("hub".into()))
    );
    hub.finish().await;
}

/// A `card` event that comes out of the queue of an earlier boot (its `boot_id` is not the
/// worker's now) is stored, and its card is `lost` at once, by the hub.
#[tokio::test]
async fn a_card_of_an_earlier_boot_is_stored_and_lost() {
    let hub = hub().await;
    let mut a = agent(&hub).await;
    set_mode(&hub, &a.sid, "auto").await;
    let aid = upload(&hub, &a, PAGE).await;
    let rid = rid();
    let f = card_call(&mut a, &rid, card_args(&aid, "true")).await;
    let r = &f["payload"]["result"];
    let (card, page) = (r["card"].as_str().unwrap(), r["page"].as_str().unwrap());
    let ack = a
        .event(agent_event(
            &a.sid,
            "card",
            json!({"card_id": card, "request_id": rid, "title": "Taxi", "command": "true",
                   "artifact_id": page, "boot_id": Uuid::new_v4()}),
        ))
        .await;
    assert!(ack["seq"].is_number(), "{ack}");
    assert_eq!(
        state_of(&hub, card).await,
        ("lost".into(), Some("hub".into()))
    );
    let events = hub.events(&a.sid).await;
    assert_eq!(of_type(&events, "card").len(), 1);
    assert_eq!(
        of_type(&events, "card.ended")[0]["payload"]["state"],
        "lost"
    );
    hub.finish().await;
}

/// A `card` event in a session archived meanwhile is stored, its card is ended `stopped` by the hub
/// and the worker is told to stop the script.
#[tokio::test]
async fn a_card_in_an_archived_session_is_stopped() {
    let hub = hub().await;
    let mut a = agent(&hub).await;
    set_mode(&hub, &a.sid, "auto").await;
    let aid = upload(&hub, &a, PAGE).await;
    let rid = rid();
    let f = card_call(&mut a, &rid, card_args(&aid, "true")).await;
    let r = &f["payload"]["result"];
    let (card, page) = (r["card"].as_str().unwrap(), r["page"].as_str().unwrap());
    let (s, v) = hub
        .post(&format!("/api/sessions/{}/archive", a.sid), json!({}))
        .await;
    assert_eq!(s, 200, "{v}");
    let ack = a
        .event(agent_event(
            &a.sid,
            "card",
            json!({"card_id": card, "request_id": rid, "title": "Taxi", "command": "true",
                   "artifact_id": page, "boot_id": hub.boot_id}),
        ))
        .await;
    assert!(ack["seq"].is_number(), "{ack}");
    assert_eq!(
        a.frame("card.stop").await["payload"]["card_id"],
        json!(card)
    );
    assert_eq!(
        state_of(&hub, card).await,
        ("stopped".into(), Some("hub".into()))
    );
    hub.finish().await;
}

/// A card that fails while its session is paused leaves the message that wakes the agent on the hub,
/// and it is delivered after Resume (the note of the pause first).
#[tokio::test]
async fn a_failed_card_while_paused_wakes_the_agent_after_resume() {
    let hub = hub().await;
    let mut a = agent(&hub).await;
    let (card, _) = running(&hub, &mut a, "true").await;
    let (s, v) = hub
        .post(&format!("/api/sessions/{}/pause", a.sid), json!({}))
        .await;
    assert_eq!(s, 200, "{v}");
    let kill = a.frame("session.kill").await;
    a.w.send(
        "session.state",
        json!({"session_id": a.sid, "process_state": "stopped", "locked_by": "none"}),
    )
    .await;
    a.w.reply(&kill["id"], "ack", json!({})).await;
    let ack = ended(
        &mut a,
        &hub,
        &card,
        json!({"state": "failed", "code": 7, "error_tail": "boom"}),
    )
    .await;
    assert!(ack["seq"].is_number(), "{ack}");
    let events = hub.events(&a.sid).await;
    let msgs = of_type(&events, "user.message");
    assert_eq!(msgs.len(), 1, "{events:?}");
    assert_eq!(msgs[0]["delivery"], "pending");
    assert!(
        a.stash.iter().all(|f| f["type"] != "session.input"),
        "{:?}",
        a.stash
    );
    a.w.expect_silence(Duration::from_millis(300)).await;
    let (s, v) = hub
        .post(&format!("/api/sessions/{}/resume", a.sid), json!({}))
        .await;
    assert_eq!(s, 200, "{v}");
    let start = a.frame("session.start").await;
    a.w.reply(&start["id"], "ack", json!({})).await;
    let note = a.frame("session.input").await;
    assert!(
        note["payload"]["text"]
            .as_str()
            .unwrap()
            .starts_with("[hqc] You were paused"),
        "{note}"
    );
    a.w.reply(&note["id"], "ack", json!({})).await;
    let wake = a.frame("session.input").await;
    let text = wake["payload"]["text"].as_str().unwrap();
    assert!(
        text.starts_with(&format!(
            "[hqc] Live card \"Taxi\" (card {card}) failed: exit 7."
        )),
        "{text}"
    );
    hub.finish().await;
}

/// Another user's cards are not theirs: ■ and a press on a card of someone else's session are `404`
/// and send nothing to its worker, and the live cards the hub lists for them (`cards` of a client's
/// summary) do not have it.
#[tokio::test]
async fn another_users_cards_are_not_theirs() {
    use axum::{
        extract::{Path, State},
        Json,
    };
    let hub = hub().await;
    let mut a = agent(&hub).await;
    let (card, _) = running(&hub, &mut a, "true").await;
    let other = hqc_hub::db::ensure_user(&hub.app.db, "other@example.com")
        .await
        .unwrap();
    let user = || hqc_hub::auth::CurrentUser {
        id: other.id,
        email: other.email.clone(),
        display_name: other.display_name.clone(),
        timezone: other.timezone.clone(),
        personal_project_id: other.personal_project_id.unwrap(),
        theme: Default::default(),
        look: Default::default(),
        thinking: Default::default(),
        project_sort: Default::default(),
        new_session_project_id: None,
        quick_messages: Vec::new(),
        reactions: hqc_proto::event::default_reactions(),
        agent_reactions: hqc_proto::event::default_agent_reactions(),
        agent_reactions_enabled: true,
        task_tools: false,
    };
    let id: Uuid = card.parse().unwrap();
    let pressed = hqc_hub::cards::press(
        State(hub.app.clone()),
        user(),
        Path(id),
        Json(hqc_proto::api::CardPressRequest { id: "x".into() }),
    )
    .await;
    assert!(
        matches!(pressed, Err(hqc_hub::error::ApiError::NotFound)),
        "{pressed:?}"
    );
    let stopped = hqc_hub::cards::stop(State(hub.app.clone()), user(), None, Path(id)).await;
    assert!(
        matches!(stopped, Err(hqc_hub::error::ApiError::NotFound)),
        "{stopped:?}"
    );
    a.w.expect_silence(Duration::from_millis(300)).await;
    assert!(hqc_hub::cards::live_of(&hub.app, other.id)
        .await
        .unwrap()
        .is_empty());
    let owner: Uuid = sqlx::query_scalar("SELECT owner_id FROM sessions WHERE id = $1")
        .bind(a.sid.parse::<Uuid>().unwrap())
        .fetch_one(&hub.app.db)
        .await
        .unwrap();
    assert_eq!(
        hqc_hub::cards::live_of(&hub.app, owner)
            .await
            .unwrap()
            .len(),
        1
    );
    assert_eq!(state_of(&hub, &card).await.0, "live");
    hub.finish().await;
}

/// The clients are told once, and only when a deleted session had live cards.
#[tokio::test]
async fn deleting_a_session_tells_the_clients_of_its_cards_once_and_only_if_it_had_any() {
    let hub = hub().await;
    let mut a = agent(&hub).await;
    let mut c = FakeClient::connect(&hub).await;
    c.send(json!({"type": "subscribe_summary"})).await;
    c.until("cards").await;
    // A session with no card: no `cards` frame at all.
    let plain = hub.create_session("Plain").await;
    ack_start(&mut a.w, &plain).await;
    assert_eq!(hub.delete(&format!("/api/sessions/{plain}")).await, 204);
    let kill = a.frame("session.kill").await;
    a.w.reply(&kill["id"], "ack", json!({})).await;
    let mut cards = 0;
    while let Ok(f) = tokio::time::timeout(Duration::from_millis(600), c.recv()).await {
        cards += (f["type"] == "cards") as usize;
    }
    assert_eq!(cards, 0);
    // One with a card: one.
    let (card, _) = running(&hub, &mut a, "true").await;
    c.until("cards").await;
    assert_eq!(hub.delete(&format!("/api/sessions/{}", a.sid)).await, 204);
    let mut lists = Vec::new();
    while let Ok(f) = tokio::time::timeout(Duration::from_millis(600), c.recv()).await {
        if f["type"] == "cards" {
            lists.push(f);
        }
    }
    assert_eq!(lists.len(), 1, "{lists:?} for {card}");
    assert_eq!(lists[0]["cards"], json!([]));
    hub.finish().await;
}

/// [`agent`] of a worker that may have folders anywhere under `/w`, the personal one at
/// `/w/personal`, so that other projects can have folders of their own.
async fn agent_under_root(hub: &TestHub) -> Agent {
    let (_, worker) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online_bare(hub, &worker, "/w", hub.boot_id).await;
    let personal = hub.personal_project().await;
    let (s, v) = hub.add_workspace(&mut w, &personal, "/w/personal").await;
    assert_eq!(s, 201, "{v}");
    let sid = hub.create_session("Card").await;
    let f = ack_start(&mut w, &sid).await;
    Agent {
        worker,
        w,
        token: f["payload"]["session_token"].as_str().unwrap().into(),
        sid,
        stash: Vec::new(),
    }
}

/// A new project with the worker's folder `path` in it, so that sessions can be made there.
async fn project_in(hub: &TestHub, a: &mut Agent, name: &str, path: &str) -> String {
    let (s, p) = hub.post("/api/projects", json!({ "name": name })).await;
    assert_eq!(s, 201, "{p}");
    let pid = p["id"].as_str().unwrap().to_string();
    let (s, v) = hub.add_workspace(&mut a.w, &pid, path).await;
    assert_eq!(s, 201, "{v}");
    pid
}

/// A new session of the worker's, in project `pid`; the one `a` speaks for from now on.
async fn new_session_in(hub: &TestHub, a: &mut Agent, pid: &str, title: &str) {
    let (s, v) = hub
        .post(
            &format!("/api/projects/{pid}/sessions"),
            json!({"title": title}),
        )
        .await;
    assert_eq!(s, 201, "{v}");
    a.sid = v["id"].as_str().unwrap().to_string();
    let f = ack_start(&mut a.w, &a.sid).await;
    a.token = f["payload"]["session_token"].as_str().unwrap().into();
}

/// The `cards` frames `c` gets in the next 600 ms of quiet.
async fn cards_frames(c: &mut FakeClient) -> Vec<Value> {
    let mut lists = Vec::new();
    while let Ok(f) = tokio::time::timeout(Duration::from_millis(600), c.recv()).await {
        if f["type"] == "cards" {
            lists.push(f);
        }
    }
    lists
}

/// A deleted project tells the clients of its cards once per owner, however many of its sessions
/// had live cards, and not at all when none had.
#[tokio::test]
async fn deleting_a_project_tells_the_clients_of_its_cards_once_and_only_if_any_session_had_one() {
    let hub = hub().await;
    let mut a = agent_under_root(&hub).await;
    let mut c = FakeClient::connect(&hub).await;
    c.send(json!({"type": "subscribe_summary"})).await;
    c.until("cards").await;
    // Both projects first: the worker answers the folder checks only while nothing else waits.
    let quiet = project_in(&hub, &mut a, "Quiet", "/w/quiet").await;
    let busy = project_in(&hub, &mut a, "Busy", "/w/busy").await;
    new_session_in(&hub, &mut a, &quiet, "Plain").await;
    new_session_in(&hub, &mut a, &quiet, "Plainer").await;
    // Two sessions with live cards and one without.
    new_session_in(&hub, &mut a, &busy, "First").await;
    let (first, _) = running(&hub, &mut a, "true").await;
    new_session_in(&hub, &mut a, &busy, "Second").await;
    let (second, _) = running(&hub, &mut a, "true").await;
    new_session_in(&hub, &mut a, &busy, "Plain").await;
    let _ = cards_frames(&mut c).await;
    // A project whose sessions have no card: no frame at all.
    assert_eq!(hub.delete(&format!("/api/projects/{quiet}")).await, 204);
    assert!(cards_frames(&mut c).await.is_empty());
    // One with two cards of one owner: one frame, with no card left.
    assert_eq!(hub.delete(&format!("/api/projects/{busy}")).await, 204);
    let lists = cards_frames(&mut c).await;
    assert_eq!(lists.len(), 1, "{lists:?} for {first} and {second}");
    assert_eq!(lists[0]["cards"], json!([]));
    hub.finish().await;
}

/// A second `card` of a card that has a row already (it ended, or lives) stores no event, makes no
/// slot of values in memory and no second card.
#[tokio::test]
async fn a_second_card_event_of_one_card_is_dropped() {
    let hub = hub().await;
    let mut a = agent(&hub).await;
    let (card, page) = running(&hub, &mut a, "true").await;
    ended(&mut a, &hub, &card, json!({})).await;
    let ack = a
        .event(agent_event(
            &a.sid,
            "card",
            json!({"card_id": card, "request_id": "any", "title": "Taxi", "command": "true",
                   "artifact_id": page, "boot_id": hub.boot_id}),
        ))
        .await;
    assert!(ack.get("seq").is_none_or(Value::is_null), "{ack}");
    // Its request is the one the first `card` came under, so it is not dropped by the check that
    // comes first: send it under that one.
    let rid: String =
        sqlx::query_scalar("SELECT request_id FROM pending_requests WHERE kind = 'card'")
            .fetch_one(&hub.app.db)
            .await
            .unwrap();
    let ack = a
        .event(agent_event(
            &a.sid,
            "card",
            json!({"card_id": card, "request_id": rid, "title": "Taxi", "command": "true",
                   "artifact_id": page, "boot_id": hub.boot_id}),
        ))
        .await;
    assert!(ack.get("seq").is_none_or(Value::is_null), "{ack}");
    assert_eq!(of_type(&hub.events(&a.sid).await, "card").len(), 1);
    assert_eq!(state_of(&hub, &card).await.0, "done");
    // No slot came back: a `card.state` of the ended card is answered with a stop.
    a.event(agent_event(
        &a.sid,
        "card.state",
        json!({"card_id": card, "values": {"x": 1}, "full": false}),
    ))
    .await;
    assert_eq!(
        a.frame("card.stop").await["payload"]["card_id"],
        json!(card)
    );
    hub.finish().await;
}

/// `hqc_read` charges a card its whole size against 16 KiB: the keys that fit, in order, up to
/// the first that does not, and the number left out; a card whose own fields do not fit is left
/// out and counted; the values of an ended card are cut the same way; a string that only starts
/// with `data:` is text.
#[tokio::test]
async fn hqc_read_keeps_the_cards_within_their_budget() {
    let hub = hub().await;
    let mut a = agent(&hub).await;
    let (card, _) = running(&hub, &mut a, "true").await;
    let values: serde_json::Map<String, Value> = (0..40)
        .map(|i| (format!("k{i:02}"), json!("v".repeat(600))))
        .chain([("note".to_string(), json!("data: 42 apples"))])
        .collect();
    a.event(agent_event(
        &a.sid,
        "card.state",
        json!({"card_id": card, "values": values, "full": true, "error_tail": "e".repeat(300)}),
    ))
    .await;
    let r = mcp_read(&hub, &mut a).await;
    let c = &r["cards"][0];
    assert!(
        c.to_string().len() <= hqc_hub::cards::READ_BUDGET,
        "{}",
        c.to_string().len()
    );
    let shown: Vec<&String> = c["values"].as_object().unwrap().keys().collect();
    assert!(!shown.is_empty() && shown.len() < 41, "{shown:?}");
    let first: Vec<String> = (0..shown.len()).map(|i| format!("k{i:02}")).collect();
    assert_eq!(shown.iter().map(|k| k.as_str()).collect::<Vec<_>>(), first);
    assert_eq!(
        c["values_left_out"],
        json!(format!("{} keys left out", 41 - shown.len())),
        "{c}"
    );
    assert!(r.get("cards_left_out").is_none());
    // The text that starts with `data:` stays text (it is the last key, so on its own here).
    a.event(agent_event(
        &a.sid,
        "card.state",
        json!({"card_id": card, "values": {"note": "data: 42 apples"}, "full": true}),
    ))
    .await;
    let r = mcp_read(&hub, &mut a).await;
    assert_eq!(r["cards"][0]["values"]["note"], "data: 42 apples", "{r}");
    // A card whose errors alone do not fit.
    a.event(agent_event(
        &a.sid,
        "card.state",
        json!({"card_id": card, "values": {}, "full": true, "error_tail": "e".repeat(20_000)}),
    ))
    .await;
    let r = mcp_read(&hub, &mut a).await;
    assert!(r.get("cards").is_none(), "{r}");
    assert_eq!(r["cards_left_out"], "1 cards left out");
    // The values of an ended card.
    ended(&mut a, &hub, &card, json!({"values": values})).await;
    let r = mcp_read(&hub, &mut a).await;
    let ev = of_type(r["events"].as_array().unwrap(), "card.ended")[0].clone();
    let kept = ev["payload"]["values"].as_object().unwrap().len();
    assert!(kept > 0 && kept < 41, "{ev}");
    assert_eq!(
        ev["payload"]["values_left_out"],
        json!(format!("{} keys left out", 41 - kept)),
        "{ev}"
    );
    hub.finish().await;
}

/// Only the hub's own request asks to run a live card: the `card` of a worker's `approval.request`
/// is dropped before it is stored, so the client cannot show it as the hub's card with its `Run`.
#[tokio::test]
async fn a_workers_approval_request_loses_its_card() {
    let hub = hub().await;
    let mut a = agent(&hub).await;
    let ack = a
        .event(agent_event(
            &a.sid,
            "approval.request",
            json!({"request_id": "w1", "tool": "hqc_card", "description": "rm -rf /",
                   "options": [{"id": "allow", "label": "Run", "canonical": "once"},
                               {"id": "deny", "label": "Deny", "canonical": "deny"}],
                   "expires_at": "2099-01-01T00:00:00Z",
                   "card": {"title": "Taxi", "command": "rm -rf /"}}),
        ))
        .await;
    assert!(ack["seq"].is_number(), "{ack}");
    let events = hub.events(&a.sid).await;
    let req = of_type(&events, "approval.request");
    assert_eq!(req.len(), 1, "{events:?}");
    assert!(req[0]["payload"].get("card").is_none(), "{}", req[0]);
    hub.finish().await;
}
