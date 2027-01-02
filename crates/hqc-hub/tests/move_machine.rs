//! A session moves to another worker: the same conversation goes on, on another machine of the
//! owner's (`POST /api/sessions/{id}/move` with a `worker_id`, `hqc_move` with a `worker`). Two
//! scripted workers play the old and the new machine; the file goes through the hub's route of
//! parts as real HTTP.

mod common;

use std::{
    future::Future,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};

use common::*;
use hqc_proto::frame::{transfer_parts, MAX_TRANSFER_BYTES, TRANSFER_PART_BYTES};
use serde_json::{json, Value};
use uuid::Uuid;

const ROOT: &str = "/w";
const SRC: &str = "/w/src";
const DEST: &str = "/w/dest";
const RUNTIME: &str = "rt-0001";
const OLD_COPY: &str = "/home/a/.claude/projects/-w-src/rt-0001.jsonl";
const NEW_COPY: &str = "/home/b/.claude/projects/-w-dest/rt-0001.jsonl";

/// `hello` of a worker that moves a conversation to or from another machine.
fn caps(transfers: bool) -> Value {
    json!({"capabilities": {"claude_code": {"version": "2.1.312", "moves": true,
                                            "transfers": transfers}, "acp_agents": []}})
}

/// How a scripted worker answers a frame.
#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Ok,
    /// An `error` frame with this code.
    Error(&'static str),
    /// No answer at all.
    Silent,
}

/// What the two workers say and do.
#[derive(Clone)]
struct Script {
    /// The conversation file.
    data: Vec<u8>,
    task_list: bool,
    /// `session.transcript_size` of the old worker.
    a_path: Option<String>,
    a_held: bool,
    a_bytes: Option<u64>,
    /// And of the new one: a copy there, and its free room.
    b_path: Option<String>,
    b_free: u64,
    /// What the new worker's `fs.stat` names the folder as, as if a symlink now stood there.
    b_canonical: Option<String>,
    export: Mode,
    import: Mode,
    drop_a: Mode,
    drop_b: Mode,
    /// The new worker's answer to `session.start`.
    start_b: Mode,
    /// The session is opened in VS Code while the new worker imports.
    vscode_on_import: bool,
    /// The session is archived while the new worker imports.
    archive_on_import: bool,
    /// The session's turn opens while the old worker answers the size of the file.
    turn_on_size: bool,
    /// The old worker got `session.stop`; either worker got `session.drop_transcript`.
    stop_seen: Arc<AtomicBool>,
    drop_seen: Arc<AtomicBool>,
    sid: String,
    /// The session token of the agent on `node-a`.
    token: String,
    /// Every frame each worker got, in order.
    log: Vec<(char, Value)>,
    tid: Option<String>,
    imported: Option<Vec<u8>>,
    import_seen: Arc<AtomicBool>,
}

impl Script {
    fn new(sid: &str) -> Self {
        Self {
            data: b"{\"type\":\"user\"}\n{\"type\":\"assistant\"}\n".to_vec(),
            task_list: false,
            a_path: Some(OLD_COPY.into()),
            a_held: false,
            a_bytes: None,
            b_path: None,
            b_free: u64::MAX / 2,
            b_canonical: None,
            export: Mode::Ok,
            import: Mode::Ok,
            drop_a: Mode::Ok,
            drop_b: Mode::Ok,
            start_b: Mode::Ok,
            vscode_on_import: false,
            archive_on_import: false,
            turn_on_size: false,
            stop_seen: Arc::new(AtomicBool::new(false)),
            drop_seen: Arc::new(AtomicBool::new(false)),
            sid: sid.to_string(),
            token: String::new(),
            log: vec![],
            tid: None,
            imported: None,
            import_seen: Arc::new(AtomicBool::new(false)),
        }
    }

    /// The frames of type `ty` that worker `who` got.
    fn got(&self, who: char, ty: &str) -> Vec<&Value> {
        self.log
            .iter()
            .filter(|(w, f)| *w == who && f["type"] == ty)
            .map(|(_, f)| f)
            .collect()
    }

    /// The position in the log of the first frame of type `ty` that worker `who` got.
    fn at(&self, who: char, ty: &str) -> usize {
        self.log
            .iter()
            .position(|(w, f)| *w == who && f["type"] == ty)
            .unwrap_or_else(|| panic!("worker {who} got no {ty}: {:?}", self.log))
    }
}

fn error(code: &str) -> Value {
    json!({"code": code, "retryable": false, "message": format!("{code} said the worker"),
           "details": {"path": NEW_COPY}})
}

async fn handle(
    hub: &TestHub,
    who: char,
    w: &mut FakeWorker,
    token: &str,
    s: &mut Script,
    f: Value,
) {
    s.log.push((who, f.clone()));
    let p = f["payload"].clone();
    let url = |n: u64| {
        format!(
            "{}/worker/transfers/{}/parts/{n}",
            hub.base,
            p["transfer_id"].as_str().unwrap_or("")
        )
    };
    match f["type"].as_str().unwrap() {
        "fs.stat" | "fs.list_dirs" => {
            let (ty, mut payload) = w.fs_reply(&f);
            if who == 'b' && f["type"] == "fs.stat" {
                if let Some(c) = &s.b_canonical {
                    payload["canonical"] = c.as_str().into();
                }
            }
            w.reply(&f["id"], ty, payload).await;
        }
        "session.transcript_size" => {
            if who == 'a' && s.turn_on_size {
                sqlx::query("UPDATE sessions SET turn_open = true WHERE id = $1")
                    .bind(s.sid.parse::<Uuid>().unwrap())
                    .execute(&hub.app.db)
                    .await
                    .unwrap();
            }
            let size = if who == 'a' {
                json!({"path": s.a_path, "transcript_bytes": s.a_bytes.unwrap_or(s.data.len() as u64),
                       "folder_bytes": 7000, "held": s.a_held, "free_bytes": 1u64 << 40})
            } else {
                json!({"path": s.b_path, "transcript_bytes": 0, "folder_bytes": 0,
                       "held": false, "free_bytes": s.b_free})
            };
            w.reply(
                &f["id"],
                "result",
                json!({"request_id": p["request_id"], "transcript_size": size}),
            )
            .await;
        }
        "session.kill" => w.reply(&f["id"], "ack", json!({})).await,
        "session.stop" => {
            s.stop_seen.store(true, Ordering::SeqCst);
            w.reply(&f["id"], "ack", json!({})).await
        }
        "session.start" if who == 'b' => match s.start_b {
            Mode::Ok => w.reply(&f["id"], "ack", json!({})).await,
            Mode::Error(code) => w.reply(&f["id"], "error", error(code)).await,
            Mode::Silent => {}
        },
        "session.input" if who == 'b' => {
            let mut ack = json!({"event_id": p["event_id"]});
            if f["payload"]["quiet"] == true {
                ack["quiet"] = true.into();
            }
            w.reply(&f["id"], "ack", ack).await;
        }
        "mcp.result" => w.reply(&f["id"], "ack", json!({})).await,
        "session.export" => {
            s.tid = p["transfer_id"].as_str().map(str::to_string);
            match s.export {
                Mode::Error(code) => {
                    w.reply(&f["id"], "error", error(code)).await;
                    return;
                }
                Mode::Silent => return,
                Mode::Ok => {}
            }
            let part = p["part_bytes"].as_u64().unwrap() as usize;
            for (n, chunk) in s.data.chunks(part).enumerate() {
                let r = hub
                    .http
                    .put(url(n as u64))
                    .bearer_auth(token)
                    .header("x-hqc-bytes", s.data.len().to_string())
                    .body(chunk.to_vec())
                    .send()
                    .await
                    .unwrap();
                assert_eq!(r.status(), 200, "part {n}: {:?}", r.text().await);
            }
            let exported = json!({"bytes": s.data.len(), "sha256": "ab".repeat(32),
                                  "title": "the old title", "task_list": s.task_list});
            w.reply(
                &f["id"],
                "result",
                json!({"request_id": p["request_id"], "exported": exported}),
            )
            .await;
        }
        "session.import" => {
            s.import_seen.store(true, Ordering::SeqCst);
            if s.vscode_on_import {
                sqlx::query("UPDATE sessions SET locked_by = 'vscode' WHERE id = $1")
                    .bind(s.sid.parse::<Uuid>().unwrap())
                    .execute(&hub.app.db)
                    .await
                    .unwrap();
            }
            if s.archive_on_import {
                sqlx::query("UPDATE sessions SET archived = true WHERE id = $1")
                    .bind(s.sid.parse::<Uuid>().unwrap())
                    .execute(&hub.app.db)
                    .await
                    .unwrap();
            }
            match s.import {
                Mode::Error(code) => {
                    w.reply(&f["id"], "error", error(code)).await;
                    return;
                }
                Mode::Silent => return,
                Mode::Ok => {}
            }
            let mut got = Vec::new();
            for n in 0..transfer_parts(
                p["bytes"].as_u64().unwrap(),
                p["part_bytes"].as_u64().unwrap(),
            ) {
                let r = hub
                    .http
                    .get(url(n))
                    .bearer_auth(token)
                    .send()
                    .await
                    .unwrap();
                assert_eq!(r.status(), 200, "part {n}");
                got.extend_from_slice(&r.bytes().await.unwrap());
            }
            assert_eq!(got, s.data, "the new worker took down another file");
            s.imported = Some(got);
            w.reply(
                &f["id"],
                "result",
                json!({"request_id": p["request_id"], "imported": {"path": NEW_COPY}}),
            )
            .await;
        }
        "session.drop_transcript" => {
            s.drop_seen.store(true, Ordering::SeqCst);
            let mode = if who == 'a' { s.drop_a } else { s.drop_b };
            match mode {
                Mode::Ok => {
                    w.reply(
                        &f["id"],
                        "result",
                        json!({"request_id": p["request_id"], "dropped": {}}),
                    )
                    .await
                }
                Mode::Error(code) => w.reply(&f["id"], "error", error(code)).await,
                Mode::Silent => {}
            }
        }
        _ => {}
    }
}

/// An old worker `node-a` with the session, a new worker `node-b`, and what they do.
struct Fleet {
    a: FakeWorker,
    b: Option<FakeWorker>,
    s: Script,
    ta: String,
    tb: String,
    sid: String,
}

