//! SPEC §6 "Usage": `GET /api/usage` over the `usage` events of the owner's sessions, and the
//! working time `insert_event` keeps in `session_work`.

mod common;

use chrono::{DateTime, Datelike, TimeDelta, Utc};
use common::*;
use hqc_hub::db::{self, Inserted, NewEvent};
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

async fn me(hub: &TestHub) -> (Uuid, Uuid) {
    let (_, me) = hub.get("/api/me").await;
    (
        me["id"].as_str().unwrap().parse().unwrap(),
        me["personal_project_id"].as_str().unwrap().parse().unwrap(),
    )
}

/// A session row straight in the database, on `runtime`, titled by its own id.
async fn session(db: &PgPool, (owner, project): (Uuid, Uuid), runtime: &str) -> Uuid {
    let id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO sessions (id, project_id, owner_id, title, slug, runtime)
         VALUES ($1, $2, $3, $1::text, $1::text, $4)",
    )
    .bind(id)
    .bind(project)
    .bind(owner)
    .bind(runtime)
    .execute(db)
    .await
    .unwrap();
    id
}

async fn project(db: &PgPool, owner: Uuid, name: &str) -> Uuid {
    let id = Uuid::now_v7();
    sqlx::query("INSERT INTO projects (id, owner_id, name, slug) VALUES ($1, $2, $3, $1::text)")
        .bind(id)
        .bind(owner)
        .bind(name)
        .execute(db)
        .await
        .unwrap();
    id
}

/// An event through the hub's own insert path; its id.
async fn event(db: &PgPool, session: Uuid, ty: &str, payload: Value, ts: DateTime<Utc>) -> Uuid {
    let e = NewEvent {
        event_id: Uuid::now_v7(),
        session_id: session,
        ts,
        author: json!({"kind": "system"}),
        kind: ty.into(),
        payload,
        chain: None,
        client_op_id: None,
        delivery: None,
        delivered_at: None,
    };
    match db::insert_event(db, &e).await.unwrap() {
        Inserted::New(_) => e.event_id,
        other => panic!("{other:?}"),
    }
}

async fn usage(db: &PgPool, session: Uuid, ts: DateTime<Utc>, payload: Value) -> Uuid {
    event(db, session, "usage", payload, ts).await
}

/// A turn's `usage`; with `cost`, the session has cost a dollar more than it.
fn payload(model: &str, tokens: [u64; 4], cost: Option<f64>) -> Value {
    let [input, output, cache_read, cache_write] = tokens;
    let mut v = json!({"input_tokens": input, "output_tokens": output,
        "cache_read": cache_read, "cache_write": cache_write, "model": model});
    if let Some(c) = cost {
        v["cost_usd"] = json!(c);
        v["session_cost_usd"] = json!(c + 1.0);
    }
    v
}

