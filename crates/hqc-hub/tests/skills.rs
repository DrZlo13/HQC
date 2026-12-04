//! SPEC 0.245 (iteration 8, T68): skills the owner keeps on the hub. They are uploaded as a
//! folder or a `.zip`, go to the sessions of their projects as names and hashes in
//! `session.start.skills`, and a worker of their owner fetches them by hash.

mod common;

use std::io::Write;

use common::*;
use serde_json::{json, Value};
use sha2::Digest;

const WS_PATH: &str = "/Users/home-mac/work/hqc";
const SKILL: &str = "---\ndescription: Bench it.\nallowed-tools: Read\n---\nRun scripts/run.sh.\n";

/// `POST /api/skills` with `parts` (field, file name, content) and a `name`.
async fn upload(
    hub: &TestHub,
    parts: &[(&str, &str, Vec<u8>)],
    name: Option<&str>,
) -> (u16, Value) {
    let mut form = reqwest::multipart::Form::new();
    for (field, file, data) in parts {
        form = form.part(
            field.to_string(),
            reqwest::multipart::Part::bytes(data.clone()).file_name(file.to_string()),
        );
    }
    if let Some(n) = name {
        form = form.text("name", n.to_string());
    }
    let r = hub
        .http
        .post(format!("{}/api/skills", hub.base))
        .multipart(form)
        .send()
        .await
        .unwrap();
    let s = r.status().as_u16();
    (s, r.json().await.unwrap_or(Value::Null))
}

async fn upload_folder(hub: &TestHub, skill_md: &str, name: &str) -> (u16, Value) {
    let parts = [
        ("file", "SKILL.md", skill_md.as_bytes().to_vec()),
        ("file", "scripts/run.sh", b"echo hi\n".to_vec()),
        ("file", ".DS_Store", b"junk".to_vec()),
    ];
    upload(hub, &parts, Some(name)).await
}

fn zip_of(files: &[(&str, &str)]) -> Vec<u8> {
    let mut z = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let o = zip::write::SimpleFileOptions::default().unix_permissions(0o644);
    for (p, c) in files {
        z.start_file(*p, o).unwrap();
        z.write_all(c.as_bytes()).unwrap();
    }
    z.finish().unwrap().into_inner()
}

async fn fetch(hub: &TestHub, token: &str, sha: &str) -> (u16, Vec<u8>) {
    let r = hub
        .http
        .get(format!("{}/worker/skills/{sha}", hub.base))
        .bearer_auth(token)
        .send()
        .await
        .unwrap();
    (r.status().as_u16(), r.bytes().await.unwrap().to_vec())
}