impl Fleet {
    /// Runs `fut` while the workers answer what the hub asks them.
    async fn pump<T>(&mut self, hub: &TestHub, fut: impl Future<Output = T>) -> T {
        tokio::pin!(fut);
        let step = Duration::from_millis(150);
        loop {
            let Fleet {
                a, b, s, ta, tb, ..
            } = self;
            tokio::select! {
                r = &mut fut => return r,
                f = a.recv_within(step) => {
                    if let Some(f) = f {
                        handle(hub, 'a', a, ta, s, f).await;
                    }
                }
                f = async {
                    match b.as_mut() {
                        Some(b) => b.recv_within(step).await,
                        None => std::future::pending().await,
                    }
                } => {
                    if let (Some(f), Some(b)) = (f, b.as_mut()) {
                        handle(hub, 'b', b, tb, s, f).await;
                    }
                }
            }
        }
    }

    /// `POST /api/sessions/{sid}/move` to `node-b`, `path` its folder there.
    async fn start(&mut self, hub: &TestHub, path: &str) -> (u16, Value) {
        let body = json!({"path": path, "worker_id": self.worker_b(hub).await});
        let sid = self.sid.clone();
        self.pump(hub, hub.post(&format!("/api/sessions/{sid}/move"), body))
            .await
    }

    async fn worker_b(&self, _hub: &TestHub) -> String {
        self.b
            .as_ref()
            .expect("node-b is connected")
            .worker_id
            .clone()
    }

    /// The session until `done` holds for it.
    async fn until(&mut self, hub: &TestHub, what: &str, done: impl Fn(&Value) -> bool) -> Value {
        let sid = self.sid.clone();
        self.pump(hub, hub.wait_session(&sid, what, done)).await
    }

    /// The move has failed or is over.
    async fn settle(&mut self, hub: &TestHub) -> Value {
        self.until(hub, "the move over", |v| {
            v["move"].is_null() || v["move"]["step"] == "failed"
        })
        .await
    }

    async fn drive_to_end(&mut self, hub: &TestHub) -> Value {
        let v = self.settle(hub).await;
        assert!(v["move"].is_null(), "{v}");
        v
    }

    /// The texts of the `n` inputs `node-b` gets; the pause shows one too many.
    async fn inputs_of_b(&mut self, hub: &TestHub, n: usize) -> Vec<String> {
        self.pump(hub, tokio::time::sleep(Duration::from_millis(700)))
            .await;
        let deadline = tokio::time::Instant::now() + WAIT;
        while self.s.got('b', "session.input").len() < n && tokio::time::Instant::now() < deadline {
            self.pump(hub, tokio::time::sleep(Duration::from_millis(20)))
                .await;
        }
        let got = self.s.got('b', "session.input");
        assert_eq!(got.len(), n, "{:?}", self.s.log);
        got.iter()
            .map(|i| i["payload"]["text"].as_str().unwrap().to_string())
            .collect()
    }
}

/// Both workers connected, the session on `node-a` (running, with a conversation), `node-b`
/// able to take it.
async fn fleet(hub: &TestHub, f: impl FnOnce(&mut Script)) -> Fleet {
    fleet_with(hub, caps(true), caps(true), f).await
}

async fn fleet_with(
    hub: &TestHub,
    a_caps: Value,
    b_caps: Value,
    f: impl FnOnce(&mut Script),
) -> Fleet {
    let (_, ta) = hub.enroll("node-a").await;
    let mut a = FakeWorker::connect(hub, &ta).await.unwrap();
    a.hello_with(ROOT, hub.boot_id, a_caps).await;
    let pid = hub.personal_project().await;
    let (s, v) = hub.add_workspace(&mut a, &pid, SRC).await;
    assert_eq!(s, 201, "{v}");
    let sid = hub.create_session("moving").await;
    let start = ack_start(&mut a, &sid).await;
    let id = a
        .send(
            "session.state",
            json!({"session_id": sid, "process_state": "running", "locked_by": "hqc"}),
        )
        .await;
    assert_eq!(a.expect("ack").await["id"], id.as_str());
    sqlx::query("UPDATE sessions SET runtime_session_id = $2 WHERE id = $1")
        .bind(sid.parse::<Uuid>().unwrap())
        .bind(RUNTIME)
        .execute(&hub.app.db)
        .await
        .unwrap();
    let (_, tb) = hub.enroll("node-b").await;
    let mut b = FakeWorker::connect(hub, &tb).await.unwrap();
    b.hello_with(ROOT, hub.boot_id, b_caps).await;
    let mut s = Script::new(&sid);
    s.token = start["payload"]["session_token"]
        .as_str()
        .unwrap()
        .to_string();
    f(&mut s);
    Fleet {
        a,
        b: Some(b),
        s,
        ta,
        tb,
        sid,
    }
}

fn systems<'a>(events: &'a [Value], code: &str) -> Vec<&'a Value> {
    events
        .iter()
        .filter(|e| e["type"] == "system" && e["payload"]["code"] == code)
        .collect()
}

/// The note to the agent: the `user.message` with `payload.moved`.
fn note(events: &[Value]) -> &Value {
    let notes: Vec<_> = events
        .iter()
        .filter(|e| {
            e["type"] == "user.message"
                && e["payload"].get("moved").is_some()
                && e["payload"]["text"]
                    .as_str()
                    .is_some_and(|t| t.contains("was moved"))
        })
        .collect();
    assert_eq!(notes.len(), 1, "{events:?}");
    notes[0]
}