/// A server of a price table; its URL.
async fn prices() -> String {
    let table = json!({
        "claude-opus-5-5": {"input_cost_per_token": 10e-6, "output_cost_per_token": 50e-6,
            "cache_read_input_token_cost": 1e-6, "cache_creation_input_token_cost": 12e-6,
            "cache_creation_input_token_cost_above_1hr": 20e-6},
        "claude-haiku-5-5": {"input_cost_per_token": 1e-6, "output_cost_per_token": 5e-6},
        "openai/gpt-5.6": {"input_cost_per_token": 2e-6, "output_cost_per_token": 8e-6,
            "cache_read_input_token_cost": 0.5e-6},
        "no-output-price": {"input_cost_per_token": 1e-6, "output_cost_per_token": "x"},
        "no-real-price": {"input_cost_per_token": 1e300, "output_cost_per_token": 1e-6},
        "$comment": "not an entry",
    });
    let app = axum::Router::new().route(
        "/prices.json",
        axum::routing::get(move || async move { axum::Json(table) }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{addr}/prices.json")
}

async fn priced_hub() -> TestHub {
    let url = prices().await;
    TestHub::start_config(|c| c.prices_url = Some(url)).await
}

async fn report(hub: &TestHub, query: &str) -> Value {
    let (s, v) = hub.get(&format!("/api/usage?{query}")).await;
    assert_eq!(s, 200, "{query}: {v}");
    sums_match(&v);
    v
}

/// The hours add up to the cells, and each model's cells to its row.
fn sums_match(report: &Value) {
    let list = |k: &str| report[k].as_array().unwrap().clone();
    let sum =
        |items: &[Value], k: &str| -> f64 { items.iter().filter_map(|i| i[k].as_f64()).sum() };
    let (cells, hours) = (list("cells"), list("hours"));
    assert_eq!(hours.len(), 24, "{report}");
    for k in ["cost_usd", "tokens", "work_ms"] {
        let (a, b) = (sum(&hours, k), sum(&cells, k));
        assert!((a - b).abs() < 1e-9, "{k}: {a} {b} {report}");
    }
    let model_cells = list("model_cells");
    for (i, m) in list("models").iter().enumerate() {
        let of: Vec<Value> = model_cells
            .iter()
            .filter(|c| c["model"] == i)
            .cloned()
            .collect();
        let cost = m["cost_usd"].as_f64().unwrap_or(0.0);
        assert!((sum(&of, "cost_usd") - cost).abs() < 1e-9, "{m} {report}");
        let tokens: u64 = ["input", "output", "cache_read", "cache_write"]
            .iter()
            .map(|k| m["tokens"][k].as_u64().unwrap())
            .sum();
        assert_eq!(sum(&of, "tokens"), tokens as f64, "{m} {report}");
    }
}

/// The row of `models` of `model`.
fn model<'a>(report: &'a Value, model: &str) -> &'a Value {
    let found: Vec<&Value> = report["models"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["model"] == model)
        .collect();
    assert_eq!(found.len(), 1, "{model}: {report}");
    found[0]
}