#[tokio::test]
async fn a_skill_goes_to_its_projects_and_its_owners_workers() {
    let hub = TestHub::start().await;
    let (s, a) = upload_folder(&hub, SKILL, "bench").await;
    assert_eq!(s, 201, "{a}");
    assert_eq!(a["name"], "bench");
    assert_eq!(a["files"], 2, "{a}");
    assert_eq!(a["description"], "Bench it.");
    assert_eq!(a["allowed_tools"], json!(["Read"]));
    assert_eq!(a["all_projects"], true);
    let sha = a["sha256"].as_str().unwrap().to_string();

    // The same files as a zip under a top folder: the same skill, the same hash, replaced.
    let z = zip_of(&[
        ("bench/SKILL.md", SKILL),
        ("bench/scripts/run.sh", "echo hi\n"),
    ]);
    let (s, b) = upload(&hub, &[("zip", "bench.zip", z)], Some("bench")).await;
    assert_eq!(s, 200, "{b}");
    assert_eq!(
        (b["id"].clone(), b["sha256"].clone()),
        (a["id"].clone(), a["sha256"].clone())
    );
    let (s, f) = hub
        .get(&format!("/api/skills/{}/files", a["id"].as_str().unwrap()))
        .await;
    assert_eq!(s, 200, "{f}");
    assert_eq!(f["files"][1]["path"], "scripts/run.sh");

    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("with skills").await;
    let start = ack_start(&mut w, &sid).await;
    assert_eq!(
        start["payload"]["skills"],
        json!([{"name": "bench", "sha256": sha}]),
        "{start}"
    );

    // The worker fetches it by hash; it is the archive whose hash it is.
    let (s, body) = fetch(&hub, &token, &sha).await;
    assert_eq!(s, 200);
    let got: String = sha2::Sha256::digest(&body)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert_eq!(got, sha);
    assert_eq!(fetch(&hub, "hqcw_not_a_token", &sha).await.0, 401);
    assert_eq!(fetch(&hub, &token, &"0".repeat(64)).await.0, 404);
    assert_eq!(fetch(&hub, &token, "..%2F..").await.0, 404);

    // Another owner's skill is not served to this worker.
    let other = uuid::Uuid::now_v7();
    sqlx::query("INSERT INTO users (id, email, display_name) VALUES ($1, 'o@example.com', 'O')")
        .bind(other)
        .execute(&hub.app.db)
        .await
        .unwrap();
    let foreign = "f".repeat(64);
    sqlx::query(
        "INSERT INTO skills (id, owner_id, name, archive, sha256, size, files)
         VALUES ($1, $2, 'theirs', '\\x00', $3, 1, 1)",
    )
    .bind(uuid::Uuid::now_v7())
    .bind(other)
    .bind(&foreign)
    .execute(&hub.app.db)
    .await
    .unwrap();
    assert_eq!(fetch(&hub, &token, &foreign).await.0, 404);

    // Given to another project only: this session's next start has none.
    let (s, p) = hub.post("/api/projects", json!({"name": "Other"})).await;
    assert_eq!(s, 201, "{p}");
    let (s, v) = hub
        .patch(
            &format!("/api/skills/{}", a["id"].as_str().unwrap()),
            json!({"all_projects": false, "project_ids": [p["id"]]}),
        )
        .await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["project_ids"], json!([p["id"]]));
    let sid2 = hub.create_session("without").await;
    let start = ack_start(&mut w, &sid2).await;
    assert!(start["payload"].get("skills").is_none(), "{start}");

    // Deleted: gone from the list and from the worker.
    assert_eq!(
        hub.delete(&format!("/api/skills/{}", a["id"].as_str().unwrap()))
            .await,
        204
    );
    let (_, list) = hub.get("/api/skills").await;
    assert_eq!(list["skills"], json!([]));
    assert_eq!(fetch(&hub, &token, &sha).await.0, 404);
    hub.finish().await;
}

#[tokio::test]
async fn what_the_owner_uploads_is_checked() {
    let hub = TestHub::start().await;
    for (parts, code, why) in [
        (
            vec![(
                "file",
                "SKILL.md",
                b"---\nhooks:\n  Stop: []\n---\n".to_vec(),
            )],
            422,
            "hooks",
        ),
        (
            vec![("file", "README.md", b"".to_vec())],
            400,
            "no SKILL.md",
        ),
        (
            vec![
                ("file", "SKILL.md", b"".to_vec()),
                ("file", "../x", b"".to_vec()),
            ],
            400,
            "a path out",
        ),
        (
            vec![("file", "SKILL.md", b"---\nname: Bad Name\n---\n".to_vec())],
            400,
            "a bad name",
        ),
        (
            vec![("zip", "x.zip", b"not a zip".to_vec())],
            400,
            "not a zip",
        ),
        (
            vec![
                ("file", "SKILL.md", b"".to_vec()),
                ("file", "big", vec![b'x'; 5 << 20]),
            ],
            413,
            "too large",
        ),
    ] {
        let (s, v) = upload(&hub, &parts, Some("x")).await;
        assert_eq!(s, code, "{why}: {v}");
    }
    let (s, v) = upload(
        &hub,
        &[("file", "SKILL.md", b"---\nhooks: {}\n---\n".to_vec())],
        Some("x"),
    )
    .await;
    assert_eq!((s, v["error"].as_str()), (422, Some("skill_hooks")), "{v}");
    let (_, list) = hub.get("/api/skills").await;
    assert_eq!(list["skills"], json!([]));
    hub.finish().await;
}

const AGENT: &str =
    "---\nname: architect\ndescription: Designs it before the code.\ntools: Read, Grep\n\
                     model: opus\n---\nYou are an architect.\n";

/// `POST /api/skills` with a `kind` part and the given file parts.
async fn upload_kind(hub: &TestHub, kind: &str, parts: &[(&str, &str, Vec<u8>)]) -> (u16, Value) {
    let mut form = reqwest::multipart::Form::new().text("kind", kind.to_string());
    for (field, file, data) in parts {
        form = form.part(
            field.to_string(),
            reqwest::multipart::Part::bytes(data.clone()).file_name(file.to_string()),
        );
    }
    let r = hub
        .http
        .post(format!("{}/api/skills", hub.base))
        .multipart(form)
        .send()
        .await
        .unwrap();
    let s = r.status().as_u16();
    (s, r.json().await.unwrap_or(Value::Null))
}