/// The transfer of the move that has begun, once the hub has asked the old worker for the file.
async fn transfer_of(hub: &TestHub, f: &mut Fleet) -> String {
    f.pump(hub, async {
        loop {
            let job = hub
                .app
                .moving
                .lock()
                .unwrap()
                .values()
                .find_map(|s| match s {
                    hqc_hub::transfers::Slot::Job(j) => Some(j.clone()),
                    _ => None,
                });
            if let Some(j) = job {
                // Let the hub reach the export step.
                tokio::time::sleep(Duration::from_millis(700)).await;
                return j.transfer_id.to_string();
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await
}

/// The directory of the hub's parts of every move.
fn transfers_dir(hub: &TestHub) -> std::path::PathBuf {
    hub.app.config.artifacts.dir.join("transfers")
}

fn nothing_kept(hub: &TestHub) {
    let left: Vec<_> = std::fs::read_dir(transfers_dir(hub))
        .map(|d| d.flatten().map(|e| e.path()).collect())
        .unwrap_or_default();
    assert!(left.is_empty(), "parts left on the hub: {left:?}");
}

/// The whole move of an idle session over two parts: the checks, the stop, the file up and down
/// in two parts, the switch (worker, folder, project, feed line, empty task list, the note to
/// the agent, quiet because nothing of its work was cut), the old copy dropped, the agent
/// started on the new worker, the move over, and nothing left on the hub.
#[tokio::test]
async fn a_session_moves_to_another_worker() {
    let hub = TestHub::start().await;
    let mut f = fleet(&hub, |s| {
        s.data = vec![b'x'; TRANSFER_PART_BYTES as usize + 5];
        s.task_list = true;
    })
    .await;
    let (st, v) = f.start(&hub, DEST).await;
    assert_eq!(st, 202, "{v}");
    assert_eq!(v["move"]["to_worker"], "node-b", "{v}");
    assert_eq!(v["move"]["path"], DEST);
    assert!(
        ["waiting", "copying"].contains(&v["move"]["step"].as_str().unwrap()),
        "{v}"
    );
    let sid = f.sid.clone();
    let done = f.drive_to_end(&hub).await;
    // The note goes to the agent once it started.
    f.inputs_of_b(&hub, 1).await;
    assert_eq!(done["worker_id"], f.b.as_ref().unwrap().worker_id.as_str());
    assert!(done["paused_at"].is_null(), "{done}");
    assert_eq!(done["slug"], "moving");
    assert_ne!(done["project_id"], hub.personal_project().await);

    // The order of the steps on the old worker, and the same transfer everywhere.
    let s = &f.s;
    assert!(s.at('a', "session.transcript_size") < s.at('a', "session.kill"));
    assert!(s.at('a', "session.kill") < s.at('a', "session.export"));
    assert!(s.at('a', "session.export") < s.at('a', "session.drop_transcript"));
    let tid = s.tid.clone().unwrap();
    let drops = s.got('a', "session.drop_transcript");
    assert_eq!(drops.len(), 1);
    assert_eq!(drops[0]["payload"]["transfer_id"], tid.as_str());
    let imports = s.got('b', "session.import");
    assert_eq!(imports.len(), 1);
    let ip = &imports[0]["payload"];
    assert_eq!(ip["transfer_id"], tid.as_str());
    assert_eq!(ip["workspace_path"], DEST);
    assert_eq!(ip["runtime_session_id"], RUNTIME);
    assert_eq!(ip["bytes"], s.data.len());
    assert_eq!(ip["title"], "the old title");
    assert!(s.imported.is_some(), "the new worker took the file down");
    assert!(s.got('a', "session.input").is_empty());
    // The agent starts on the new worker, resuming the conversation, in the new folder.
    let starts = s.got('b', "session.start");
    assert_eq!(starts.len(), 1);
    assert_eq!(starts[0]["payload"]["workspace_path"], DEST);
    assert_eq!(starts[0]["payload"]["mode"], "resume");
    // The new worker is asked for the folder's repository at once.
    let rules = &f.b.as_ref().unwrap().rules;
    assert!(rules.iter().any(|r| r["payload"]["workspace_path"] == DEST));

    // The feed.
    let events = hub.events(&sid).await;
    let moved = systems(&events, "session_moved");
    assert_eq!(moved.len(), 1, "{events:?}");
    let text = moved[0]["payload"]["text"].as_str().unwrap();
    assert!(
        text.contains("node-a") && text.contains("node-b") && text.contains(DEST),
        "{text}"
    );
    assert!(systems(&events, "session_not_moved").is_empty());
    assert!(systems(&events, "transcript_not_dropped").is_empty());
    let tasks: Vec<_> = events.iter().filter(|e| e["type"] == "tasks").collect();
    assert_eq!(tasks.len(), 1, "{events:?}");
    assert_eq!(tasks[0]["payload"]["items"], json!([]));
    // The note: told once, nothing cut, so it is written into the history without a turn.
    let n = note(&events);
    assert_eq!(n["payload"]["moved"]["wake"], false);
    let text = n["payload"]["text"].as_str().unwrap();
    assert!(
        text.contains("node-a") && text.contains("node-b") && text.contains(DEST),
        "{text}"
    );
    assert!(text.contains("your address is now dest/moving"), "{text}");
    assert!(text.contains("task list stayed"), "{text}");
    assert!(text.contains("scheduled tasks"), "{text}");
    assert!(!text.contains("background commands"), "{text}");
    assert!(!text.contains("Continue the task"), "{text}");
    assert!(n["seq"].as_i64() > moved[0]["seq"].as_i64());
    let inputs = f.s.got('b', "session.input");
    assert_eq!(inputs.len(), 1, "{:?}", f.s.log);
    assert_eq!(inputs[0]["payload"]["quiet"], true);
    assert_eq!(inputs[0]["payload"]["event_id"], n["event_id"]);
    nothing_kept(&hub);
    assert!(hub.app.moving.lock().unwrap().is_empty());
    hub.finish().await;
}

/// A move of the window that cuts a turn stops it first and waits for its end before the agent
/// is killed; the note then says the move cut a step and is delivered as an ordinary input,
/// which wakes the agent. The pause the move held is gone.
#[tokio::test]
async fn a_move_that_cut_a_turn_wakes_the_agent() {
    let hub = TestHub::start().await;
    let mut f = fleet(&hub, |_| {}).await;
    let sid = f.sid.clone();
    sqlx::query("UPDATE sessions SET turn_open = true WHERE id = $1")
        .bind(sid.parse::<Uuid>().unwrap())
        .execute(&hub.app.db)
        .await
        .unwrap();
    let (st, v) = f.start(&hub, DEST).await;
    assert_eq!(st, 202, "{v}");
    // The stop reached the old worker; the turn has not ended, so nothing was killed.
    let db = hub.app.db.clone();
    let ended = async {
        tokio::time::sleep(Duration::from_millis(900)).await;
        sqlx::query("UPDATE sessions SET turn_open = false WHERE id = $1")
            .bind(sid.parse::<Uuid>().unwrap())
            .execute(&db)
            .await
            .unwrap();
    };
    let (_, v) = tokio::join!(ended, f.drive_to_end(&hub));
    assert!(v["paused_at"].is_null(), "{v}");
    f.inputs_of_b(&hub, 1).await;
    let s = &f.s;
    assert!(s.at('a', "session.stop") < s.at('a', "session.kill"));
    let events = hub.events(&sid).await;
    let n = note(&events);
    assert_eq!(n["payload"]["moved"]["wake"], true);
    assert!(n["payload"]["text"]
        .as_str()
        .unwrap()
        .contains("that was the move"));
    let inputs = f.s.got('b', "session.input");
    assert_eq!(inputs.len(), 1, "{:?}", f.s.log);
    assert!(inputs[0]["payload"].get("quiet").is_none(), "{}", inputs[0]);
    hub.finish().await;
}

/// What refuses a move before anything is done: the session stays as it is, not paused, its
/// agent not killed, nothing held on the hub, no move shown.
#[tokio::test]
async fn a_move_refused_before_it_starts_changes_nothing() {
    let hub = TestHub::start().await;
    let mut f = fleet(&hub, |_| {}).await;
    let sid = f.sid.clone();
    type Case = (&'static str, fn(&mut Script), u16, &'static str);
    let cases: Vec<Case> = vec![
        (
            "copy there",
            |s| s.b_path = Some(NEW_COPY.into()),
            409,
            "copy_exists",
        ),
        ("no room there", |s| s.b_free = 3, 409, "no_space"),
        ("held on the old one", |s| s.a_held = true, 409, "held"),
        (
            "too large",
            |s| s.a_bytes = Some(MAX_TRANSFER_BYTES + 1),
            409,
            "too_large",
        ),
        (
            "no copy on the old one",
            |s| s.a_path = None,
            409,
            "not_found",
        ),
    ];
    for (name, set, status, code) in cases {
        let before = f.s.clone();
        set(&mut f.s);
        let (st, v) = f.start(&hub, DEST).await;
        assert_eq!(
            (st, v["error"].as_str()),
            (status, Some(code)),
            "{name}: {v}"
        );
        if code == "copy_exists" {
            assert_eq!(v["path"], NEW_COPY, "{v}");
        }
        f.s = Script {
            log: f.s.log.clone(),
            ..before
        };
    }
    let (st, v) = f.start(&hub, "/w/missing-dest").await;
    assert_ne!(st, 202, "{v}");
    // No conversation yet.
    sqlx::query("UPDATE sessions SET runtime_session_id = NULL WHERE id = $1")
        .bind(sid.parse::<Uuid>().unwrap())
        .execute(&hub.app.db)
        .await
        .unwrap();
    let (st, v) = f.start(&hub, DEST).await;
    assert_eq!(
        (st, v["error"].as_str()),
        (409, Some("no_conversation")),
        "{v}"
    );
    sqlx::query("UPDATE sessions SET runtime_session_id = $2 WHERE id = $1")
        .bind(sid.parse::<Uuid>().unwrap())
        .bind(RUNTIME)
        .execute(&hub.app.db)
        .await
        .unwrap();
    // Only a Claude Code conversation is carried, whatever may move within one worker.
    sqlx::query("UPDATE sessions SET runtime = 'codex' WHERE id = $1")
        .bind(sid.parse::<Uuid>().unwrap())
        .execute(&hub.app.db)
        .await
        .unwrap();
    let (st, v) = f.start(&hub, DEST).await;
    assert_eq!((st, v["error"].as_str()), (409, Some("unavailable")), "{v}");
    assert_eq!(
        v["message"], "only a Claude Code session moves to another machine",
        "{v}"
    );
    sqlx::query("UPDATE sessions SET runtime = 'claude_code' WHERE id = $1")
        .bind(sid.parse::<Uuid>().unwrap())
        .execute(&hub.app.db)
        .await
        .unwrap();
    // The same worker is no move to another one.
    let a_id = f.a.worker_id.clone();
    let (st, v) = f
        .pump(
            &hub,
            hub.post(
                &format!("/api/sessions/{sid}/move"),
                json!({"path": DEST, "worker_id": a_id.clone()}),
            ),
        )
        .await;
    assert_ne!(st, 202, "{v}");
    f.s.log.retain(|(_, f)| f["type"] != "x");
    for ty in [
        "session.kill",
        "session.export",
        "session.import",
        "session.stop",
    ] {
        assert!(
            f.s.got('a', ty).is_empty() && f.s.got('b', ty).is_empty(),
            "{ty}"
        );
    }
    let v = hub.session(&sid).await;
    assert!(v["paused_at"].is_null() && v["move"].is_null(), "{v}");
    assert_eq!(v["worker_id"], a_id.as_str());
    nothing_kept(&hub);
    hub.finish().await;
}

/// A worker that cannot move a conversation across machines (no `transfers`), on either side,
/// is refused with its name.
#[tokio::test]
async fn a_worker_without_transfers_does_not_take_part() {
    let hub = TestHub::start().await;
    let mut f = fleet_with(&hub, caps(true), caps(false), |_| {}).await;
    let (st, v) = f.start(&hub, DEST).await;
    assert_eq!((st, v["error"].as_str()), (409, Some("unavailable")), "{v}");
    assert!(v["message"].as_str().unwrap().contains("node-b"), "{v}");
    hub.finish().await;
    let hub = TestHub::start().await;
    let mut f = fleet_with(&hub, caps(false), caps(true), |_| {}).await;
    let (st, v) = f.start(&hub, DEST).await;
    assert_eq!((st, v["error"].as_str()), (409, Some("unavailable")), "{v}");
    assert!(v["message"].as_str().unwrap().contains("node-a"), "{v}");
    hub.finish().await;
}

/// The new worker goes while the file is copied: the session stays on the old worker, paused,
/// with the line that says so; the move shows why until the client clears it; nothing is left
/// on the hub; no `session_moved` anywhere.
#[tokio::test]
async fn a_copy_cut_by_the_new_worker_leaves_the_session_on_the_old_one() {
    let hub = TestHub::start().await;
    let mut f = fleet(&hub, |s| s.import = Mode::Silent).await;
    let sid = f.sid.clone();
    let (st, v) = f.start(&hub, DEST).await;
    assert_eq!(st, 202, "{v}");
    let seen = f.s.import_seen.clone();
    f.pump(&hub, async {
        while !seen.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    f.b.take().unwrap().close().await;
    let v = f.settle(&hub).await;
    assert_eq!(v["move"]["step"], "failed", "{v}");
    assert_eq!(v["move"]["failed_at"], "copying");
    assert!(
        v["move"]["error"].as_str().unwrap().contains("node-b"),
        "{v}"
    );
    assert!(!v["paused_at"].is_null(), "{v}");
    assert_eq!(v["worker_id"], f.a.worker_id.as_str());
    let events = hub.events(&sid).await;
    let lines = systems(&events, "session_not_moved");
    assert_eq!(lines.len(), 1, "{events:?}");
    assert!(lines[0]["payload"]["text"]
        .as_str()
        .unwrap()
        .contains("node-b"));
    assert!(systems(&events, "session_moved").is_empty());
    nothing_kept(&hub);
    // The move that failed holds nothing: the client clears it, and a resume works.
    assert_eq!(hub.delete(&format!("/api/sessions/{sid}/move")).await, 204);
    assert!(hub.session(&sid).await["move"].is_null());
    hub.finish().await;
}

/// The new worker refuses the import: it is told to drop what it may have put down, the old one
/// keeps the session, and when the new one does not confirm the drop the feed says where its copy
/// is.
#[tokio::test]
async fn a_refused_import_is_dropped_on_the_new_worker() {
    let hub = TestHub::start().await;
    let mut f = fleet(&hub, |s| s.import = Mode::Error("no_space")).await;
    let sid = f.sid.clone();
    let (st, v) = f.start(&hub, DEST).await;
    assert_eq!(st, 202, "{v}");
    let v = f.settle(&hub).await;
    assert_eq!(v["move"]["step"], "failed", "{v}");
    assert_eq!(f.s.got('b', "session.drop_transcript").len(), 1);
    assert!(f.s.got('a', "session.drop_transcript").is_empty());
    assert_eq!(v["worker_id"], f.a.worker_id.as_str());
    assert!(!v["paused_at"].is_null());
    let events = hub.events(&sid).await;
    assert!(
        systems(&events, "transcript_not_dropped").is_empty(),
        "{events:?}"
    );
    nothing_kept(&hub);
    hub.finish().await;
}

/// The session was opened in VS Code while the copy went on: the switch refuses, the new worker
/// drops its copy, and when it cannot the feed names the worker and the path of the copy it keeps.
#[tokio::test]
async fn a_session_opened_in_vscode_meanwhile_is_not_switched() {
    let hub = TestHub::start().await;
    let mut f = fleet(&hub, |s| {
        s.vscode_on_import = true;
        s.drop_b = Mode::Error("held");
    })
    .await;
    let sid = f.sid.clone();
    let (st, v) = f.start(&hub, DEST).await;
    assert_eq!(st, 202, "{v}");
    let v = f.settle(&hub).await;
    assert_eq!(v["move"]["step"], "failed", "{v}");
    assert!(
        v["move"]["error"].as_str().unwrap().contains("VS Code"),
        "{v}"
    );
    assert_eq!(v["worker_id"], f.a.worker_id.as_str());
    assert_eq!(f.s.got('b', "session.drop_transcript").len(), 1);
    let events = hub.events(&sid).await;
    let lines = systems(&events, "transcript_not_dropped");
    assert_eq!(lines.len(), 1, "{events:?}");
    let text = lines[0]["payload"]["text"].as_str().unwrap();
    assert!(text.contains("node-b") && text.contains(NEW_COPY), "{text}");
    assert!(systems(&events, "session_moved").is_empty());
    hub.finish().await;
}

/// The old worker cannot delete its copy after the switch: the move is over and the session is
/// the new worker's; the feed says where the old copy is and why; the hub asked once and does
/// not ask again. A silent worker is the same, after the wait for its answer.
#[tokio::test]
async fn an_old_copy_that_stays_is_told_once() {
    for (mode, why) in [
        (Mode::Error("held"), "held said the worker"),
        (Mode::Silent, "did not answer"),
    ] {
        let hub = TestHub::start().await;
        let mut f = fleet(&hub, |s| s.drop_a = mode).await;
        let sid = f.sid.clone();
        let (st, v) = f.start(&hub, DEST).await;
        assert_eq!(st, 202, "{v}");
        let v = f.drive_to_end(&hub).await;
        assert_eq!(v["worker_id"], f.b.as_ref().unwrap().worker_id.as_str());
        let events = f
            .pump(&hub, async {
                loop {
                    let e = hub.events(&sid).await;
                    if !systems(&e, "transcript_not_dropped").is_empty() {
                        return e;
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            })
            .await;
        let lines = systems(&events, "transcript_not_dropped");
        assert_eq!(lines.len(), 1, "{events:?}");
        let text = lines[0]["payload"]["text"].as_str().unwrap();
        assert!(
            text.contains("node-a") && text.contains(OLD_COPY) && text.contains(why),
            "{text}"
        );
        f.pump(&hub, tokio::time::sleep(Duration::from_millis(600)))
            .await;
        assert_eq!(
            f.s.got('a', "session.drop_transcript").len(),
            1,
            "no second try"
        );
        assert_eq!(systems(&hub.events(&sid).await, "session_moved").len(), 1);
        hub.finish().await;
    }
}

/// While a move is under way the session is held in it: pause, resume, restart, fork, another
/// move and clearing the move are `409 moving`. Once it has failed they work again.
#[tokio::test]
async fn a_session_in_a_move_is_held_in_it() {
    let hub = TestHub::start().await;
    let mut f = fleet(&hub, |s| s.import = Mode::Silent).await;
    let sid = f.sid.clone();
    let (st, v) = f.start(&hub, DEST).await;
    assert_eq!(st, 202, "{v}");
    let seen = f.s.import_seen.clone();
    f.pump(&hub, async {
        while !seen.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    let v = hub.session(&sid).await;
    assert_eq!(v["move"]["step"], "copying", "{v}");
    // Both legs count: the file is up, the new worker has not taken any of it down.
    let len = f.s.data.len() as u64;
    assert_eq!(v["move"]["bytes_done"], len, "{v}");
    assert_eq!(v["move"]["bytes_total"], 2 * len, "{v}");
    let b = f.b.as_ref().unwrap().worker_id.clone();
    for path in ["pause", "resume", "restart"] {
        let (st, v) = hub
            .post(&format!("/api/sessions/{sid}/{path}"), json!({}))
            .await;
        assert_eq!(
            (st, v["error"].as_str()),
            (409, Some("moving")),
            "{path}: {v}"
        );
    }
    let e = hub.events(&sid).await;
    let (st, v) = hub
        .post(
            &format!("/api/sessions/{sid}/fork"),
            json!({"event_id": e.first().map_or(Value::Null, |e| e["event_id"].clone())}),
        )
        .await;
    assert_eq!(
        (st, v["error"].as_str()),
        (409, Some("moving")),
        "fork: {v}"
    );
    let (st, v) = hub
        .post(
            &format!("/api/sessions/{sid}/move"),
            json!({"path": DEST, "worker_id": b}),
        )
        .await;
    assert_eq!(
        (st, v["error"].as_str()),
        (409, Some("moving")),
        "move: {v}"
    );
    assert_eq!(hub.delete(&format!("/api/sessions/{sid}/move")).await, 409);
    // The move fails; the session answers again.
    f.b.take().unwrap().close().await;
    let v = f.settle(&hub).await;
    assert_eq!(v["move"]["step"], "failed");
    let (st, v) = hub
        .post(&format!("/api/sessions/{sid}/resume"), json!({}))
        .await;
    assert_eq!(st, 200, "{v}");
    hub.finish().await;
}

/// `GET .../move/size` tells what a move carries: the file, and the folder next to it that does
/// not go and is deleted.
#[tokio::test]
async fn the_size_of_a_move_is_asked_of_the_old_worker() {
    let hub = TestHub::start().await;
    let mut f = fleet(&hub, |_| {}).await;
    let sid = f.sid.clone();
    let (st, v) = f
        .pump(&hub, hub.get(&format!("/api/sessions/{sid}/move/size")))
        .await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["transcript_bytes"], f.s.data.len());
    assert_eq!(v["folder_bytes"], 7000);
    f.s.a_path = None;
    let (st, v) = f
        .pump(&hub, hub.get(&format!("/api/sessions/{sid}/move/size")))
        .await;
    assert_eq!((st, v["error"].as_str()), (409, Some("not_found")), "{v}");
    hub.finish().await;
}

/// The route of parts takes only what a move expects: the old worker puts, the new one gets, each
/// with its own token and only in its turn; a part of the wrong length, a part that is not one of
/// the file, a file over the cap and a part that stalls are refused, and a part put again replaces
/// the first.
#[tokio::test]
async fn the_route_of_parts_takes_only_what_a_move_expects() {
    let hub = TestHub::start().await;
    let mut f = fleet(&hub, |s| s.export = Mode::Silent).await;
    let (st, v) = f.start(&hub, DEST).await;
    assert_eq!(st, 202, "{v}");
    let tid = transfer_of(&hub, &mut f).await;
    let url = |n: u64| format!("{}/worker/transfers/{tid}/parts/{n}", hub.base);
    let put = |n: u64, total: u64, body: Vec<u8>, token: &str| {
        hub.http
            .put(url(n))
            .bearer_auth(token.to_string())
            .header("x-hqc-bytes", total.to_string())
            .body(body)
            .send()
    };
    let (ta, tb) = (f.ta.clone(), f.tb.clone());
    // Whose turn it is.
    assert_eq!(put(0, 10, vec![1; 10], &tb).await.unwrap().status(), 404);
    assert_eq!(
        hub.http
            .get(url(0))
            .bearer_auth(&ta)
            .send()
            .await
            .unwrap()
            .status(),
        404
    );
    assert_eq!(hub.http.get(url(0)).send().await.unwrap().status(), 401);
    assert_eq!(
        hub.http
            .put(url(0))
            .body("x")
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    // What a part may be.
    assert_eq!(
        put(0, MAX_TRANSFER_BYTES + 1, vec![1; 10], &ta)
            .await
            .unwrap()
            .status(),
        413
    );
    assert_eq!(put(0, 100, vec![1; 50], &ta).await.unwrap().status(), 400);
    assert_eq!(put(1, 100, vec![1; 100], &ta).await.unwrap().status(), 400);
    assert_eq!(
        hub.http
            .put(url(0))
            .bearer_auth(&ta)
            .body("x")
            .send()
            .await
            .unwrap()
            .status(),
        400,
        "no size of the file"
    );
    assert_eq!(put(0, 10, vec![1; 11], &ta).await.unwrap().status(), 400);
    // A part that did not get through leaves no file of it: one longer than it said, sent with no
    // length up front so that the hub has begun writing it.
    let unfinished = || {
        std::fs::read_dir(transfers_dir(&hub).join(&tid))
            .map(|d| {
                d.filter_map(|e| e.ok())
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .filter(|n| n.ends_with(".part"))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    };
    let longer = reqwest::Body::wrap_stream(futures_util::stream::iter([
        Ok::<Vec<u8>, std::io::Error>(vec![1; 6]),
        Ok(vec![1; 5]),
    ]));
    let r = hub
        .http
        .put(url(0))
        .bearer_auth(&ta)
        .header("x-hqc-bytes", "10")
        .body(longer)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 400);
    assert!(
        transfers_dir(&hub).join(&tid).exists(),
        "the hub began the part"
    );
    assert_eq!(unfinished(), Vec::<String>::new());
    // A part put again replaces the first; the size of the file stays the first one's.
    assert_eq!(put(0, 10, vec![1; 10], &ta).await.unwrap().status(), 200);
    assert_eq!(put(0, 10, vec![2; 10], &ta).await.unwrap().status(), 200);
    assert_eq!(put(0, 11, vec![2; 11], &ta).await.unwrap().status(), 400);
    let kept = std::fs::read(transfers_dir(&hub).join(&tid).join("0")).unwrap();
    assert_eq!(kept, vec![2; 10]);
    // A part that stops in the middle of its body is dropped.
    use futures_util::StreamExt;
    let body = reqwest::Body::wrap_stream(
        futures_util::stream::once(async { Ok::<Vec<u8>, std::io::Error>(vec![9; 5]) })
            .chain(futures_util::stream::pending()),
    );
    let r = hub
        .http
        .put(url(0))
        .bearer_auth(&ta)
        .header("x-hqc-bytes", "10")
        .body(body)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 409);
    assert_eq!(unfinished(), Vec::<String>::new());
    // The size the first part said is not changed by another file's.
    assert_eq!(
        std::fs::read(transfers_dir(&hub).join(&tid).join("0")).unwrap(),
        vec![2; 10]
    );
    hub.finish().await;
}

/// A part that is coming when its move fails is refused at its next piece, and the folder of the
/// parts that the failure removed is not left made again.
#[tokio::test]
async fn a_part_coming_as_the_move_fails_is_refused_at_its_next_piece() {
    let hub = TestHub::start().await;
    let mut f = fleet(&hub, |s| s.export = Mode::Silent).await;
    let (st, v) = f.start(&hub, DEST).await;
    assert_eq!(st, 202, "{v}");
    let tid = transfer_of(&hub, &mut f).await;
    let dir = transfers_dir(&hub).join(&tid);
    // Part 0 of a 1000-byte file comes a byte every 200 ms, quicker than the part's stall, for
    // as long as the hub reads it.
    let (tx, rx) = tokio::sync::mpsc::channel::<Vec<u8>>(1);
    let body = reqwest::Body::wrap_stream(futures_util::stream::unfold(rx, |mut rx| async {
        rx.recv().await.map(|b| (Ok::<_, std::io::Error>(b), rx))
    }));
    tokio::spawn(async move {
        while tx.send(vec![1]).await.is_ok() {
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    });
    let put = tokio::spawn(
        hub.http
            .put(format!("{}/worker/transfers/{tid}/parts/0", hub.base))
            .bearer_auth(f.ta.clone())
            .header("x-hqc-bytes", "1000")
            .body(body)
            .send(),
    );
    let began = tokio::time::timeout(Duration::from_secs(10), async {
        while !dir.join("0.part").exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    assert!(began.is_ok(), "the hub did not begin the part");
    // The old worker goes: the move fails and removes the parts.
    let Fleet { a, b: _b, sid, .. } = f;
    a.close().await;
    let v = hub
        .wait_session(&sid, "the move failed", |v| v["move"]["step"] == "failed")
        .await;
    assert_eq!(v["move"]["step"], "failed", "{v}");
    let answer = tokio::time::timeout(Duration::from_secs(20), put)
        .await
        .expect("the part was not refused while it came")
        .unwrap()
        .unwrap();
    assert_eq!(answer.status(), 404);
    assert!(!dir.exists(), "{dir:?}");
    hub.finish().await;
}

/// A hub that starts again forgets the moves of the process before: what they carried is gone.
#[tokio::test]
async fn a_hub_that_starts_removes_the_parts_of_earlier_moves() {
    let hub = TestHub::start().await;
    let dir = transfers_dir(&hub).join(Uuid::now_v7().to_string());
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("0"), b"left").unwrap();
    let again = hub.restart().await;
    assert!(!dir.exists(), "{dir:?}");
    nothing_kept(&again);
    again.finish().await;
}

// ---------------------------------------------------------------- hqc_move from the agent

/// An owner's input in the session on `node-a`, which opens the agent's turn: the `event_id` of
/// that input.
async fn agent_turn(hub: &TestHub, f: &mut Fleet) -> Value {
    let sid = f.sid.clone();
    let (s, v) = hub
        .post(
            &format!("/api/sessions/{sid}/input"),
            json!({"text": "move this to node-b"}),
        )
        .await;
    assert_eq!(s, 201, "{v}");
    let input = f.a.expect("session.input").await;
    f.a.reply(
        &input["id"],
        "ack",
        json!({"event_id": input["payload"]["event_id"]}),
    )
    .await;
    input["payload"]["event_id"].clone()
}

/// `hqc_move` to `node-b` from the agent, and the card it raises: the request id. The call is
/// deferred, so the old worker's `mcp.call` is acked; the pump answers the hub meanwhile.
async fn call_move_across(hub: &TestHub, f: &mut Fleet, turn: &Value) -> String {
    let rid = Uuid::now_v7().to_string();
    f.a.send(
        "mcp.call",
        json!({"request_id": rid, "session_token": f.s.token, "tool": "hqc_move",
               "args": {"path": DEST, "worker": "node-b"}, "turn_input": turn}),
    )
    .await;
    let sid = f.sid.clone();
    f.pump(hub, async {
        loop {
            let e = hub.events(&sid).await;
            if e.iter().any(|e| {
                e["type"] == "approval.request" && e["payload"]["request_id"] == rid.as_str()
            }) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await;
    rid
}

fn mcp_results<'a>(f: &'a Fleet, rid: &str) -> Vec<&'a Value> {
    f.s.got('a', "mcp.result")
        .into_iter()
        .filter(|r| r["payload"]["request_id"] == rid)
        .collect()
}

/// The agent asks for a move to another machine: the owner's card says where and what goes, the
/// owner allows it once, the call is answered at once with `after_turn`, and the move starts only
/// when the agent's turn ends, with nothing stopped. The note then wakes the agent: an ordinary
/// input, in the chain of the call.
#[tokio::test]
async fn the_agent_moves_itself_to_another_worker() {
    let hub = TestHub::start().await;
    let mut f = fleet(&hub, |_| {}).await;
    let sid = f.sid.clone();
    let turn = agent_turn(&hub, &mut f).await;
    let rid = call_move_across(&hub, &mut f, &turn).await;
    let events = hub.events(&sid).await;
    let card = events
        .iter()
        .find(|e| e["type"] == "approval.request")
        .unwrap();
    let d = card["payload"]["description"].as_str().unwrap();
    assert!(
        d.contains("node-a") && d.contains("node-b") && d.contains(DEST),
        "{d}"
    );
    let options: Vec<&str> = card["payload"]["options"]
        .as_array()
        .unwrap()
        .iter()
        .map(|o| o["id"].as_str().unwrap())
        .collect();
    assert_eq!(options, ["once", "deny"]);
    assert!(f.s.got('a', "session.kill").is_empty());
    // Allowed once: the call is answered and the turn is waited for.
    let (st, v) = f
        .pump(
            &hub,
            hub.post(
                &format!("/api/sessions/{sid}/requests/{rid}"),
                json!({"option_id": "once"}),
            ),
        )
        .await;
    assert_eq!(st, 200, "{v}");
    f.pump(&hub, tokio::time::sleep(Duration::from_millis(900)))
        .await;
    let got = mcp_results(&f, &rid);
    assert_eq!(got.len(), 1, "{:?}", f.s.log);
    assert_eq!(
        got[0]["payload"]["result"]["after_turn"], true,
        "{}",
        got[0]
    );
    assert_eq!(got[0]["payload"]["result"]["worker"], "node-b");
    assert_eq!(got[0]["payload"]["result"]["path"], DEST);
    // The slug in the new project is chosen at the switch: the call's result names no address.
    assert!(
        got[0]["payload"]["result"].get("address").is_none(),
        "{}",
        got[0]
    );
    // The turn runs on: nothing is stopped or killed.
    assert!(f.s.got('a', "session.kill").is_empty() && f.s.got('a', "session.stop").is_empty());
    assert_eq!(hub.session(&sid).await["move"]["step"], "waiting");
    // The turn ends.
    sqlx::query("UPDATE sessions SET turn_open = false WHERE id = $1")
        .bind(sid.parse::<Uuid>().unwrap())
        .execute(&hub.app.db)
        .await
        .unwrap();
    let v = f.drive_to_end(&hub).await;
    assert_eq!(v["worker_id"], f.b.as_ref().unwrap().worker_id.as_str());
    assert!(f.s.got('a', "session.stop").is_empty());
    f.inputs_of_b(&hub, 1).await;
    let events = hub.events(&sid).await;
    let n = note(&events);
    assert_eq!(n["payload"]["moved"]["wake"], true);
    assert_eq!(n["chain"]["hops"], 1, "{n}");
    let inputs = f.s.got('b', "session.input");
    assert_eq!(inputs.len(), 1, "{:?}", f.s.log);
    assert!(inputs[0]["payload"].get("quiet").is_none());
    assert!(inputs[0]["payload"]["peer"].is_null());
    let text = n["payload"]["text"].as_str().unwrap();
    assert!(text.contains("Continue the task"), "{text}");
    hub.finish().await;
}

/// The owner denies: the call gets an error, nothing starts, nothing is paused, nothing is held.
#[tokio::test]
async fn the_owner_denies_a_move_to_another_worker() {
    let hub = TestHub::start().await;
    let mut f = fleet(&hub, |_| {}).await;
    let sid = f.sid.clone();
    let turn = agent_turn(&hub, &mut f).await;
    let rid = call_move_across(&hub, &mut f, &turn).await;
    let (st, v) = hub
        .post(
            &format!("/api/sessions/{sid}/requests/{rid}"),
            json!({"option_id": "deny"}),
        )
        .await;
    assert_eq!(st, 200, "{v}");
    f.pump(&hub, tokio::time::sleep(Duration::from_millis(700)))
        .await;
    let got = mcp_results(&f, &rid);
    assert_eq!(got.len(), 1, "{:?}", f.s.log);
    assert!(got[0]["payload"]["error"].is_object(), "{}", got[0]);
    for ty in ["session.kill", "session.export", "session.stop"] {
        assert!(f.s.got('a', ty).is_empty(), "{ty}");
    }
    let v = hub.session(&sid).await;
    assert!(v["move"].is_null() && v["paused_at"].is_null(), "{v}");
    assert!(hub.app.moving.lock().unwrap().is_empty());
    hub.finish().await;
}

/// The agent's move lands only in the folder on the owner's card: one the new worker names
/// otherwise by the time the owner allows it (a symlink put there meanwhile) is refused, and
/// nothing starts.
#[tokio::test]
async fn an_agent_move_lands_only_in_the_folder_on_its_card() {
    let hub = TestHub::start().await;
    let mut f = fleet(&hub, |_| {}).await;
    let sid = f.sid.clone();
    let turn = agent_turn(&hub, &mut f).await;
    let rid = call_move_across(&hub, &mut f, &turn).await;
    f.s.b_canonical = Some(format!("{DEST}-elsewhere"));
    let (st, v) = f
        .pump(
            &hub,
            hub.post(
                &format!("/api/sessions/{sid}/requests/{rid}"),
                json!({"option_id": "once"}),
            ),
        )
        .await;
    assert_eq!(st, 200, "{v}");
    f.pump(&hub, tokio::time::sleep(Duration::from_millis(700)))
        .await;
    let got = mcp_results(&f, &rid);
    assert_eq!(got.len(), 1, "{:?}", f.s.log);
    let e = got[0]["payload"]["error"].to_string();
    assert!(e.contains("not the folder the move was decided on"), "{e}");
    for ty in ["session.kill", "session.export", "session.stop"] {
        assert!(f.s.got('a', ty).is_empty(), "{ty}");
    }
    let v = hub.session(&sid).await;
    assert!(v["move"].is_null() && v["paused_at"].is_null(), "{v}");
    assert!(hub.app.moving.lock().unwrap().is_empty());
    hub.finish().await;
}

/// Nothing but the owner's answer opens the card of a move across machines: the session's
/// `auto_approve` answers approvals, not this.
#[tokio::test]
async fn auto_approve_does_not_answer_a_move_to_another_worker() {
    let hub = TestHub::start().await;
    let mut f = fleet(&hub, |_| {}).await;
    let sid = f.sid.clone();
    sqlx::query("UPDATE sessions SET auto_approve = true WHERE id = $1")
        .bind(sid.parse::<Uuid>().unwrap())
        .execute(&hub.app.db)
        .await
        .unwrap();
    let turn = agent_turn(&hub, &mut f).await;
    let rid = call_move_across(&hub, &mut f, &turn).await;
    f.pump(&hub, tokio::time::sleep(Duration::from_millis(700)))
        .await;
    let open: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pending_requests
         WHERE session_id = $1 AND kind = 'move' AND closed_at IS NULL",
    )
    .bind(sid.parse::<Uuid>().unwrap())
    .fetch_one(&hub.app.db)
    .await
    .unwrap();
    assert_eq!(open, 1);
    assert!(mcp_results(&f, &rid).is_empty());
    assert!(f.s.got('a', "session.kill").is_empty() && hub.app.moving.lock().unwrap().is_empty());
    hub.finish().await;
}

/// The owner allowed a move across machines and the hub stopped before it began: it does not start
/// on its own after the restart (the check was of the old moment) and the call is told to ask
/// again.
#[tokio::test]
async fn an_allowed_move_across_machines_is_asked_again_after_a_hub_restart() {
    let hub = TestHub::start().await;
    let mut f = fleet(&hub, |_| {}).await;
    let sid = f.sid.clone();
    let turn = agent_turn(&hub, &mut f).await;
    let rid = call_move_across(&hub, &mut f, &turn).await;
    let session = hqc_hub::db::session(&hub.app.db, sid.parse().unwrap())
        .await
        .unwrap()
        .unwrap();
    hqc_hub::events::store_hub_event(
        &hub.app,
        &session,
        hqc_hub::events::user_author(session.owner_id),
        "approval.response",
        json!({"request_id": rid, "option_id": "once", "by": session.owner_id.to_string()}),
        None,
        None,
    )
    .await
    .unwrap();
    let row_id: Uuid = sqlx::query_scalar(
        "SELECT id FROM pending_requests WHERE kind = 'move' AND request_id = $1",
    )
    .bind(&rid)
    .fetch_one(&hub.app.db)
    .await
    .unwrap();
    assert!(
        hqc_hub::db::close_allowed(&hub.app.db, row_id, session.owner_id)
            .await
            .unwrap()
    );
    let ta = f.ta.clone();
    f.a.close().await;
    if let Some(b) = f.b.take() {
        b.close().await;
    }
    hub.wait_session(&sid, "worker_offline", |v| v["state"] == "worker_offline")
        .await;
    let hub = hub.restart().await;
    let mut a = FakeWorker::connect(&hub, &ta).await.unwrap();
    a.hello_with(ROOT, hub.boot_id, caps(true)).await;
    let result = loop {
        let m = a.recv().await;
        match m["type"].as_str().unwrap() {
            "mcp.result" => {
                a.reply(&m["id"], "ack", json!({})).await;
                break m;
            }
            "fs.stat" => {
                let (ty, payload) = a.fs_reply(&m);
                a.reply(&m["id"], ty, payload).await;
            }
            _ => {}
        }
    };
    assert_eq!(result["payload"]["request_id"], rid.as_str());
    let msg = result["payload"]["error"]["message"].as_str().unwrap();
    assert!(
        msg.contains("hub restarted") && msg.contains("ask again"),
        "{msg}"
    );
    a.expect_silence(Duration::from_millis(500)).await;
    assert!(hub.app.moving.lock().unwrap().is_empty());
    hub.finish().await;
}

/// The agent does not start on the new worker: the session is the new worker's all the same, the
/// move shows why and what to do until the client clears it.
#[tokio::test]
async fn an_agent_that_does_not_start_on_the_new_worker_fails_the_move_at_the_start() {
    let hub = TestHub::start().await;
    let mut f = fleet(&hub, |s| s.start_b = Mode::Error("invalid_frame")).await;
    let sid = f.sid.clone();
    let (st, v) = f.start(&hub, DEST).await;
    assert_eq!(st, 202, "{v}");
    let v = f.settle(&hub).await;
    assert_eq!(v["move"]["step"], "failed", "{v}");
    assert_eq!(v["move"]["failed_at"], "starting");
    assert!(
        v["move"]["error"]
            .as_str()
            .unwrap()
            .ends_with("fix it and press Retry"),
        "{v}"
    );
    assert_eq!(v["worker_id"], f.b.as_ref().unwrap().worker_id.as_str());
    let events = hub.events(&sid).await;
    assert_eq!(systems(&events, "session_moved").len(), 1);
    assert_eq!(hub.delete(&format!("/api/sessions/{sid}/move")).await, 204);
    hub.finish().await;
}

/// A session paused before the move stays paused after it: the agent is not started, the note
/// waits for the resume.
#[tokio::test]
async fn a_paused_session_stays_paused_after_the_move() {
    let hub = TestHub::start().await;
    let mut f = fleet(&hub, |_| {}).await;
    let sid = f.sid.clone();
    let (st, v) = f
        .pump(
            &hub,
            hub.post(&format!("/api/sessions/{sid}/pause"), json!({})),
        )
        .await;
    assert_eq!(st, 200, "{v}");
    let (st, v) = f.start(&hub, DEST).await;
    assert_eq!(st, 202, "{v}");
    let v = f.drive_to_end(&hub).await;
    f.pump(&hub, tokio::time::sleep(Duration::from_millis(700)))
        .await;
    assert!(!v["paused_at"].is_null(), "{v}");
    assert_eq!(v["worker_id"], f.b.as_ref().unwrap().worker_id.as_str());
    assert!(f.s.got('b', "session.start").is_empty(), "{:?}", f.s.log);
    assert!(f.s.got('b', "session.input").is_empty());
    assert_eq!(
        note(&hub.events(&sid).await)["payload"]["moved"]["wake"],
        false
    );
    hub.finish().await;
}

/// The server process of transaction `tx`.
async fn backend(tx: &mut sqlx::Transaction<'_, sqlx::Postgres>) -> i32 {
    sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut **tx)
        .await
        .unwrap()
}

/// How many server processes wait behind process `pid`, or behind one that waits on it.
async fn behind(db: &sqlx::PgPool, pid: i32) -> i64 {
    sqlx::query_scalar(
        "WITH w AS (SELECT pid FROM pg_stat_activity WHERE $1 = ANY(pg_blocking_pids(pid)))
         SELECT count(*) FROM pg_stat_activity a
         WHERE $1 = ANY(pg_blocking_pids(a.pid))
            OR EXISTS (SELECT 1 FROM w WHERE w.pid = ANY(pg_blocking_pids(a.pid)))",
    )
    .bind(pid)
    .fetch_one(db)
    .await
    .unwrap()
}

/// A resume that comes just as a move begins does not undo the move's pause: whichever of the two
/// takes the session's row first, the resume that finds the move under way is refused, and the
/// session, paused before, stays paused through the move.
#[tokio::test]
async fn a_resume_as_a_move_begins_leaves_the_session_paused() {
    let hub = TestHub::start().await;
    let mut f = fleet(&hub, |_| {}).await;
    let sid = f.sid.clone();
    let id: Uuid = sid.parse().unwrap();
    let (st, v) = f
        .pump(
            &hub,
            hub.post(&format!("/api/sessions/{sid}/pause"), json!({})),
        )
        .await;
    assert_eq!(st, 200, "{v}");
    let b = f.worker_b(&hub).await;
    // The test holds the session's row, so both requests get to it and wait: the resume first.
    let db = hub.app.db.clone();
    let mut held = db.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM sessions WHERE id = $1 FOR UPDATE")
        .bind(id)
        .execute(&mut *held)
        .await
        .unwrap();
    let pid = backend(&mut held).await;
    let (resume_path, move_path) = (
        format!("/api/sessions/{sid}/resume"),
        format!("/api/sessions/{sid}/move"),
    );
    let resume = hub.post(&resume_path, json!({}));
    let begin = hub.post(&move_path, json!({"path": DEST, "worker_id": b}));
    let ((rs, rv), (ms, mv)) = f
        .pump(&hub, async {
            tokio::pin!(resume, begin);
            let tick = Duration::from_millis(20);
            loop {
                tokio::select! {
                    r = &mut resume => panic!("the resume did not wait for the row: {r:?}"),
                    () = tokio::time::sleep(tick) => if behind(&db, pid).await >= 1 { break; }
                }
            }
            // The move has taken its place and waits for the row too; a move that paused without
            // waiting for it has answered.
            let mut began = None;
            loop {
                tokio::select! {
                    r = &mut begin, if began.is_none() => began = Some(r),
                    () = tokio::time::sleep(tick) => {
                        if began.is_some() || behind(&db, pid).await >= 2 {
                            break;
                        }
                    }
                }
            }
            held.commit().await.unwrap();
            let resumed = resume.await;
            let began = match began {
                Some(r) => r,
                None => begin.await,
            };
            (resumed, began)
        })
        .await;
    assert_eq!(ms, 202, "{mv}");
    assert_eq!(
        (rs, rv["error"].as_str()),
        (409, Some("moving")),
        "the resume: {rv}"
    );
    let v = f.drive_to_end(&hub).await;
    f.pump(&hub, tokio::time::sleep(Duration::from_millis(700)))
        .await;
    assert!(!v["paused_at"].is_null(), "{v}");
    assert_eq!(v["worker_id"], f.b.as_ref().unwrap().worker_id.as_str());
    assert!(f.s.got('b', "session.start").is_empty(), "{:?}", f.s.log);
    assert!(f.s.got('b', "session.input").is_empty());
    hub.finish().await;
}

/// A move that begins while a resume holds the session's row waits for the resume: the pause the
/// resume clears, the move takes again, and the session's input waits on the hub while it goes on.
#[tokio::test]
async fn a_move_that_begins_during_a_resume_pauses_the_session_again() {
    let hub = TestHub::start().await;
    let mut f = fleet(&hub, |_| {}).await;
    let sid = f.sid.clone();
    let id: Uuid = sid.parse().unwrap();
    let (st, v) = f
        .pump(
            &hub,
            hub.post(&format!("/api/sessions/{sid}/pause"), json!({})),
        )
        .await;
    assert_eq!(st, 200, "{v}");
    let b = f.worker_b(&hub).await;
    // What a resume writes under the row's lock, not committed yet.
    let db = hub.app.db.clone();
    let mut resuming = db.begin().await.unwrap();
    sqlx::query("UPDATE sessions SET paused_at = NULL, pause_cut_turn = false WHERE id = $1")
        .bind(id)
        .execute(&mut *resuming)
        .await
        .unwrap();
    let pid = backend(&mut resuming).await;
    let move_path = format!("/api/sessions/{sid}/move");
    let begin = hub.post(&move_path, json!({"path": DEST, "worker_id": b}));
    let (ms, mv) = f
        .pump(&hub, async {
            tokio::pin!(begin);
            let tick = Duration::from_millis(20);
            // The move waits for the row; one that does not has answered on the old pause.
            let mut began = None;
            loop {
                tokio::select! {
                    r = &mut begin, if began.is_none() => began = Some(r),
                    () = tokio::time::sleep(tick) => {
                        if began.is_some() || behind(&db, pid).await >= 1 {
                            break;
                        }
                    }
                }
            }
            resuming.commit().await.unwrap();
            match began {
                Some(r) => r,
                None => begin.await,
            }
        })
        .await;
    assert_eq!(ms, 202, "{mv}");
    let paused: bool =
        sqlx::query_scalar("SELECT paused_at IS NOT NULL FROM sessions WHERE id = $1")
            .bind(id)
            .fetch_one(&hub.app.db)
            .await
            .unwrap();
    assert!(paused, "the move goes on with the session's input not held");
    f.drive_to_end(&hub).await;
    hub.finish().await;
}

/// Subagents or background tasks running at the move are stopped by it: the note says so, and it
/// wakes the agent.
#[tokio::test]
async fn background_work_stopped_by_a_move_is_told_and_wakes_the_agent() {
    let hub = TestHub::start().await;
    let mut f = fleet(&hub, |_| {}).await;
    let sid = f.sid.clone();
    sqlx::query("UPDATE sessions SET background_tasks = 1 WHERE id = $1")
        .bind(sid.parse::<Uuid>().unwrap())
        .execute(&hub.app.db)
        .await
        .unwrap();
    let (st, v) = f.start(&hub, DEST).await;
    assert_eq!(st, 202, "{v}");
    f.drive_to_end(&hub).await;
    f.inputs_of_b(&hub, 1).await;
    let events = hub.events(&sid).await;
    let n = note(&events);
    assert_eq!(n["payload"]["moved"]["wake"], true);
    assert!(n["payload"]["text"]
        .as_str()
        .unwrap()
        .contains("background commands and subagents"));
    let inputs = f.s.got('b', "session.input");
    assert_eq!(inputs.len(), 1);
    assert!(inputs[0]["payload"].get("quiet").is_none());
    hub.finish().await;
}

/// A move the agent asked for that fails tells the agent where it is: a note that wakes nothing,
/// held with the pause until the owner resumes.
#[tokio::test]
async fn an_agent_whose_move_failed_is_told_where_it_is() {
    let hub = TestHub::start().await;
    let mut f = fleet(&hub, |s| s.import = Mode::Error("no_space")).await;
    let sid = f.sid.clone();
    let turn = agent_turn(&hub, &mut f).await;
    let rid = call_move_across(&hub, &mut f, &turn).await;
    let (st, v) = f
        .pump(
            &hub,
            hub.post(
                &format!("/api/sessions/{sid}/requests/{rid}"),
                json!({"option_id": "once"}),
            ),
        )
        .await;
    assert_eq!(st, 200, "{v}");
    sqlx::query("UPDATE sessions SET turn_open = false WHERE id = $1")
        .bind(sid.parse::<Uuid>().unwrap())
        .execute(&hub.app.db)
        .await
        .unwrap();
    f.until(&hub, "the move begun", |v| !v["move"].is_null())
        .await;
    let v = f.settle(&hub).await;
    assert_eq!(v["move"]["step"], "failed", "{v}");
    let events = hub.events(&sid).await;
    let notes: Vec<_> = events
        .iter()
        .filter(|e| {
            e["type"] == "user.message"
                && e["payload"]["text"]
                    .as_str()
                    .is_some_and(|t| t.contains("The move to node-b failed"))
        })
        .collect();
    assert_eq!(notes.len(), 1, "{events:?}");
    assert_eq!(notes[0]["payload"]["moved"]["wake"], false);
    assert!(notes[0]["payload"]["text"].as_str().unwrap().contains(SRC));
    hub.finish().await;
}

/// While the new worker takes the file down only it may get a part, and only a part there is;
/// the old worker may put none any more.
#[tokio::test]
async fn the_new_worker_alone_takes_parts_down() {
    let hub = TestHub::start().await;
    let mut f = fleet(&hub, |s| s.import = Mode::Silent).await;
    let (st, v) = f.start(&hub, DEST).await;
    assert_eq!(st, 202, "{v}");
    let seen = f.s.import_seen.clone();
    f.pump(&hub, async {
        while !seen.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    let tid = f.s.tid.clone().unwrap();
    let url = |n: u64| format!("{}/worker/transfers/{tid}/parts/{n}", hub.base);
    let (ta, tb) = (f.ta.clone(), f.tb.clone());
    let get = |n: u64, token: &str| hub.http.get(url(n)).bearer_auth(token.to_string()).send();
    assert_eq!(get(0, &ta).await.unwrap().status(), 404);
    assert_eq!(hub.http.get(url(0)).send().await.unwrap().status(), 401);
    assert_eq!(get(1, &tb).await.unwrap().status(), 404);
    let r = get(0, &tb).await.unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(r.bytes().await.unwrap().to_vec(), f.s.data);
    let r = hub
        .http
        .put(url(0))
        .bearer_auth(&ta)
        .header("x-hqc-bytes", f.s.data.len().to_string())
        .body(f.s.data.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 404);
    f.b.take().unwrap().close().await;
    f.settle(&hub).await;
    hub.finish().await;
}

/// A turn that opens while the move still checks the workers is stopped at once, like one that
/// ran from the start, and its end is waited for: the move does not sit behind a turn it could cut.
#[tokio::test]
async fn a_turn_that_opens_while_the_move_checks_is_stopped_at_once() {
    let hub = TestHub::start().await;
    let mut f = fleet(&hub, |s| s.turn_on_size = true).await;
    let sid = f.sid.clone();
    let (st, v) = f.start(&hub, DEST).await;
    assert_eq!(st, 202, "{v}");
    let seen = f.s.stop_seen.clone();
    tokio::time::timeout(
        Duration::from_secs(10),
        f.pump(&hub, async {
            while !seen.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }),
    )
    .await
    .expect("the turn that opened meanwhile was not stopped");
    sqlx::query("UPDATE sessions SET turn_open = false WHERE id = $1")
        .bind(sid.parse::<Uuid>().unwrap())
        .execute(&hub.app.db)
        .await
        .unwrap();
    let v = f.drive_to_end(&hub).await;
    assert!(v["paused_at"].is_null(), "{v}");
    f.pump(&hub, tokio::time::sleep(Duration::from_millis(700)))
        .await;
    let s = &f.s;
    assert!(s.at('a', "session.stop") < s.at('a', "session.kill"));
    let n = note(&hub.events(&sid).await).clone();
    assert_eq!(n["payload"]["moved"]["wake"], true);
    hub.finish().await;
}

/// A session paused in the middle of a turn was cut by its pause, whose resume note says so; the
/// move that comes after cut nothing: its note wakes no one, and a move that fails leaves no note
/// about a cut step.
#[tokio::test]
async fn a_session_paused_mid_turn_is_moved_without_a_wake_or_a_failure_note() {
    for fails in [false, true] {
        let hub = TestHub::start().await;
        let mut f = fleet(&hub, |s| {
            if fails {
                s.import = Mode::Error("no_space")
            }
        })
        .await;
        let sid = f.sid.clone();
        sqlx::query("UPDATE sessions SET paused_at = now(), pause_cut_turn = true WHERE id = $1")
            .bind(sid.parse::<Uuid>().unwrap())
            .execute(&hub.app.db)
            .await
            .unwrap();
        let (st, v) = f.start(&hub, DEST).await;
        assert_eq!(st, 202, "{v}");
        let v = f.settle(&hub).await;
        f.pump(&hub, tokio::time::sleep(Duration::from_millis(700)))
            .await;
        let events = hub.events(&sid).await;
        if fails {
            assert_eq!(v["move"]["step"], "failed", "{v}");
            let told: Vec<_> = events
                .iter()
                .filter(|e| {
                    e["type"] == "user.message"
                        && e["payload"]["text"]
                            .as_str()
                            .is_some_and(|t| t.contains("failed"))
                })
                .collect();
            assert!(told.is_empty(), "{events:?}");
        } else {
            assert!(v["move"].is_null(), "{v}");
            assert!(!v["paused_at"].is_null(), "{v}");
            let n = note(&events);
            assert_eq!(n["payload"]["moved"]["wake"], false);
            let text = n["payload"]["text"].as_str().unwrap();
            assert!(!text.contains("that was the move"), "{text}");
        }
        hub.finish().await;
    }
}

/// A session archived while the file went across is the new worker's all the same, and the move
/// ends once the old copy is dropped: the hub does not start the agent of an archived session, so
/// there is no answer to wait for.
#[tokio::test]
async fn a_session_archived_during_the_move_ends_it_after_the_drop() {
    let hub = TestHub::start().await;
    let mut f = fleet(&hub, |s| s.archive_on_import = true).await;
    let sid = f.sid.clone();
    let (st, v) = f.start(&hub, DEST).await;
    assert_eq!(st, 202, "{v}");
    let v = tokio::time::timeout(Duration::from_secs(5), f.drive_to_end(&hub))
        .await
        .expect("the move waited for the start of an agent that is not started");
    assert_eq!(v["worker_id"], f.b.as_ref().unwrap().worker_id.as_str());
    assert_eq!(v["archived"], true, "{v}");
    f.pump(&hub, tokio::time::sleep(Duration::from_millis(500)))
        .await;
    assert_eq!(f.s.got('a', "session.drop_transcript").len(), 1);
    assert!(f.s.got('b', "session.start").is_empty(), "{:?}", f.s.log);
    assert_eq!(systems(&hub.events(&sid).await, "session_moved").len(), 1);
    hub.finish().await;
}

/// A move that ends while `GET /api/sessions/{id}` is being answered, after the session's row was
/// read: the answer is not the old worker with no `move`, which a caller that waits for the end of
/// the move would take for its result.
#[tokio::test]
async fn a_read_a_move_ends_under_does_not_show_the_old_worker_without_the_move() {
    let hub = TestHub::start().await;
    let mut f = fleet(&hub, |_| {}).await;
    let sid = f.sid.clone();
    let (st, v) = f.start(&hub, DEST).await;
    assert_eq!(st, 202, "{v}");
    // The test holds a table that the row's query does not read and the next one does: the
    // answer waits between the two. The move does not go on before the workers are pumped.
    let db = hub.app.db.clone();
    let mut held = db.begin().await.unwrap();
    sqlx::query("LOCK TABLE session_mutes")
        .execute(&mut *held)
        .await
        .unwrap();
    let pid = backend(&mut held).await;
    let path = format!("/api/sessions/{sid}");
    let mut read = Box::pin(hub.get(&path));
    let tick = Duration::from_millis(20);
    loop {
        tokio::select! {
            r = &mut read => panic!("the read did not wait for the table: {r:?}"),
            () = tokio::time::sleep(tick) => if behind(&db, pid).await >= 1 { break; }
        }
    }
    let ended = f.pump(&hub, async {
        while !hqc_hub::transfers::moves(&hub.app).is_empty() {
            tokio::time::sleep(tick).await;
        }
    });
    tokio::time::timeout(Duration::from_secs(20), ended)
        .await
        .expect("the move did not end");
    held.commit().await.unwrap();
    let (st, v) = read.await;
    assert_eq!(st, 200, "{v}");
    let b = f.worker_b(&hub).await;
    assert!(!v["move"].is_null() || v["worker_id"] == b.as_str(), "{v}");
    let (_, v) = hub.get(&path).await;
    assert!(v["move"].is_null(), "{v}");
    assert_eq!(v["worker_id"], b.as_str());
    hub.finish().await;
}

/// A switch the database refuses at its commit makes nothing on the new worker: the project and
/// the folder it would land in are written in the same transaction.
#[tokio::test]
async fn a_switch_that_does_not_commit_leaves_no_project_or_folder_on_the_new_worker() {
    let hub = TestHub::start().await;
    let mut f = fleet(&hub, |_| {}).await;
    let b = f.worker_b(&hub).await;
    sqlx::raw_sql(&format!(
        r#"CREATE FUNCTION test_refuse_commit() RETURNS trigger LANGUAGE plpgsql AS $$
               BEGIN RAISE EXCEPTION 'refused at commit'; END $$;
           CREATE CONSTRAINT TRIGGER test_refuse_commit AFTER UPDATE ON sessions
               DEFERRABLE INITIALLY DEFERRED FOR EACH ROW WHEN (NEW.worker_id = '{b}')
               EXECUTE FUNCTION test_refuse_commit()"#
    ))
    .execute(&hub.app.db)
    .await
    .unwrap();
    let (st, v) = f.start(&hub, DEST).await;
    assert_eq!(st, 202, "{v}");
    let v = f.settle(&hub).await;
    assert_eq!(v["move"]["step"], "failed", "{v}");
    assert!(
        v["move"]["error"]
            .as_str()
            .unwrap()
            .contains("refused at commit"),
        "{v}"
    );
    assert_eq!(v["worker_id"], f.a.worker_id.as_str());
    let b: Uuid = b.parse().unwrap();
    let folders: i64 = sqlx::query_scalar("SELECT count(*) FROM workspaces WHERE worker_id = $1")
        .bind(b)
        .fetch_one(&hub.app.db)
        .await
        .unwrap();
    assert_eq!(folders, 0, "a folder was made on the new worker");
    let projects: i64 = sqlx::query_scalar("SELECT count(*) FROM projects WHERE slug = 'dest'")
        .fetch_one(&hub.app.db)
        .await
        .unwrap();
    assert_eq!(projects, 0, "a project was made for the new folder");
    hub.finish().await;
}

/// Once the switch has committed nothing fails the move: here the session is gone the moment it
/// commits, so the steps after it find no row, and the new worker, which holds the only working
/// copy, is not told to delete it; the old worker is told to delete its own.
#[tokio::test]
async fn nothing_after_the_commit_of_the_switch_has_the_new_worker_drop_its_copy() {
    let hub = TestHub::start().await;
    let mut f = fleet(&hub, |_| {}).await;
    let sid = f.sid.clone();
    // Paused before the move, so that it ends once the old copy is dropped.
    let (st, v) = f
        .pump(
            &hub,
            hub.post(&format!("/api/sessions/{sid}/pause"), json!({})),
        )
        .await;
    assert_eq!(st, 200, "{v}");
    let b = f.worker_b(&hub).await;
    sqlx::raw_sql(&format!(
        r#"CREATE FUNCTION test_vanish() RETURNS trigger LANGUAGE plpgsql AS $$
               BEGIN DELETE FROM sessions WHERE id = NEW.id; RETURN NULL; END $$;
           CREATE CONSTRAINT TRIGGER test_vanish AFTER UPDATE ON sessions
               DEFERRABLE INITIALLY DEFERRED FOR EACH ROW WHEN (NEW.worker_id = '{b}')
               EXECUTE FUNCTION test_vanish()"#
    ))
    .execute(&hub.app.db)
    .await
    .unwrap();
    let (st, v) = f.start(&hub, DEST).await;
    assert_eq!(st, 202, "{v}");
    let seen = f.s.drop_seen.clone();
    tokio::time::timeout(
        Duration::from_secs(10),
        f.pump(&hub, async {
            while !seen.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }),
    )
    .await
    .expect("no worker was told to drop a copy");
    f.pump(&hub, tokio::time::sleep(Duration::from_millis(500)))
        .await;
    assert_eq!(f.s.got('a', "session.drop_transcript").len(), 1);
    assert!(
        f.s.got('b', "session.drop_transcript").is_empty(),
        "{:?}",
        f.s.log
    );
    hub.finish().await;
}

/// A message that comes once the session is the new worker's, but before the move is at the start
/// of the agent, starts nothing by itself: the new worker gets one `session.start`, the move sees
/// its answer, and the note still goes before the message. Held at both ends of that stretch: by
/// the old worker's connection right after the switch, by the cards right before the start.
#[tokio::test]
async fn a_message_right_after_the_switch_waits_for_the_start_of_the_move() {
    for end in ["the switch", "the start"] {
        let hub = TestHub::start().await;
        let mut f = fleet(&hub, |_| {}).await;
        let sid = f.sid.clone();
        let old = hub.app.workers.get(f.a.worker_id.parse().unwrap()).unwrap();
        let (st, v) = f.start(&hub, DEST).await;
        assert_eq!(st, 202, "{v}");
        let mut cards = hub.app.db.begin().await.unwrap();
        let mut conn = None;
        if end == "the start" {
            sqlx::query("LOCK TABLE cards IN ACCESS EXCLUSIVE MODE")
                .execute(&mut *cards)
                .await
                .unwrap();
        } else {
            // Once the old worker has nothing more to answer before the switch.
            let seen = f.s.import_seen.clone();
            tokio::time::timeout(
                Duration::from_secs(10),
                f.pump(&hub, async {
                    while !seen.load(Ordering::SeqCst) {
                        tokio::time::sleep(Duration::from_millis(1)).await;
                    }
                }),
            )
            .await
            .expect("the new worker was not asked to take the file");
            conn = Some(old.st.lock().await);
        }
        let b = f.worker_b(&hub).await;
        let v = f
            .until(&hub, "the session on node-b", |v| {
                v["worker_id"] == b.as_str()
            })
            .await;
        assert_eq!(v["move"]["step"], "copying", "{end}: {v}");
        let (st, v) = f
            .pump(
                &hub,
                hub.post(
                    &format!("/api/sessions/{sid}/input"),
                    json!({"text": "typed at the switch"}),
                ),
            )
            .await;
        assert_eq!(st, 201, "{v}");
        // Long enough for a start sent now to be answered.
        f.pump(&hub, tokio::time::sleep(Duration::from_millis(500)))
            .await;
        assert!(
            f.s.got('b', "session.start").is_empty(),
            "{end}: {:?}",
            f.s.log
        );
        // A side question would reach the worker ahead of the start.
        let (st, v) = hub
            .post(
                &format!("/api/sessions/{sid}/side_question"),
                json!({"text": "what is it about?"}),
            )
            .await;
        assert_eq!((st, v["error"].as_str()), (409, Some("moving")), "{v}");
        drop(conn);
        cards.rollback().await.unwrap();
        f.drive_to_end(&hub).await;
        let texts = f.inputs_of_b(&hub, 2).await;
        assert!(texts[0].contains("was moved"), "{end}: {texts:?}");
        assert_eq!(texts[1], "typed at the switch");
        assert_eq!(f.s.got('b', "session.start").len(), 1, "{end}");
        hub.finish().await;
    }
}

/// The note to the agent goes before what the owner typed during the move, whatever its place in
/// the history: the first input the new worker gets is the note. Moved while paused and resumed,
/// the note goes before the resume note too.
#[tokio::test]
async fn the_move_note_goes_first() {
    // Typed while the move waits for the old agent to go.
    let hub = TestHub::start().await;
    let mut f = fleet(&hub, |_| {}).await;
    let sid = f.sid.clone();
    let (st, v) = f.start(&hub, DEST).await;
    assert_eq!(st, 202, "{v}");
    let (st, v) = hub
        .post(
            &format!("/api/sessions/{sid}/input"),
            json!({"text": "typed during the copy"}),
        )
        .await;
    assert_eq!(st, 201, "{v}");
    f.drive_to_end(&hub).await;
    let texts = f.inputs_of_b(&hub, 2).await;
    assert!(texts[0].contains("was moved"), "{texts:?}");
    assert_eq!(texts[1], "typed during the copy");
    hub.finish().await;

    // Moved while paused, then resumed.
    let hub = TestHub::start().await;
    let mut f = fleet(&hub, |_| {}).await;
    let sid = f.sid.clone();
    let (st, v) = f
        .pump(
            &hub,
            hub.post(&format!("/api/sessions/{sid}/pause"), json!({})),
        )
        .await;
    assert_eq!(st, 200, "{v}");
    let (st, v) = f.start(&hub, DEST).await;
    assert_eq!(st, 202, "{v}");
    f.drive_to_end(&hub).await;
    let (st, v) = f
        .pump(
            &hub,
            hub.post(&format!("/api/sessions/{sid}/resume"), json!({})),
        )
        .await;
    assert_eq!(st, 200, "{v}");
    let texts = f.inputs_of_b(&hub, 2).await;
    assert!(texts[0].contains("was moved"), "{texts:?}");
    assert!(texts[1].contains("You were paused"), "{texts:?}");
    hub.finish().await;
}