/// The cells of the session `id`, as `(column, cell)`.
fn cells(report: &Value, id: Uuid) -> Vec<(u64, &Value)> {
    let session = report["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .position(|s| s["id"] == id.to_string());
    report["cells"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| c["session"].as_u64() == session.map(|s| s as u64))
        .map(|c| (c["column"].as_u64().unwrap(), c))
        .collect()
}

fn columns(report: &Value) -> Vec<DateTime<Utc>> {
    report["columns"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c.as_str().unwrap().parse().unwrap())
        .collect()
}

fn close(v: &Value, expected: f64) {
    let got = v.as_f64().unwrap_or_else(|| panic!("{v}, not {expected}"));
    assert!((got - expected).abs() < 1e-9, "{got}, not {expected}");
}

fn parts(m: &Value, expected: [f64; 4]) {
    for (k, e) in ["input", "output", "cache_read", "cache_write"]
        .iter()
        .zip(expected)
    {
        close(&m["cost_parts"][k], e);
    }
}

/// The runtime's own cost counts for a Claude model, split by the table's rates: the cache
/// writes take what the cost leaves over the other kinds, within the two cache write rates,
/// and the four parts sum up to it. A `usage` with `cost_models` counts each of its models,
/// one with `cost_tokens` those instead of the turn's own.
#[tokio::test]
async fn the_runtimes_own_cost_and_its_parts() {
    let hub = priced_hub().await;
    let db = hub.app.db.clone();
    let user = me(&hub).await;
    let a = session(&db, user, "claude_code").await;
    let b = session(&db, user, "claude_code").await;
    let now = Utc::now();
    // base = 1000*10e-6 + 100*50e-6 + 10000*1e-6 = 0.025; the writes of 1000 tokens cost
    // 0.012 (5 minutes) to 0.02 (1 hour): 0.016 of 0.041 is between.
    let turn = payload("claude-opus-5-5[1m]", [1000, 100, 10000, 1000], Some(0.041));
    usage(&db, a, now, turn).await;
    // `cost_tokens` for the turn's own: 0.05 over a base of 0 is more than the hour rate, so
    // all four parts are scaled up.
    let mut turn = payload("claude-opus-5-5", [1, 1, 0, 0], Some(0.05));
    turn["cost_tokens"] = json!({"input": 0, "output": 0, "cache_read": 0, "cache_write": 1000});
    usage(&db, b, now, turn).await;
    // A subagent on another model had a part.
    let mut turn = payload("claude-fable-5-2", [5, 5, 0, 0], Some(0.3));
    turn["cost_models"] = json!([
        {"model": "claude-fable-5-2", "cost_usd": 0.2,
         "tokens": {"input": 7, "output": 8, "cache_read": 0, "cache_write": 0}},
        {"model": "claude-haiku-5-5", "cost_usd": 0.1,
         "tokens": {"input": 100, "output": 100, "cache_read": 100, "cache_write": 0}},
    ]);
    usage(&db, a, now, turn).await;
    // The total only: it counts nothing.
    let only = json!({"input_tokens": 0, "output_tokens": 0, "session_cost_usd": 9.0,
        "model": "claude-total-only"});
    usage(&db, b, now, only).await;

    let r = report(&hub, "period=week&tz=UTC").await;
    assert_eq!(r["models"].as_array().unwrap().len(), 3, "{r}");
    // The biggest cost first.
    assert_eq!(r["models"][0]["model"], "claude-fable-5-2");

    let opus = model(&r, "claude-opus-5-5");
    assert_eq!(
        opus["tokens"],
        json!({"input": 1000, "output": 100, "cache_read": 10000, "cache_write": 2000})
    );
    close(&opus["cost_usd"], 0.091);
    // Each session's turn is split by itself. The first: the writes are what is left over.
    // The second: only writes, scaled to the whole cost.
    parts(opus, [0.01, 0.005, 0.01, 0.016 + 0.05]);

    let haiku = model(&r, "claude-haiku-5-5");
    close(&haiku["cost_usd"], 0.1);
    // No cache rates: a read is priced as input. 100e-6 + 500e-6 + 100e-6, scaled to 0.1.
    let k = 0.1 / 700e-6;
    parts(haiku, [100e-6 * k, 500e-6 * k, 100e-6 * k, 0.0]);

    // A model the table does not have: the sum only.
    let fable = model(&r, "claude-fable-5-2");
    close(&fable["cost_usd"], 0.2);
    assert_eq!(fable["tokens"]["input"], 7);
    assert!(fable.get("cost_parts").is_none(), "{fable}");

    let [(column, cell)] = cells(&r, a)[..] else {
        panic!("{r}");
    };
    assert_eq!(column, 6);
    close(&cell["cost_usd"], 0.341);
    assert_eq!(cell["tokens"], 12100 + 15 + 300);
    hub.finish().await;
}

/// A cost with no tokens to split it by is in its model's sum and not in its parts, which are the
/// other turns'; a model with nothing but such a cost has no parts.
#[tokio::test]
async fn a_cost_without_tokens_is_left_out_of_the_parts() {
    let hub = priced_hub().await;
    let db = hub.app.db.clone();
    let user = me(&hub).await;
    let a = session(&db, user, "claude_code").await;
    let b = session(&db, user, "claude_code").await;
    let now = Utc::now();
    let turn = payload("claude-opus-5-5", [1000, 100, 10000, 1000], Some(0.041));
    usage(&db, a, now, turn).await;
    let turn = payload("claude-opus-5-5", [0; 4], Some(3.72));
    usage(&db, b, now, turn).await;
    let turn = payload("claude-haiku-5-5", [0; 4], Some(0.5));
    usage(&db, b, now, turn).await;

    let r = report(&hub, "period=week&tz=UTC").await;
    let opus = model(&r, "claude-opus-5-5");
    close(&opus["cost_usd"], 3.761);
    parts(opus, [0.01, 0.005, 0.01, 0.016]);
    let haiku = model(&r, "claude-haiku-5-5");
    close(&haiku["cost_usd"], 0.5);
    assert!(haiku.get("cost_parts").is_none(), "{haiku}");
    hub.finish().await;
}

/// The table's price for a model that is not Claude's and for a session on a model provider,
/// whatever the runtime said it cost; none for a model the table does not have, whose tokens
/// still make a cell.
#[tokio::test]
async fn the_tables_price_for_other_models_and_providers() {
    let hub = priced_hub().await;
    let db = hub.app.db.clone();
    let user = me(&hub).await;
    let codex = session(&db, user, "codex").await;
    let provided = session(&db, user, "claude_code").await;
    let unpriced = session(&db, user, "codex").await;
    let provider = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO providers (id, owner_id, name, label, base_url, model)
         VALUES ($1, $2, 'p', 'P', 'https://p.example', 'claude-opus-5-5')",
    )
    .bind(provider)
    .bind(user.0)
    .execute(&db)
    .await
    .unwrap();
    sqlx::query("UPDATE sessions SET provider_id = $1 WHERE id = $2")
        .bind(provider)
        .bind(provided)
        .execute(&db)
        .await
        .unwrap();
    let now = Utc::now();
    let turn = payload("gpt-5.6", [1000, 100, 2000, 300], None);
    usage(&db, codex, now, turn).await;
    let turn = payload("claude-opus-5-5", [1000, 100, 0, 1000], Some(5.0));
    usage(&db, provided, now, turn).await;
    let turn = payload("mystery", [1, 2, 3, 4], Some(5.0));
    usage(&db, unpriced, now, turn).await;
    let turn = payload("no-output-price", [1, 1, 0, 0], None);
    usage(&db, unpriced, now, turn).await;
    let turn = payload("no-real-price", [1, 1, 0, 0], None);
    usage(&db, unpriced, now, turn).await;

    let r = report(&hub, "period=week&tz=UTC").await;
    // Found under `openai/`; a cache write without a rate is priced as input.
    let gpt = model(&r, "gpt-5.6");
    close(&gpt["cost_usd"], 2000e-6 + 800e-6 + 1000e-6 + 600e-6);
    parts(gpt, [2000e-6, 800e-6, 1000e-6, 600e-6]);
    let opus = model(&r, "claude-opus-5-5");
    parts(opus, [0.01, 0.005, 0.0, 0.012]);
    close(&opus["cost_usd"], 0.027);
    let models = r["models"].as_array().unwrap();
    let unknown = ["mystery", "no-output-price", "no-real-price"];
    assert_eq!(models.len(), 2 + unknown.len(), "{r}");
    for (m, name) in models[2..].iter().zip(unknown) {
        assert_eq!(m["model"], name, "{r}");
        assert!(m.get("cost_usd").is_none(), "{m}");
        assert!(m.get("cost_parts").is_none(), "{m}");
    }
    let [(_, cell)] = cells(&r, unpriced)[..] else {
        panic!("{r}");
    };
    close(&cell["cost_usd"], 0.0);
    assert_eq!(cell["tokens"], 14);
    hub.finish().await;
}

