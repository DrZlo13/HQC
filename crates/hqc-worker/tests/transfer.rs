//! A session's conversation file goes from one worker to another through the hub: the worker's
//! side of `session.transcript_size`, `session.export`, `session.import` and
//! `session.drop_transcript`. Two workers on one fake hub, which keeps the parts; the file is
//! the `adapter-then-outside` fixture (2.1.308) with its `cwd` in the worker's workspace.

mod common;

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use common::*;
use hqc_proto::frame::{MAX_TRANSFER_BYTES, TRANSFER_PART_BYTES};
use hqc_worker::adapter::claude_code::paths::encode_project_dir;
use hqc_worker::adapter::fake::{FakeAdapters, FakeCall};
use hqc_worker::mirror::store::Store;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use uuid::Uuid;

const TRANSCRIPT: &str =
    include_str!("../../hqc-claude-jsonl/fixtures/adapter-then-outside-2.1.308.jsonl");
const FIXTURE_CWD: &str = "/tmp/hqc-fixture/adapter-then-outside";
const RUNTIME: &str = "0ac7a6fd-7974-49ec-8a6c-8c8d141d6630";

fn config_dir(env: &Env) -> PathBuf {
    env.mirror
        .as_ref()
        .unwrap()
        .0
        .parent()
        .unwrap()
        .to_path_buf()
}

/// Where Claude Code keeps conversation `RUNTIME` of working directory `dir`.
fn place(env: &Env, dir: &Path) -> PathBuf {
    env.mirror
        .as_ref()
        .unwrap()
        .0
        .join(encode_project_dir(&dir.display().to_string()))
        .join(format!("{RUNTIME}.jsonl"))
}

/// The conversation in the place of `cwd`, written in `cwd`.
fn conversation(env: &Env, cwd: &Path) -> PathBuf {
    let file = place(env, cwd);
    write(&file, &TRANSCRIPT.replace(FIXTURE_CWD, &json_path(cwd)));
    file
}

fn store(env: &Env) -> Store {
    Store::open(&env.outbox().with_file_name("mirror")).unwrap()
}