async fn upload_agent(hub: &TestHub, file: &str, text: &str) -> (u16, Value) {
    upload_kind(hub, "agent", &[("file", file, text.as_bytes().to_vec())]).await
}

#[tokio::test]
async fn an_agent_goes_to_its_projects_and_its_owners_workers() {
    let hub = TestHub::start().await;
    let (s, a) = upload_agent(&hub, "architect.md", AGENT).await;
    assert_eq!(s, 201, "{a}");
    assert_eq!(a["kind"], "agent");
    assert_eq!(a["name"], "architect");
    assert_eq!(a["files"], 1, "{a}");
    assert_eq!(a["size"], AGENT.len(), "{a}");
    assert_eq!(a["description"], "Designs it before the code.");
    assert_eq!(a["allowed_tools"], json!([]));
    assert_eq!(a["all_projects"], true);
    let sha = a["sha256"].as_str().unwrap().to_string();

    // The same name and kind again, under another file name: replaced, same row.
    let (s, b) = upload_agent(&hub, "whatever.txt", AGENT).await;
    assert_eq!(s, 200, "{b}");
    assert_eq!(b["id"], a["id"]);
    let (s, f) = hub
        .get(&format!("/api/skills/{}/files", a["id"].as_str().unwrap()))
        .await;
    assert_eq!(s, 200, "{f}");
    assert_eq!(
        f["files"],
        json!([{"path": "AGENT.md", "size": AGENT.len()}])
    );

    // A skill of the same name is another row.
    let (s, k) = upload_folder(&hub, SKILL, "architect").await;
    assert_eq!(s, 201, "{k}");
    assert_eq!(k["kind"], "skill");
    assert_ne!(k["id"], a["id"]);
    let (_, list) = hub.get("/api/skills").await;
    let kinds: Vec<_> = list["skills"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["kind"].as_str().unwrap())
        .collect();
    assert_eq!(kinds, ["agent", "skill"], "{list}");

    // The session of the project gets both, each in its own list.
    let (_, token) = hub.enroll("home-mac").await;
    let (mut w, _) = FakeWorker::online(&hub, &token, WS_PATH).await;
    let sid = hub.create_session("with an agent").await;
    let start = ack_start(&mut w, &sid).await;
    assert_eq!(
        start["payload"]["agents"],
        json!([{"name": "architect", "sha256": sha}]),
        "{start}"
    );
    assert_eq!(
        start["payload"]["skills"],
        json!([{"name": "architect", "sha256": k["sha256"]}]),
        "{start}"
    );

    // The worker fetches the agent's archive by hash: one entry, AGENT.md.
    let (s, body) = fetch(&hub, &token, &sha).await;
    assert_eq!(s, 200);
    let got: String = sha2::Sha256::digest(&body)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert_eq!(got, sha);
    let mut z = zip::ZipArchive::new(std::io::Cursor::new(body)).unwrap();
    assert_eq!(z.len(), 1);
    let mut text = String::new();
    std::io::Read::read_to_string(&mut z.by_name("AGENT.md").unwrap(), &mut text).unwrap();
    assert_eq!(text, AGENT);

    // Given to another project only: the next start has no agent, and the skill stays.
    let (s, p) = hub.post("/api/projects", json!({"name": "Other"})).await;
    assert_eq!(s, 201, "{p}");
    let (s, v) = hub
        .patch(
            &format!("/api/skills/{}", a["id"].as_str().unwrap()),
            json!({"all_projects": false, "project_ids": [p["id"]]}),
        )
        .await;
    assert_eq!(s, 200, "{v}");
    let sid2 = hub.create_session("without").await;
    let start = ack_start(&mut w, &sid2).await;
    assert!(start["payload"].get("agents").is_none(), "{start}");
    assert!(start["payload"].get("skills").is_some(), "{start}");

    // Deleted: gone from the worker.
    assert_eq!(
        hub.delete(&format!("/api/skills/{}", a["id"].as_str().unwrap()))
            .await,
        204
    );
    assert_eq!(fetch(&hub, &token, &sha).await.0, 404);
    hub.finish().await;
}