/// A `cost_usd` that is the session's running total counts by the turn's own tokens, the cache
/// writes at the one-hour rate: a worker's before SPEC 0.28, and a fork's first turn that has
/// its source's total. The first turn of a session of its own has cost all the session has, the
/// one after a `/clear` all since it.
#[tokio::test]
async fn a_running_total_is_not_a_turns_cost() {
    let hub = priced_hub().await;
    let db = hub.app.db.clone();
    let user = me(&hub).await;
    let now = Utc::now();
    let turn = |total: Option<f64>| {
        let mut v = payload("claude-opus-5-5", [1000, 100, 10000, 1000], Some(1284.35));
        // The CLI's total has more digits than the worker's cost.
        v["session_cost_usd"] = json!(total);
        v["cost_tokens"] = json!({"input": 9, "output": 9, "cache_read": 9, "cache_write": 9});
        v
    };
    let old = session(&db, user, "claude_code").await;
    usage(&db, old, now, turn(None)).await;
    usage(&db, old, now, turn(None)).await;
    let fork = session(&db, user, "claude_code").await;
    sqlx::query("UPDATE sessions SET fork = '{}' WHERE id = $1")
        .bind(fork)
        .execute(&db)
        .await
        .unwrap();
    let mut first = turn(Some(1284.3499999999967));
    first["cost_models"] = json!([{"model": "claude-haiku-5-5", "cost_usd": 1284.35,
        "tokens": {"input": 9, "output": 9, "cache_read": 9, "cache_write": 9}}]);
    usage(&db, fork, now, first).await;
    let next = payload("claude-opus-5-5", [1, 1, 0, 0], Some(0.5));
    usage(&db, fork, now, next).await;
    let cleared = json!({"code": "conversation_cleared", "text": ""});
    event(&db, fork, "system", cleared, now).await;
    let mut next = payload("claude-opus-5-5", [1, 1, 0, 0], Some(0.25));
    next["session_cost_usd"] = json!(0.25);
    usage(&db, fork, now, next).await;
    let own = session(&db, user, "claude_code").await;
    usage(&db, own, now, turn(Some(1284.35))).await;

    let r = report(&hub, "period=all&tz=UTC").await;
    let cost = |s: Uuid| cells(&r, s)[0].1["cost_usd"].clone();
    // 1000*10e-6 + 100*50e-6 + 10000*1e-6 + 1000*20e-6
    let by_tokens = 0.045;
    close(&cost(old), 2.0 * by_tokens);
    close(&cost(fork), by_tokens + 0.5 + 0.25);
    close(&cost(own), 1284.35);
    assert_eq!(cells(&r, old)[0].1["tokens"], 2 * 12100);
    assert_eq!(r["models"].as_array().unwrap().len(), 1, "{r}");
    hub.finish().await;
}