fn sha(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

/// The answer (`result`, `error` or `ack`) to frame `id`, with the `mirror.event`s read meanwhile
/// acked, which are given too.
async fn answer(c: &mut HubConn, id: &str) -> (Value, Vec<Value>) {
    let mut events = vec![];
    loop {
        let f = c.recv().await;
        if f["id"] == id && ["result", "error", "ack"].contains(&f["type"].as_str().unwrap()) {
            return (f, events);
        }
        if f["type"] == "mirror.event" {
            c.send(json!({"id": f["id"], "type": "ack",
                "payload": {"event_id": f["payload"]["event"]["event_id"], "seq": 1}}))
                .await;
            events.push(f);
        } else {
            c.skipped.push(f);
        }
    }
}

async fn ask(c: &mut HubConn, ty: &str, payload: Value) -> Value {
    let id = c.frame(ty, payload).await;
    answer(c, &id).await.0
}

fn size_payload() -> Value {
    json!({"request_id": "rq-size", "runtime_session_id": RUNTIME})
}

fn export_payload(session: Uuid, transfer: Uuid, part_bytes: u64) -> Value {
    json!({"session_id": session, "request_id": "rq-export", "transfer_id": transfer,
        "runtime_session_id": RUNTIME, "part_bytes": part_bytes})
}

/// `session.import` for what `exported` (an `exported` result) says.
fn import_payload(
    session: Uuid,
    transfer: Uuid,
    ws: &Path,
    exported: &Value,
    part_bytes: u64,
) -> Value {
    let mut p = json!({"session_id": session, "request_id": "rq-import", "transfer_id": transfer,
        "runtime_session_id": RUNTIME, "workspace_path": ws.display().to_string(),
        "bytes": exported["bytes"], "sha256": exported["sha256"], "part_bytes": part_bytes});
    for k in ["title", "custom_title", "last_prompt"] {
        if !exported[k].is_null() {
            p[k] = exported[k].clone();
        }
    }
    p
}

fn drop_payload(transfer: Uuid) -> Value {
    json!({"request_id": "rq-drop", "transfer_id": transfer, "runtime_session_id": RUNTIME})
}

fn code(r: &Value) -> (&str, &str) {
    (
        r["type"].as_str().unwrap(),
        r["payload"]["code"].as_str().unwrap_or(""),
    )
}

/// A worker of `env` on `hub`, its connection ready.
async fn worker(env: &Env, hub: &mut FakeHub, adapters: &FakeAdapters) -> (RunningWorker, HubConn) {
    let w = start_worker(env, &hub.url(), adapters);
    let mut c = hub.accept().await;
    c.handshake().await;
    (w, c)
}

/// The file goes up in parts of the size asked for and comes down on another worker, which
/// puts it where the adapter looks for the session in its folder, with the row of the mirror
/// at its end; then the first worker deletes its copy with the subagents' folder and its row.
#[tokio::test]
async fn a_conversation_goes_through_the_hub_in_parts() {
    let (a, b) = (Env::with_mirror(), Env::with_mirror());
    let file_a = conversation(&a, &a.workspace());
    let bytes = std::fs::read(&file_a).unwrap();
    write(
        &file_a
            .with_file_name(RUNTIME)
            .join("subagents/agent-1.jsonl"),
        "{}\n",
    );
    write(
        &config_dir(&a).join("tasks").join(RUNTIME).join("1.json"),
        "{}",
    );
    let mut hub = FakeHub::start().await;
    let (wa, mut ca) = worker(&a, &mut hub, &FakeAdapters::new()).await;
    let (wb, mut cb) = worker(&b, &mut hub, &FakeAdapters::new()).await;

    let r = ask(&mut ca, "session.transcript_size", size_payload()).await;
    assert_eq!(r["type"], "result", "{r}");
    let size = &r["payload"]["transcript_size"];
    assert_eq!(size["path"], file_a.display().to_string());
    assert_eq!(size["transcript_bytes"], bytes.len());
    assert_eq!(size["folder_bytes"], 3);
    assert_eq!(size["held"], false);
    assert!(size["free_bytes"].as_u64().unwrap() > 0);
    let none = ask(&mut cb, "session.transcript_size", size_payload()).await;
    assert_eq!(
        none["payload"]["transcript_size"],
        json!({"transcript_bytes": 0, "folder_bytes": 0, "held": false,
            "free_bytes": none["payload"]["transcript_size"]["free_bytes"]})
    );

    let (session, transfer, part_bytes) = (Uuid::now_v7(), Uuid::now_v7(), 4096u64);
    let r = ask(
        &mut ca,
        "session.export",
        export_payload(session, transfer, part_bytes),
    )
    .await;
    assert_eq!(r["type"], "result", "{r}");
    let exported = r["payload"]["exported"].clone();
    assert_eq!(exported["bytes"], bytes.len());
    assert_eq!(exported["sha256"], sha(&bytes));
    assert_eq!(exported["task_list"], true);
    let parts = (bytes.len() as u64).div_ceil(part_bytes);
    assert!(parts > 1, "the test wants several parts");
    let held = hub.artifacts.parts.lock().unwrap().clone();
    assert_eq!(held.len() as u64, parts);
    let joined: Vec<u8> = (0..parts)
        .flat_map(|n| held[&(transfer, n)].clone())
        .collect();
    assert_eq!(joined, bytes);
    let puts: Vec<_> = hub
        .artifacts
        .part_requests
        .lock()
        .unwrap()
        .iter()
        .filter(|r| r.method == "PUT")
        .cloned()
        .collect();
    assert_eq!(puts.len() as u64, parts);
    for p in &puts {
        assert_eq!(p.auth.as_deref(), Some(&*format!("Bearer {TOKEN}")));
        assert_eq!(p.headers["x-hqc-bytes"], bytes.len().to_string());
    }
    // The row stands at the end of the file: what is read of it later is not its history.
    let row = store(&a).get(&file_a).unwrap().unwrap();
    assert_eq!(row.offset, bytes.len() as u64);

    // The second machine has the folder at its own place, which the records name; what the
    // hub holds is made to say so, as the same path on both machines would.
    let ws_b = b.workspace();
    let moved = String::from_utf8(bytes.clone())
        .unwrap()
        .replace(
            &a.workspace().display().to_string(),
            &ws_b.display().to_string(),
        )
        .into_bytes();
    {
        let mut held = hub.artifacts.parts.lock().unwrap();
        held.clear();
        for (n, part) in moved.chunks(part_bytes as usize).enumerate() {
            held.insert((transfer, n as u64), part.to_vec());
        }
    }
    let mut exported = exported;
    exported["bytes"] = json!(moved.len());
    exported["sha256"] = json!(sha(&moved));

    // Taken in, with the titles the first worker's mirror knew.
    let mut with_titles = exported.clone();
    with_titles["title"] = json!("Auto title");
    with_titles["custom_title"] = json!("My title");
    with_titles["last_prompt"] = json!(Uuid::now_v7());
    let ws = b.workspace().display().to_string();
    // Mirrored on the second worker already: it must not read the file from its start.
    let id = cb
        .frame("mirror.set", json!({"workspace_path": ws, "enabled": true}))
        .await;
    assert_eq!(answer(&mut cb, &id).await.0["type"], "ack");
    let id = cb
        .frame(
            "session.import",
            import_payload(session, transfer, &ws_b, &with_titles, part_bytes),
        )
        .await;
    let (r, events) = answer(&mut cb, &id).await;
    assert_eq!(r["type"], "result", "{r}");
    assert!(
        events.is_empty(),
        "the second worker's mirror took the file for a session of its own: {events:?}"
    );
    let file_b = place(&b, &ws_b);
    // As paths: the test's own joins mix separators on Windows.
    assert_eq!(
        Path::new(r["payload"]["imported"]["path"].as_str().unwrap()),
        file_b
    );
    // The worker's own spelling, which its mirror keys rows by.
    let file_b = PathBuf::from(r["payload"]["imported"]["path"].as_str().unwrap());
    assert_eq!(std::fs::read(&file_b).unwrap(), moved);
    let leftovers: Vec<_> = std::fs::read_dir(file_b.parent().unwrap())
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(leftovers, [format!("{RUNTIME}.jsonl")]);
    let row = store(&b).get(&file_b).unwrap().unwrap();
    assert_eq!(row.cwd, Some(ws_b.display().to_string()));
    assert_eq!(row.offset, moved.len() as u64);
    assert_eq!(row.title.as_deref(), Some("Auto title"));
    assert_eq!(row.custom_title.as_deref(), Some("My title"));
    assert_eq!(
        row.last_prompt,
        with_titles["last_prompt"]
            .as_str()
            .map(|s| s.parse().unwrap())
    );
    assert!(
        cb.maybe("mirror.event", Duration::from_millis(600))
            .await
            .is_none(),
        "the second worker's mirror took the file for a session of its own"
    );

    // The first worker deletes what it handed out.
    let r = ask(&mut ca, "session.drop_transcript", drop_payload(transfer)).await;
    assert_eq!(r["payload"]["dropped"], json!({}), "{r}");
    assert!(!file_a.exists() && !file_a.with_file_name(RUNTIME).exists());
    assert_eq!(store(&a).get(&file_a).unwrap(), None);
    let again = ask(&mut ca, "session.drop_transcript", drop_payload(transfer)).await;
    assert_eq!(code(&again), ("error", "not_found"));
    wa.stop().await;
    wb.stop().await;
}

/// What the mirror has not sent of the file goes out before the answer, and the answer is not
/// sent before it: the hub must have the records before it switches the session.
#[tokio::test]
async fn the_export_sends_what_the_file_holds_before_it_answers() {
    let a = Env::with_mirror();
    let file = conversation(&a, &a.workspace());
    let mut hub = FakeHub::start().await;
    let (w, mut c) = worker(&a, &mut hub, &FakeAdapters::new()).await;
    let ws = a.workspace().display().to_string();
    let id = c
        .frame("mirror.set", json!({"workspace_path": ws, "enabled": true}))
        .await;
    let (r, mut events) = answer(&mut c, &id).await;
    assert_eq!(r["type"], "ack");
    let id = c
        .frame(
            "session.export",
            export_payload(Uuid::now_v7(), Uuid::now_v7(), TRANSFER_PART_BYTES),
        )
        .await;
    let (r, more) = answer(&mut c, &id).await;
    assert_eq!(r["type"], "result", "{r}");
    events.extend(more);
    assert!(!events.is_empty(), "the history of the file is out");
    assert!(
        c.maybe("mirror.event", Duration::from_millis(500))
            .await
            .is_none(),
        "nothing of the file after the answer"
    );
    assert_eq!(
        store(&a).get(&file).unwrap().unwrap().offset,
        std::fs::metadata(&file).unwrap().len()
    );
    w.stop().await;
}

/// A part the hub answers `503` is sent again after a pause (two seconds the first time), and
/// so is one fetched: the file arrives whole either way.
#[tokio::test]
async fn a_part_the_hub_refuses_once_is_tried_again() {
    let (a, b) = (Env::with_mirror(), Env::with_mirror());
    let file_a = conversation(&a, &a.workspace());
    let bytes = std::fs::read(&file_a).unwrap();
    let mut hub = FakeHub::start().await;
    let (wa, mut ca) = worker(&a, &mut hub, &FakeAdapters::new()).await;
    let (wb, mut cb) = worker(&b, &mut hub, &FakeAdapters::new()).await;
    let (session, transfer) = (Uuid::now_v7(), Uuid::now_v7());
    hub.artifacts.part_failures.store(1, Ordering::SeqCst);
    let t = Instant::now();
    let r = ask(
        &mut ca,
        "session.export",
        export_payload(session, transfer, TRANSFER_PART_BYTES),
    )
    .await;
    assert_eq!(r["type"], "result", "{r}");
    assert!(t.elapsed() >= Duration::from_secs(2), "{:?}", t.elapsed());
    assert_eq!(
        hub.artifacts
            .part_requests
            .lock()
            .unwrap()
            .iter()
            .filter(|r| r.method == "PUT")
            .count(),
        2
    );
    hub.artifacts.part_failures.store(1, Ordering::SeqCst);
    let t = Instant::now();
    let r = ask(
        &mut cb,
        "session.import",
        import_payload(
            session,
            transfer,
            &b.workspace(),
            &r["payload"]["exported"],
            TRANSFER_PART_BYTES,
        ),
    )
    .await;
    assert_eq!(r["type"], "result", "{r}");
    assert!(t.elapsed() >= Duration::from_secs(2), "{:?}", t.elapsed());
    assert_eq!(std::fs::read(place(&b, &b.workspace())).unwrap(), bytes);
    wa.stop().await;
    wb.stop().await;
}

/// The refusals of an export, each before the file is touched.
#[tokio::test]
async fn the_export_refusals() {
    let a = Env::with_mirror();
    let mut hub = FakeHub::start().await;
    let adapters = FakeAdapters::new();
    let (w, mut c) = worker(&a, &mut hub, &adapters).await;
    let export = |part_bytes: u64| export_payload(Uuid::now_v7(), Uuid::now_v7(), part_bytes);

    // No file.
    let r = ask(&mut c, "session.export", export(1024)).await;
    assert_eq!(code(&r), ("error", "not_found"), "{r}");

    // Frames that are not what they should be.
    for bad in [0, TRANSFER_PART_BYTES + 1] {
        let r = ask(&mut c, "session.export", export(bad)).await;
        assert_eq!(code(&r), ("error", "invalid_frame"), "{r}");
    }
    let mut p = export(1024);
    p["runtime_session_id"] = json!("../../etc/passwd");
    let r = ask(&mut c, "session.export", p).await;
    assert_eq!(code(&r), ("error", "invalid_frame"), "{r}");

    // Written outside allowed_roots.
    let outside = tempfile::tempdir().unwrap();
    let file = place(&a, outside.path());
    write(
        &file,
        &TRANSCRIPT.replace(FIXTURE_CWD, &json_path(outside.path())),
    );
    let r = ask(&mut c, "session.export", export(1024)).await;
    assert_eq!(code(&r), ("error", "outside_roots"), "{r}");
    assert!(file.is_file());
    std::fs::remove_file(&file).unwrap();

    // Two files of the conversation: none is handed out.
    let file = conversation(&a, &a.workspace());
    let second = place(&a, &a.root());
    write(&second, "{}\n");
    let r = ask(&mut c, "session.export", export(1024)).await;
    assert_eq!(code(&r), ("error", "internal"), "{r}");
    std::fs::remove_file(&second).unwrap();

    // A live process outside the worker has it open.
    let sessions = config_dir(&a).join("sessions");
    let pid = std::process::id();
    write(
        &sessions.join(format!("{pid}.json")),
        &json!({"pid": pid, "sessionId": RUNTIME, "cwd": a.workspace(),
            "entrypoint": "claude-vscode", "kind": "interactive", "status": "idle",
            "updatedAt": 1792779848554u64})
        .to_string(),
    );
    let r = ask(&mut c, "session.export", export(1024)).await;
    assert_eq!(code(&r), ("error", "held"), "{r}");
    let r = ask(&mut c, "session.transcript_size", size_payload()).await;
    assert_eq!(r["payload"]["transcript_size"]["held"], true, "{r}");
    std::fs::remove_file(sessions.join(format!("{pid}.json"))).unwrap();

    // Over the limit (a sparse file: nothing of it is read).
    let big = std::fs::OpenOptions::new().write(true).open(&file).unwrap();
    let real = big.metadata().unwrap().len();
    big.set_len(MAX_TRANSFER_BYTES + 1).unwrap();
    let r = ask(&mut c, "session.export", export(1024)).await;
    assert_eq!(code(&r), ("error", "too_large"), "{r}");
    big.set_len(real).unwrap();
    assert!(hub.artifacts.parts.lock().unwrap().is_empty());

    // The agent of the session works.
    let sid = Uuid::now_v7();
    let mut start = a.start_payload(sid);
    start["runtime_session_id"] = json!(RUNTIME);
    start["mode"] = json!("resume");
    let id = c.frame("session.start", start).await;
    assert_eq!(answer(&mut c, &id).await.0["type"], "ack");
    let eid = Uuid::now_v7();
    c.frame(
        "session.input",
        json!({"session_id": sid, "event_id": eid, "text": "go", "artifact_ids": [],
            "peer_prefix": []}),
    )
    .await;
    adapters
        .wait_for("the input", |calls| {
            calls.contains(&FakeCall::Input {
                session_id: sid,
                event_id: eid,
            })
        })
        .await;
    let mut p = export(1024);
    p["session_id"] = json!(sid);
    let r = ask(&mut c, "session.export", p).await;
    assert_eq!(code(&r), ("error", "still_running"), "{r}");
    assert!(hub.artifacts.parts.lock().unwrap().is_empty());
    w.stop().await;
}

/// The refusals of an import, and what a refused or failed one leaves: nothing, no row either.
#[tokio::test]
async fn the_import_refusals_leave_nothing() {
    let b = Env::with_mirror();
    let mut hub = FakeHub::start().await;
    let (w, mut c) = worker(&b, &mut hub, &FakeAdapters::new()).await;
    let data = b"{}\n{}\n".to_vec();
    let (session, transfer) = (Uuid::now_v7(), Uuid::now_v7());
    hub.artifacts
        .parts
        .lock()
        .unwrap()
        .insert((transfer, 0), data.clone());
    let exported = json!({"bytes": data.len(), "sha256": sha(&data)});
    let ws = b.workspace();
    let import =
        |ws: &Path, exported: &Value| import_payload(session, transfer, ws, exported, 1024);
    let target = place(&b, &ws);

    // A folder outside allowed_roots, one that is not there, a path that is not absolute.
    let outside = tempfile::tempdir().unwrap();
    let r = ask(&mut c, "session.import", import(outside.path(), &exported)).await;
    assert_eq!(code(&r), ("error", "outside_roots"), "{r}");
    let r = ask(
        &mut c,
        "session.import",
        import(&b.root().join("none"), &exported),
    )
    .await;
    assert_eq!(code(&r), ("error", "not_found"), "{r}");
    let r = ask(&mut c, "session.import", import(Path::new("ws"), &exported)).await;
    assert_eq!(code(&r), ("error", "invalid_frame"), "{r}");

    // Over the limit; a sha256 that is none; parts of a size that cannot be.
    let mut big = exported.clone();
    big["bytes"] = json!(MAX_TRANSFER_BYTES + 1);
    let r = ask(&mut c, "session.import", import(&ws, &big)).await;
    assert_eq!(code(&r), ("error", "too_large"), "{r}");
    let mut odd = exported.clone();
    odd["sha256"] = json!("abc");
    let r = ask(&mut c, "session.import", import(&ws, &odd)).await;
    assert_eq!(code(&r), ("error", "invalid_frame"), "{r}");
    let mut p = import(&ws, &exported);
    p["part_bytes"] = json!(0);
    let r = ask(&mut c, "session.import", p).await;
    assert_eq!(code(&r), ("error", "invalid_frame"), "{r}");
    assert!(hub.artifacts.part_requests.lock().unwrap().is_empty());

    // What came down is not the file: the part file and the row are gone, the file never
    // came. (A part of the wrong length is the unit tests': it is tried again for fourteen
    // seconds first.)
    let mut wrong = exported.clone();
    wrong["sha256"] = json!(sha(b"something else"));
    let r = ask(&mut c, "session.import", import(&ws, &wrong)).await;
    assert_eq!(code(&r), ("error", "transfer_mismatch"), "{r}");
    let folder = target.parent().unwrap();
    assert_eq!(std::fs::read_dir(folder).unwrap().count(), 0, "{folder:?}");
    assert_eq!(store(&b).get(&target).unwrap(), None);
    assert!(!target.exists());

    // A copy of the conversation anywhere on this worker: refused, with its path, and left as
    // it is.
    let copy = place(&b, &b.root());
    write(&copy, "{\"mine\":1}\n");
    let r = ask(&mut c, "session.import", import(&ws, &exported)).await;
    assert_eq!(code(&r), ("error", "copy_exists"), "{r}");
    assert_eq!(r["payload"]["details"]["path"], copy.display().to_string());
    assert_eq!(std::fs::read(&copy).unwrap(), b"{\"mine\":1}\n");
    assert!(!target.exists());
    std::fs::remove_file(&copy).unwrap();

    // The frame that comes again after its answer is lost is answered the same, and nothing
    // is fetched twice.
    let r = ask(&mut c, "session.import", import(&ws, &exported)).await;
    assert_eq!(r["type"], "result", "{r}");
    let fetched = hub.artifacts.part_requests.lock().unwrap().len();
    let again = ask(&mut c, "session.import", import(&ws, &exported)).await;
    assert_eq!(again["payload"], r["payload"]);
    assert_eq!(hub.artifacts.part_requests.lock().unwrap().len(), fetched);
    w.stop().await;
}

/// A drop that comes while the file is still coming down stops it: the import ends with an
/// error, the part file and the row are gone.
#[tokio::test]
async fn a_drop_stops_an_import_under_way() {
    let b = Env::with_mirror();
    let mut hub = FakeHub::start().await;
    let (w, mut c) = worker(&b, &mut hub, &FakeAdapters::new()).await;
    let data = vec![b'x'; 3000];
    let (session, transfer) = (Uuid::now_v7(), Uuid::now_v7());
    // Part 0 is there; part 1 is refused over and over, so the import waits for it.
    hub.artifacts
        .parts
        .lock()
        .unwrap()
        .insert((transfer, 0), data[..2000].to_vec());
    hub.artifacts.part_failures.store(100, Ordering::SeqCst);
    let exported = json!({"bytes": data.len(), "sha256": sha(&data)});
    let import_id = c
        .frame(
            "session.import",
            import_payload(session, transfer, &b.workspace(), &exported, 2000),
        )
        .await;
    let t = Instant::now();
    while hub.artifacts.part_requests.lock().unwrap().is_empty() {
        assert!(t.elapsed() < WAIT, "the import never asked for a part");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let drop_id = c
        .frame("session.drop_transcript", drop_payload(transfer))
        .await;
    let (dropped, _) = answer(&mut c, &drop_id).await;
    assert_eq!(dropped["payload"]["dropped"], json!({}), "{dropped}");
    // It notices at its next try; the first retry comes after two seconds.
    let (r, _) = answer(&mut c, &import_id).await;
    assert_eq!(r["type"], "error", "{r}");
    let target = place(&b, &b.workspace());
    assert_eq!(
        std::fs::read_dir(target.parent().unwrap()).unwrap().count(),
        0
    );
    assert_eq!(store(&b).get(&target).unwrap(), None);
    w.stop().await;
}

/// A copy is deleted only if it is the file that was handed out: a file that grew since (the
/// conversation went on, outside hqc), or that a live process has open, stays, with the
/// record, and the drop is refused.
#[tokio::test]
async fn a_changed_or_open_copy_is_not_deleted() {
    let a = Env::with_mirror();
    let file = conversation(&a, &a.workspace());
    let mut hub = FakeHub::start().await;
    let (w, mut c) = worker(&a, &mut hub, &FakeAdapters::new()).await;
    let (session, transfer) = (Uuid::now_v7(), Uuid::now_v7());
    let r = ask(
        &mut c,
        "session.export",
        export_payload(session, transfer, TRANSFER_PART_BYTES),
    )
    .await;
    assert_eq!(r["type"], "result", "{r}");
    // Not a transfer this worker knows.
    let r = ask(
        &mut c,
        "session.drop_transcript",
        drop_payload(Uuid::now_v7()),
    )
    .await;
    assert_eq!(code(&r), ("error", "not_found"), "{r}");

    let sessions = config_dir(&a).join("sessions");
    let pid = std::process::id();
    let held = sessions.join(format!("{pid}.json"));
    write(
        &held,
        &json!({"pid": pid, "sessionId": RUNTIME, "cwd": a.workspace(),
            "entrypoint": "claude-vscode", "kind": "interactive", "status": "idle",
            "updatedAt": 1792779848554u64})
        .to_string(),
    );
    let r = ask(&mut c, "session.drop_transcript", drop_payload(transfer)).await;
    assert_eq!(code(&r), ("error", "held"), "{r}");
    assert!(file.is_file());
    std::fs::remove_file(&held).unwrap();

    {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(&file)
            .unwrap();
        f.write_all(b"{}\n").unwrap();
    }
    let r = ask(&mut c, "session.drop_transcript", drop_payload(transfer)).await;
    assert_eq!(code(&r), ("error", "transfer_mismatch"), "{r}");
    assert!(file.is_file());
    assert!(store(&a).get(&file).unwrap().is_some());
    w.stop().await;
}

/// Part files a worker left when it stopped halfway are removed at start; a conversation file
/// and a file of another name are not.
#[tokio::test]
async fn the_start_sweeps_part_files() {
    let env = Env::with_mirror();
    let file = conversation(&env, &env.workspace());
    let folder = file.parent().unwrap();
    let part = folder.join(format!(
        ".{RUNTIME}.019b0d4e-58a5-7f43-9d3e-2a6c1b7e0f11.jsonl.hqc-part"
    ));
    let untransferred = folder.join(format!(".{RUNTIME}.jsonl.hqc-part"));
    let other = folder.join("notes.txt");
    write(&part, "half");
    write(&untransferred, "half");
    write(&other, "mine");
    let mut hub = FakeHub::start().await;
    let (w, _c) = worker(&env, &mut hub, &FakeAdapters::new()).await;
    assert!(!part.exists() && !untransferred.exists());
    assert!(file.is_file() && other.is_file());
    w.stop().await;
}