#[tokio::test]
async fn what_the_owner_uploads_as_an_agent_is_checked() {
    let hub = TestHub::start().await;
    for key in [
        "hooks",
        "mcpServers",
        "permissionMode",
        "memory",
        "isolation",
        "someKeyOfALaterVersion",
    ] {
        let text = format!("---\nname: x\ndescription: d\n{key}:\n  a: b\n---\n");
        let (s, v) = upload_agent(&hub, "x.md", &text).await;
        assert_eq!(
            (s, v["error"].as_str()),
            (422, Some("agent_key")),
            "{key}: {v}"
        );
    }
    for (parts, code, why) in [
        (
            vec![(
                "file",
                "x.md",
                b"---\nname: x\n---\nNo description.\n".to_vec(),
            )],
            400,
            "no description",
        ),
        (
            vec![("file", "x.md", b"---\ndescription: d\n---\n".to_vec())],
            400,
            "no name",
        ),
        (
            vec![(
                "file",
                "x.md",
                b"---\nname: Bad Name\ndescription: d\n---\n".to_vec(),
            )],
            400,
            "a bad name",
        ),
        (
            vec![
                ("file", "a.md", AGENT.as_bytes().to_vec()),
                ("file", "b.md", AGENT.as_bytes().to_vec()),
            ],
            400,
            "two files",
        ),
        (
            vec![("zip", "x.zip", zip_of(&[("AGENT.md", AGENT)]))],
            400,
            "a zip",
        ),
        (vec![], 400, "no file"),
        (
            vec![(
                "file",
                "x.md",
                format!("---\nname: x\ndescription: d\n---\n{}", "x".repeat(1 << 20)).into_bytes(),
            )],
            413,
            "over a MiB",
        ),
    ] {
        let (s, v) = upload_kind(&hub, "agent", &parts).await;
        assert_eq!(s, code, "{why}: {v}");
    }
    let (s, v) = upload_kind(
        &hub,
        "banana",
        &[("file", "x.md", AGENT.as_bytes().to_vec())],
    )
    .await;
    assert_eq!(s, 400, "{v}");
    let (_, list) = hub.get("/api/skills").await;
    assert_eq!(list["skills"], json!([]));
    hub.finish().await;
}

/// `n` rows of `kind` for the test hub's owner, straight into the table.
async fn fill(hub: &TestHub, kind: &str, n: usize) {
    let owner: uuid::Uuid = sqlx::query_scalar("SELECT id FROM users WHERE email = $1")
        .bind(&hub.email)
        .fetch_one(&hub.app.db)
        .await
        .unwrap();
    for i in 0..n {
        sqlx::query(
            "INSERT INTO skills (id, owner_id, kind, name, archive, sha256, size, files)
             VALUES ($1, $2, $3, $4, '\\x00', $5, 1, 1)",
        )
        .bind(uuid::Uuid::now_v7())
        .bind(owner)
        .bind(kind)
        .bind(format!("{kind}-{i}"))
        .bind(format!("{:064x}", i))
        .execute(&hub.app.db)
        .await
        .unwrap();
    }
}

#[tokio::test]
async fn skills_and_agents_are_counted_apart() {
    let hub = TestHub::start().await;
    // The owner's row exists once the hub has seen a request.
    assert_eq!(hub.get("/api/skills").await.0, 200);

    // A hundred skills leave room for an agent, not for another skill.
    fill(&hub, "skill", 100).await;
    let (s, a) = upload_agent(&hub, "architect.md", AGENT).await;
    assert_eq!(s, 201, "{a}");
    let (s, v) = upload_folder(&hub, SKILL, "one-more").await;
    assert_eq!(
        (s, v["error"].as_str()),
        (409, Some("too_many_skills")),
        "{v}"
    );

    // A hundred agents: no new one, but the same name still replaces.
    fill(&hub, "agent", 99).await;
    let extra = "---\nname: extra\ndescription: One too many.\n---\nHi.\n";
    let (s, v) = upload_agent(&hub, "extra.md", extra).await;
    assert_eq!(
        (s, v["error"].as_str()),
        (409, Some("too_many_agents")),
        "{v}"
    );
    let (s, b) = upload_agent(&hub, "architect.md", AGENT).await;
    assert_eq!(s, 200, "{b}");
    assert_eq!(b["id"], a["id"]);
    hub.finish().await;
}