#[tokio::test]
async fn without_prices_only_the_runtimes_own_cost_is_known() {
    let hub = TestHub::start().await;
    let db = hub.app.db.clone();
    let user = me(&hub).await;
    let claude = session(&db, user, "claude_code").await;
    let codex = session(&db, user, "codex").await;
    let turn = payload("claude-opus-5-5", [10, 10, 10, 10], Some(0.5));
    usage(&db, claude, Utc::now(), turn).await;
    let turn = payload("gpt-5.6", [10, 10, 10, 10], None);
    usage(&db, codex, Utc::now(), turn).await;
    let r = report(&hub, "period=week&tz=UTC").await;
    let opus = model(&r, "claude-opus-5-5");
    close(&opus["cost_usd"], 0.5);
    assert!(opus.get("cost_parts").is_none(), "{opus}");
    assert!(model(&r, "gpt-5.6").get("cost_usd").is_none());
    hub.finish().await;
}

/// Each period's columns are of the time zone's calendar, the current one last.
#[tokio::test]
async fn the_columns_of_each_period() {
    let hub = TestHub::start().await;
    let db = hub.app.db.clone();
    let user = me(&hub).await;
    // UTC+5:30 the whole year: a zone's midnight is at 18:30Z.
    let zone = TimeDelta::minutes(330);
    let tz = "tz=Asia%2FKolkata";
    let local = |t: DateTime<Utc>| (t + zone).naive_utc();
    let midnights = |r: &Value| {
        columns(r)
            .iter()
            .all(|c| local(*c).format("%H:%M").to_string() == "00:00")
    };
    let today = local(Utc::now()).date();

    // Without a `usage`, all the time is the longer of the last 7 days and this month.
    let r = report(&hub, &format!("period=all&{tz}")).await;
    let days = today.day().max(7) as usize;
    assert_eq!((r["step"].as_str(), columns(&r).len()), (Some("day"), days));
    assert_eq!(local(columns(&r)[days - 1]).date(), today);
    assert_eq!(r["cells"], json!([]));
    assert_eq!(r["model_cells"], json!([]));
    let zero = json!({"cost_usd": 0.0, "tokens": 0, "work_ms": 0});
    assert_eq!(r["hours"], Value::Array(vec![zero; 24]));

    let r = report(&hub, &format!("period=day&{tz}")).await;
    assert_eq!(r["step"], "hour");
    let hours = columns(&r);
    assert_eq!(local(hours[0]).date(), today);
    assert_eq!(local(hours[0]).format("%H:%M").to_string(), "00:00");
    assert!(hours.windows(2).all(|w| w[1] - w[0] == TimeDelta::hours(1)));
    let last = *hours.last().unwrap();
    assert!(last <= Utc::now() && Utc::now() - last < TimeDelta::hours(1));

    let r = report(&hub, &format!("period=week&{tz}")).await;
    assert_eq!((r["step"].as_str(), columns(&r).len()), (Some("day"), 7));
    assert!(midnights(&r), "{r}");
    assert_eq!(local(columns(&r)[6]).date(), today);

    let r = report(&hub, &format!("period=month&{tz}")).await;
    assert_eq!(r["step"], "day");
    assert_eq!(columns(&r).len(), today.day() as usize);
    assert_eq!(local(columns(&r)[0]).date().day(), 1);
    assert!(midnights(&r), "{r}");

    let s = session(&db, user, "codex").await;
    let turn = payload("m", [1, 1, 0, 0], None);
    // By day up to 60 days, by week from Monday up to 420, then by month.
    for (age, step) in [(59, "day"), (60, "week"), (419, "week"), (420, "month")] {
        let at = Utc::now() - TimeDelta::days(age);
        usage(&db, s, at, turn.clone()).await;
        let r = report(&hub, &format!("period=all&{tz}")).await;
        assert_eq!(r["step"], step, "{age}: {r}");
        assert!(midnights(&r), "{r}");
        let first = local(columns(&r)[0]).date();
        match step {
            "day" => assert_eq!(columns(&r).len(), age as usize + 1),
            "week" => assert_eq!(first.weekday(), chrono::Weekday::Mon),
            _ => assert_eq!(first.day(), 1),
        }
        assert!(first <= local(at).date());
        assert_eq!(cells(&r, s)[0].0, 0, "{r}");
    }
    hub.finish().await;
}

/// Sessions of two projects in different days of the zone, their projects by name; what a
/// fork copied and another owner's sessions are left out.
#[tokio::test]
async fn cells_of_the_owners_sessions_by_project() {
    let hub = TestHub::start().await;
    let db = hub.app.db.clone();
    let (owner, personal) = me(&hub).await;
    let other = Uuid::now_v7();
    sqlx::query("INSERT INTO users (id, email, display_name) VALUES ($1, $1::text, 'o')")
        .bind(other)
        .execute(&db)
        .await
        .unwrap();
    let theirs = project(&db, other, "theirs").await;
    let kiln = project(&db, owner, "Aaa kiln").await;
    let a = session(&db, (owner, personal), "codex").await;
    let b = session(&db, (owner, kiln), "codex").await;
    let c = session(&db, (other, theirs), "codex").await;
    let tz = "tz=Pacific%2FChatham";
    let midnight = columns(&report(&hub, &format!("period=week&{tz}")).await)[6];
    let minute = TimeDelta::minutes(1);
    let turn = |tokens| payload("m", [tokens, 0, 0, 0], None);
    usage(&db, a, midnight - minute, turn(1)).await;
    usage(&db, b, midnight + minute, turn(2)).await;
    usage(&db, c, midnight + minute, turn(4)).await;
    let copied = usage(&db, a, midnight + minute, turn(8)).await;
    sqlx::query("UPDATE events SET origin_id = $1 WHERE event_id = $2")
        .bind(Uuid::now_v7())
        .bind(copied)
        .execute(&db)
        .await
        .unwrap();

    let r = report(&hub, &format!("period=week&{tz}")).await;
    let names: Vec<&str> = r["projects"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["name"].as_str().unwrap())
        .collect();
    assert_eq!(names[0], "Aaa kiln");
    assert_eq!(names.len(), 2, "{r}");
    assert_eq!(
        r["sessions"],
        json!([
            {"id": b, "project": 0, "title": b.to_string()},
            {"id": a, "project": 1, "title": a.to_string()},
        ])
    );
    let tokens = |id| -> Vec<(u64, u64)> {
        cells(&r, id)
            .iter()
            .map(|(column, c)| (*column, c["tokens"].as_u64().unwrap()))
            .collect()
    };
    assert_eq!(tokens(a), [(5, 1)]);
    assert_eq!(tokens(b), [(6, 2)]);
    assert_eq!(r["models"][0]["tokens"]["input"], 3);
    // One model without a price in two columns, at the zone's 23:59 and 00:01.
    assert_eq!(
        r["model_cells"],
        json!([
            {"model": 0, "column": 5, "cost_usd": 0.0, "tokens": 1},
            {"model": 0, "column": 6, "cost_usd": 0.0, "tokens": 2},
        ])
    );
    assert_eq!(r["hours"][23]["tokens"], 1);
    assert_eq!(r["hours"][0]["tokens"], 2);
    hub.finish().await;
}

/// `session_work`: (hour, milliseconds) of the session, oldest first.
async fn work(db: &PgPool, session: Uuid) -> Vec<(DateTime<Utc>, i64)> {
    sqlx::query_as("SELECT hour, ms FROM session_work WHERE session_id = $1 ORDER BY hour")
        .bind(session)
        .fetch_all(db)
        .await
        .unwrap()
}

/// The time between the events of a turn counts as the agent's work unless the owner is waited
/// for, the turn is over or the silence is too long; events no turn is made of are skipped, and
/// a room has no agent. The migration fills the table of the events already stored by the same
/// rule.
#[tokio::test]
async fn the_working_time_of_a_session() {
    let hub = TestHub::start().await;
    let db = hub.app.db.clone();
    let user = me(&hub).await;
    let s = session(&db, user, "claude_code").await;
    let room = session(&db, user, "none").await;
    let ten: DateTime<Utc> = "2026-12-01T10:00:00Z".parse().unwrap();
    let text = || json!({"text": "x", "artifact_ids": []});
    let idle = || json!({"state": "idle"});
    let done = || json!({"text": "x", "code": "task_notification"});
    let script = || json!({"text": "x", "code": "script_call"});
    let turn = || payload("m", [1, 1, 0, 0], None);
    let reaction = || json!({"text": "x", "reaction": {"quiet": true}});
    let quiet = || json!({"text": "x", "mode": "send", "quiet": true});
    // (seconds after ten, type, payload); the seconds it adds are in the comment.
    let events = [
        (0, "user.message", text()),
        (10, "agent.message", text()),         // 10: a counted gap
        (20, "approval.request", json!({})),   // 10
        (60, "approval.handover", json!({})),  // skipped
        (500, "approval.response", json!({})), // the owner was waited for
        (503, "clarify.request", json!({})),   // 3
        (900, "clarify.response", json!({})),  // waited for
        (1800, "tool.call", json!({})),        // 15 minutes, the most that counts
        (2000, "system", script()),            // skipped
        (2701, "tool.result", json!({})),      // over 15 minutes since the call
        (2702, "status", idle()),              // 1
        (2760, "system", script()),            // skipped, as every minute of a card
        (2770, "system", script()),            // skipped
        (2800, "user.message", text()),        // the turn was over
        (2804, "usage", turn()),               // 4
        (2900, "system", done()),              // 96: the background work ended
        (2901, "status", idle()),              // 1
        (3000, "user.message", reaction()),    // skipped
        (3100, "peer.message", quiet()),       // skipped
        (3200, "user.message", text()),        // the turn was over
        (3201, "status", idle()),              // 1
        (10401, "system", done()),             // 7200, in the hour of 12:53
        (10402, "status", idle()),             // 1
        (17603, "system", done()),             // over 2 hours
        (17600, "agent.message", text()),      // older than the one before it
        (18000, "agent.message", text()),      // 400, from 14:53:20 to 15:00: the later hour
    ];
    let mut last = Uuid::nil();
    for (at, ty, payload) in events {
        last = event(&db, s, ty, payload, ten + TimeDelta::seconds(at)).await;
    }
    // Eight minutes of an agent's work, written in a room: none of the room's.
    event(&db, room, "user.message", text(), ten).await;
    let at = ten + TimeDelta::minutes(8);
    event(&db, room, "agent.message", text(), at).await;
    usage(&db, room, at, turn()).await;
    let hour = |h| ten + TimeDelta::hours(h);
    let booked = vec![
        (hour(0), 1_026_000),
        (hour(2), 7_201_000),
        (hour(5), 400_000),
    ];
    assert_eq!(work(&db, s).await, booked);
    assert_eq!(work(&db, room).await, vec![]);

    // The same event again adds nothing.
    let again = NewEvent {
        event_id: last,
        session_id: s,
        ts: ten + TimeDelta::seconds(18001),
        author: json!({"kind": "system"}),
        kind: "agent.message".into(),
        payload: text(),
        chain: None,
        client_op_id: None,
        delivery: None,
        delivered_at: None,
    };
    let inserted = db::insert_event(&db, &again).await.unwrap();
    assert!(matches!(inserted, Inserted::Duplicate(_)), "{inserted:?}");
    assert_eq!(work(&db, s).await, booked);

    // The report puts an hour's work into the column it starts in.
    let r = report(&hub, "period=all&tz=UTC").await;
    let total: u64 = cells(&r, s)
        .iter()
        .map(|(_, c)| c["work_ms"].as_u64().unwrap())
        .sum();
    assert_eq!(total, 8_627_000, "{r}");
    assert!(cells(&r, room).is_empty(), "{r}");
    // An hour of work counts in the hour of the zone's day it starts in: 10:00Z is 15:30.
    let r = report(&hub, "period=all&tz=Asia%2FKolkata").await;
    for (hour, ms) in [(15, 1_026_000), (17, 7_201_000), (20, 400_000)] {
        assert_eq!(r["hours"][hour]["work_ms"], ms, "{r}");
    }

    // The migration's fill, over the same events.
    let migration = include_str!("../migrations/0089_usage.sql");
    let fill = &migration[migration.find("INSERT INTO session_work").unwrap()..];
    sqlx::query("DELETE FROM session_work")
        .execute(&db)
        .await
        .unwrap();
    sqlx::raw_sql(fill).execute(&db).await.unwrap();
    assert_eq!(work(&db, s).await, booked);
    assert_eq!(work(&db, room).await, vec![]);
    hub.finish().await;
}

/// A browser's old name of a zone, which Postgres need not know.
#[tokio::test]
async fn a_zone_goes_by_its_old_name() {
    let hub = TestHub::start().await;
    for period in ["day", "week", "month", "all"] {
        let old = report(&hub, &format!("period={period}&tz=Asia%2FCalcutta")).await;
        let new = report(&hub, &format!("period={period}&tz=Asia%2FKolkata")).await;
        assert_eq!(old["columns"], new["columns"], "{period}");
    }
    hub.finish().await;
}

/// An agent whose count went below zero.
#[tokio::test]
async fn a_count_no_turn_has_does_not_fail_the_report() {
    let hub = TestHub::start().await;
    let db = hub.app.db.clone();
    let user = me(&hub).await;
    let s = session(&db, user, "codex").await;
    let turn = payload("m", [1, 2, u64::MAX, 0], None);
    usage(&db, s, Utc::now(), turn).await;
    let r = report(&hub, "period=all&tz=UTC").await;
    let tokens =
        json!({"input": 1, "output": 2, "cache_read": 1_000_000_000_000u64, "cache_write": 0});
    assert_eq!(model(&r, "m")["tokens"], tokens, "{r}");
    hub.finish().await;
}

#[tokio::test]
async fn bad_parameters_are_refused() {
    let hub = TestHub::start().await;
    for q in [
        "",
        "period=week",
        "tz=UTC",
        "period=year&tz=UTC",
        "days=7&tz=UTC",
        "period=week&tz=Nowhere%2FCity",
    ] {
        let (s, v) = hub.get(&format!("/api/usage?{q}")).await;
        assert_eq!((s, v["error"].as_str()), (400, Some("bad_request")), "{q}");
    }
    hub.finish().await;
}
