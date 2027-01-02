//! The Codex adapter against a fake App Server over in-memory pipes (schema of Codex 0.177.3).

use crate::sys::Canonical;
use std::collections::HashMap;
use std::io;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use hqc_proto::event::{
    ApiRetry, ApprovalCanonical, ContextCompacted, EventKind, LiveKind, LiveSubagent,
    RequestSubagent, SessionState, TaskUsage,
};
use hqc_proto::frame::{Activity, LimitWindow, Limits, PermissionMode, Runtime, SessionInput};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, watch};
use uuid::Uuid;

use super::*;
use crate::adapter::claude_code::engine::{
    CONTEXT_COMPACTED, CONTEXT_COMPACTED_TEXT, MODEL_FALLBACK, RUNTIME_NOTICE, TASK_NOTIFICATION,
};
use crate::adapter::claude_code::process::{ExitInfo, Spawned};

#[derive(Clone, Default)]
struct FakeCodex {
    got: Arc<Mutex<Vec<Value>>>,
    commands: Arc<Mutex<Vec<CommandSpec>>>,
    signed_out: bool,
    /// `thread/resume` answers with another thread (it lost the old one).
    lost: bool,
    /// The stored token count Codex replays to a client that resumed a thread.
    replay: Option<Value>,
    /// The replay comes before `thread/resume` is answered, so before the adapter knows the
    /// thread; else with the first `turn/start`.
    replay_early: bool,
    /// The signals sent to the processes it spawned.
    signals: Arc<Mutex<Vec<Sig>>>,
}

impl FakeCodex {
    fn got(&self) -> Vec<Value> {
        self.got.lock().unwrap().clone()
    }
    fn calls(&self, method: &str) -> Vec<Value> {
        self.got()
            .into_iter()
            .filter(|v| v["method"] == method)
            .collect()
    }
}

async fn send(out: &mut tokio::io::DuplexStream, v: Value) {
    out.write_all(format!("{v}\n").as_bytes()).await.unwrap();
}

fn note(method: &str, params: Value) -> Value {
    json!({"method": method, "params": params})
}

impl Spawner for FakeCodex {
    fn spawn(&self, cmd: &CommandSpec) -> io::Result<Spawned> {
        self.commands.lock().unwrap().push(cmd.clone());
        let (stdin, agent_in) = tokio::io::duplex(1 << 20);
        let (mut out, stdout) = tokio::io::duplex(1 << 20);
        let (sig_tx, sig_rx) = watch::channel::<Option<Sig>>(None);
        let me = self.clone();
        let mut stop = sig_rx.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(agent_in).lines();
            let mut turns = 0;
            // Frames a `play` turn sends once its server request of that id is answered.
            let mut on_answer: HashMap<String, Vec<Value>> = HashMap::new();
            let play = async {
                while let Ok(Some(line)) = lines.next_line().await {
                    let v: Value = serde_json::from_str(&line).unwrap();
                    me.got.lock().unwrap().push(v.clone());
                    let id = v["id"].clone();
                    let reply = |result: Value| json!({"id": id, "result": result});
                    match v["method"].as_str() {
                        Some("initialize") => {
                            send(
                                &mut out,
                                reply(json!({"codexHome": "/h/.codex", "platformFamily": "unix",
                                "platformOs": "macos", "userAgent": "codex"})),
                            )
                            .await
                        }
                        Some("account/read") => {
                            let account = if me.signed_out {
                                json!({"requiresOpenaiAuth": true, "account": null})
                            } else {
                                json!({"requiresOpenaiAuth": true,
                                    "account": {"type": "chatgpt", "email": "a@b", "planType": "plus"}})
                            };
                            send(&mut out, reply(account)).await
                        }
                        Some("account/rateLimits/read") => {
                            // The whole state: the reached limit is gone.
                            let w = |used: i64, mins: i64, resets: i64| json!({"usedPercent": used, "windowDurationMins": mins, "resetsAt": resets});
                            send(&mut out, reply(json!({"rateLimits": {"limitId": "codex", "primary": w(20, 300, 1796950000),
                                "secondary": w(40, 10080, 1796918200), "rateLimitReachedType": null}, "rateLimitsByLimitId": null}))).await
                        }
                        Some("thread/start") => {
                            send(&mut out, reply(json!({"thread": {"id": "th1"}, "model": "gpt-5.6-codex"}))).await
                        }
                        Some("thread/resume") => {
                            if let Some(r) = me.replay.clone().filter(|_| me.replay_early) {
                                send(&mut out, r).await;
                            }
                            let tid = if me.lost {
                                "other"
                            } else {
                                v["params"]["threadId"].as_str().unwrap()
                            };
                            send(&mut out, reply(json!({"thread": {"id": tid}, "model": "gpt-5.4"}))).await
                        }
                        Some("turn/start") if v["params"]["input"][0]["text"] == "toobig" => {
                            send(&mut out, json!({"id": id, "error": {"code": -32600, "message": "input too large"}})).await
                        }
                        Some("turn/start") => {
                            turns += 1;
                            let first = me.replay.clone().filter(|_| turns == 1);
                            if let Some(r) = first.filter(|_| !me.replay_early) {
                                send(&mut out, r).await;
                            }
                            let tid = format!("u{turns}");
                            let text = v["params"]["input"][0]["text"]
                                .as_str()
                                .unwrap_or("")
                                .to_string();
                            send(&mut out, reply(json!({"turn": {"id": tid, "clientTurnId": null, "rootTurnId": tid, "items": [], "itemsView": "notLoaded", "status": "inProgress"}}))).await;
                            send(&mut out, note("turn/started", json!({"threadId": "th1", "turn": {"id": tid, "clientTurnId": null, "rootTurnId": tid, "items": [], "itemsView": "notLoaded", "status": "inProgress"}}))).await;
                            if let Some(rest) = text.strip_prefix("runat ") {
                                // `runat <cwd> <command>`: an approval with that `cwd`.
                                let (cwd, cmd) = rest.split_once(' ').unwrap();
                                send(&mut out, json!({"id": 900, "method": "item/commandExecution/requestApproval",
                                    "params": {"threadId": "th1", "turnId": tid, "itemId": "c1", "startedAtMs": 1,
                                        "command": cmd, "cwd": cwd}})).await;
                            } else if let Some(cmd) = text.strip_prefix("run ") {
                                send(&mut out, note("item/started", json!({"threadId": "th1", "turnId": tid, "startedAtMs": 1,
                                    "item": {"type": "commandExecution", "id": "c1", "command": cmd, "commandActions": [], "cwd": "/w", "status": "inProgress"}}))).await;
                                send(&mut out, json!({"id": 900, "method": "item/commandExecution/requestApproval",
                                    "params": {"threadId": "th1", "turnId": tid, "itemId": "c1", "startedAtMs": 1, "command": cmd}})).await;
                            } else if let Some(rest) = text.strip_prefix("mcp ") {
                                // `mcp <server> <tool>`: Codex asks to approve that call.
                                let (server, tool) = rest.split_once(' ').unwrap();
                                send(&mut out, json!({"id": 901, "method": "mcpServer/elicitation/request",
                                    "params": {"threadId": "th1", "turnId": tid, "serverName": server, "mode": "form",
                                        "message": format!("Allow the {server} MCP server to run tool \"{tool}\"?"),
                                        "requestedSchema": {"type": "object", "properties": {}},
                                        "_meta": {"codex_approval_kind": "mcp_tool_call", "persist": ["session", "always"],
                                            "tool_name": tool, "tool_params": {"title": "x"}}}})).await;
                            } else if let Some(form) = text.strip_prefix("elicit ") {
                                // `elicit <json>`: the server `deploy` asks with these params.
                                let mut params: Value = serde_json::from_str(form).unwrap();
                                params["threadId"] = json!("th1");
                                params["serverName"] = json!("deploy");
                                send(&mut out, json!({"id": 902, "method": "mcpServer/elicitation/request", "params": params})).await;
                            } else if text == "net" {
                                // A network approval: no command, only its context.
                                send(&mut out, json!({"id": 900, "method": "item/commandExecution/requestApproval",
                                    "params": {"threadId": "th1", "turnId": tid, "itemId": "c1", "startedAtMs": 1,
                                        "networkApprovalContext": {"host": "example.com", "protocol": "https"}}})).await;
                            } else if text == "patch" {
                                // A patch that writes outside the writable roots.
                                send(&mut out, json!({"id": 900, "method": "item/fileChange/requestApproval",
                                    "params": {"threadId": "th1", "turnId": tid, "itemId": "f1", "startedAtMs": 1,
                                        "reason": "write outside the workspace", "grantRoot": "/etc"}})).await;
                            } else if let Some(script) = text.strip_prefix("play ") {
                                // `play {"frames": [...], "on_answer": {"<id>": [...]}}`: these
                                // frames now, those once request <id> is answered. A number
                                // in `frames` is a wait in milliseconds.
                                let script: Value = serde_json::from_str(script).unwrap();
                                for f in script["frames"].as_array().unwrap() {
                                    match f.as_u64() {
                                        Some(ms) => tokio::time::sleep(Duration::from_millis(ms)).await,
                                        None => send(&mut out, f.clone()).await,
                                    }
                                }
                                if let Some(m) = script["on_answer"].as_object() {
                                    for (id, frames) in m {
                                        on_answer.insert(id.clone(), frames.as_array().unwrap().clone());
                                    }
                                }
                            } else if text == "wait" {
                                // Runs until interrupted.
                            } else {
                                send(&mut out, note("item/agentMessage/delta", json!({"threadId": "th1", "turnId": tid, "itemId": "m1", "delta": "Hi "}))).await;
                                send(&mut out, note("item/agentMessage/delta", json!({"threadId": "th1", "turnId": tid, "itemId": "m1", "delta": "there"}))).await;
                                // Another thread's (a subagent's) text is not this session's.
                                send(&mut out, note("item/agentMessage/delta", json!({"threadId": "sub", "turnId": "x", "itemId": "m9", "delta": "NOT MINE"}))).await;
                                send(&mut out, note("turn/plan/updated", json!({"threadId": "th1", "turnId": tid,
                                    "plan": [{"step": "Read", "status": "completed"}, {"step": "Write", "status": "inProgress"}]}))).await;
                                send(&mut out, note("thread/tokenUsage/updated", json!({"threadId": "th1", "turnId": tid,
                                    "tokenUsage": {"modelContextWindow": 400000,
                                        "last": {"inputTokens": 1000, "outputTokens": 20, "cachedInputTokens": 700, "cacheWriteInputTokens": 100, "reasoningOutputTokens": 5, "totalTokens": 1020},
                                        "total": {"inputTokens": 5000, "outputTokens": 100, "cachedInputTokens": 700, "cacheWriteInputTokens": 100, "reasoningOutputTokens": 5, "totalTokens": 5100}}}))).await;
                                send(&mut out, note("turn/completed", json!({"threadId": "th1", "turn": {"id": tid, "items": [], "status": "completed"}}))).await;
                            }
                        }
                        Some("turn/steer") => {
                            send(
                                &mut out,
                                reply(json!({"turnId": v["params"]["expectedTurnId"]})),
                            )
                            .await
                        }
                        Some("turn/interrupt") => {
                            send(&mut out, reply(json!({}))).await;
                            let (thread, tid) = (v["params"]["threadId"].clone(), v["params"]["turnId"].clone());
                            send(&mut out, note("turn/completed", json!({"threadId": thread, "turn": {"id": tid, "items": [], "status": "interrupted"}}))).await;
                        }
                        None if id == json!(901) || id == json!(902) => {
                            send(&mut out, note("turn/completed", json!({"threadId": "th1", "turn": {"id": "u1", "items": [], "status": "completed"}}))).await;
                        }
                        None if on_answer.contains_key(&id.to_string()) => {
                            for f in on_answer.remove(&id.to_string()).unwrap() {
                                send(&mut out, f).await;
                            }
                        }
                        None if id == json!(900) => {
                            let ok = v["result"]["decision"] != "decline";
                            send(&mut out, note("item/completed", json!({"threadId": "th1", "turnId": "u1", "completedAtMs": 2,
                                "item": {"type": "commandExecution", "id": "c1", "command": "x", "commandActions": [], "cwd": "/w",
                                    "status": if ok { "completed" } else { "declined" }, "aggregatedOutput": "done", "exitCode": 0, "durationMs": 4321}}))).await;
                            send(&mut out, note("turn/completed", json!({"threadId": "th1", "turn": {"id": "u1", "items": [], "status": "completed"}}))).await;
                        }
                        _ => {}
                    }
                }
            };
            tokio::select! {
                _ = play => {}
                _ = stop.wait_for(Option::is_some) => {}
            }
        });
        let signals = self.signals.clone();
        let signal = Box::new(move |s: Sig| {
            signals.lock().unwrap().push(s);
            let _ = sig_tx.send(Some(s));
            Ok(())
        });
        let mut rx = sig_rx;
        let exit = Box::pin(async move {
            let _ = rx.wait_for(Option::is_some).await;
            Ok(ExitInfo {
                code: None,
                signal: Some(15),
            })
        });
        Ok(Spawned {
            pid: None,
            stdin: Box::pin(stdin),
            stdout: Box::pin(stdout),
            stderr: None,
            signal,
            exit,
        })
    }
}

fn spec(workdir: &std::path::Path) -> StartSpec {
    let workdir = workdir.canonical().unwrap();
    StartSpec {
        agent_config: Default::default(),
        session_id: Uuid::now_v7(),
        runtime: Runtime::Codex,
        model: Some("gpt-5.6".into()),
        workspace: workdir.clone(),
        workdir,
        environment: Arc::new(crate::config::Environment::default_of(
            &crate::permissions::Permissions::default(),
        )),
        runtime_session_id: None,
        system_prompt: None,
        disallowed_tools: vec![],
        auto_approve: false,
        session_token: crate::token::Secret::new("st"),
        ask_timeout_s: 600,
        file_limits: Default::default(),
        permission_mode: PermissionMode::Ask,
        folder_rules: None,
        has_history: false,
        provider: None,
        provider_refused: None,
        secrets: None,
        browser: false,
        browser_refused: None,
        mcp_servers: vec![],
        local_mcp: None,
        skills: vec![],
        agent_api: false,
        trigger: false,
        task_tools: false,
        agents: vec![],
        skill_dir: None,
        acp_agent: None,
        fork: None,
        approver: false,
        decider: false,
    }
}

fn adapters(fake: &FakeCodex) -> CodexAdapters {
    adapters_with_grace(fake, Duration::from_secs(5))
}

fn adapters_with_grace(fake: &FakeCodex, stop_grace: Duration) -> CodexAdapters {
    let dir = std::env::temp_dir().join("hqc-codex-tests");
    CodexAdapters::new(
        CodexOptions {
            codex: Some(Arc::new(CodexConfig {
                command: "/opt/test/codex".into(),
            })),
            mcp: Some(McpLaunch {
                program: "/opt/test/hqc-worker".into(),
                socket: dir.join("mcp.sock"),
                bin_dir: dir.join("bin"),
            }),
            ssh: crate::ssh::Store::in_home(&dir),
            setup_timeout: Duration::from_secs(5),
            answer_timeout: Duration::from_secs(2),
            stop_grace,
            kill_grace: Duration::from_millis(100),
        },
        Arc::new(fake.clone()),
    )
}

fn input(text: &str) -> SessionInput {
    SessionInput {
        session_id: Uuid::nil(),
        event_id: Uuid::now_v7(),
        text: text.into(),
        artifact_ids: vec![],
        peer_prefix: vec![],
        peer: None,
        schedule_id: None,
        trigger_id: None,
        human: true,
        approval: None,
        quiet: false,
        moved: false,
        answers_question: false,
        after_turn: false,
    }
}

async fn until(
    rx: &mut mpsc::Receiver<AdapterEvent>,
    pred: impl Fn(&AdapterEvent) -> bool,
) -> Vec<AdapterEvent> {
    let mut seen = Vec::new();
    loop {
        let e = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap_or_else(|_| panic!("timed out; seen: {seen:#?}"))
            .expect("events end");
        let done = pred(&e);
        seen.push(e);
        if done {
            return seen;
        }
    }
}

fn kinds(events: &[AdapterEvent]) -> Vec<&EventKind> {
    events
        .iter()
        .filter_map(|e| match e {
            AdapterEvent::Event(e) => Some(&e.kind),
            AdapterEvent::ToolResult { event, .. } => Some(&event.kind),
            _ => None,
        })
        .collect()
}

async fn started(
    fake: &FakeCodex,
    s: &StartSpec,
) -> (Box<dyn Adapter>, mpsc::Receiver<AdapterEvent>) {
    let (tx, mut rx) = mpsc::channel(256);
    let mut ad = adapters(fake).create(s, tx);
    ad.start(s).await.unwrap();
    until(&mut rx, |e| matches!(e, AdapterEvent::PermissionMode(_))).await;
    (ad, rx)
}

#[test]
fn only_the_pinned_versions_are_spoken() {
    assert!(supported("0.177.0"));
    assert!(supported("0.177.3"));
    assert!(!supported("0.176.9"));
    assert!(!supported("0.172.0"));
    assert!(!supported("0.178.0"));
}

/// `model/list` of 0.177.3: efforts are free strings (`persistent` is new) and pass through as
/// they come; `serviceTiers` and the rest are not read.
#[test]
fn the_model_list_passes_any_effort_through() {
    let models = json!({"data": [
        {"id": "gpt-6.3-astra", "model": "gpt-6.3-astra", "displayName": "GPT-6.3-Astra",
         "isDefault": true, "hidden": false, "defaultReasoningEffort": "medium",
         "defaultServiceTier": null, "serviceTiers": [{"id": "priority"}],
         "supportedReasoningEfforts": [
            {"reasoningEffort": "high", "description": "h"},
            {"reasoningEffort": "persistent", "description": "p"}]},
        {"id": "old", "model": "old", "displayName": "Old", "isDefault": false, "hidden": true,
         "supportedReasoningEfforts": []}
    ]});
    assert_eq!(
        model_list(&models),
        vec![
            json!({"id": "gpt-6.3-astra", "name": "GPT-6.3-Astra", "default": true,
                    "efforts": ["high", "persistent"]})
        ]
    );
}

#[tokio::test]
async fn a_thread_starts_in_the_sessions_mode_with_hqcs_servers() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeCodex::default();
    let s = spec(dir.path());
    let (tx, mut rx) = mpsc::channel(256);
    let mut ad = adapters(&fake).create(&s, tx);
    ad.start(&s).await.unwrap();
    let seen = until(&mut rx, |e| matches!(e, AdapterEvent::PermissionMode(_))).await;
    assert!(seen.contains(&AdapterEvent::RuntimeSessionId("th1".into())));
    assert_eq!(
        seen.last(),
        Some(&AdapterEvent::PermissionMode(PermissionMode::Ask))
    );
    let got = fake.got();
    // App Server messages carry no `jsonrpc` field.
    assert!(got.iter().all(|v| v.get("jsonrpc").is_none()), "{got:?}");
    assert_eq!(got[0]["method"], "initialize");
    assert_eq!(got[1]["method"], "initialized");
    let start = &fake.calls("thread/start")[0]["params"];
    assert_eq!(start["approvalPolicy"], "on-request");
    assert_eq!(start["sandbox"], "read-only");
    assert_eq!(start["model"], "gpt-5.6");
    assert_eq!(
        start["config"]["mcp_servers"]["hqc"]["command"],
        "/opt/test/hqc-worker"
    );
    // The token never goes into the thread's config: the App Server's environment holds it, and
    // the MCP server names it.
    assert_eq!(
        start["config"]["mcp_servers"]["hqc"]["env_vars"],
        json!(["HQC_SESSION_TOKEN"])
    );
    assert!(!start.to_string().contains("\"st\""), "{start}");
    // Without the hub's API the server is started without its flag (SPEC 0.314).
    assert!(start["config"]["mcp_servers"]["hqc"].get("env").is_none());
    assert_eq!(
        start["config"]["shell_environment_policy"]["exclude"],
        json!(["HQC_*"])
    );
    let env = fake.commands.lock().unwrap()[0].env.clone();
    assert!(env.contains(&("HQC_SESSION_TOKEN".to_string(), "st".to_string())));
    assert_eq!(
        fake.commands.lock().unwrap()[0].args,
        vec!["app-server".to_string()]
    );
    ad.kill().await.unwrap();
}

#[tokio::test]
async fn hqcs_server_lists_the_hubs_api_when_the_hub_gives_it() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeCodex::default();
    let mut s = spec(dir.path());
    s.agent_api = true;
    let (tx, mut rx) = mpsc::channel(256);
    let mut ad = adapters(&fake).create(&s, tx);
    ad.start(&s).await.unwrap();
    until(&mut rx, |e| matches!(e, AdapterEvent::PermissionMode(_))).await;
    let start = &fake.calls("thread/start")[0]["params"];
    assert_eq!(
        start["config"]["mcp_servers"]["hqc"]["env"],
        json!({"HQC_AGENT_API": "1"})
    );
    ad.kill().await.unwrap();
}

#[tokio::test]
async fn a_turn_streams_its_answer_plan_and_usage() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeCodex::default();
    let s = spec(dir.path());
    let (mut ad, mut rx) = started(&fake, &s).await;
    let i = input("hello");
    ad.input(&i).await.unwrap();
    let seen = until(&mut rx, |e| matches!(e, AdapterEvent::TurnEnded { .. })).await;
    let k = kinds(&seen);
    let finals: Vec<_> = k
        .iter()
        .filter_map(|k| match k {
            EventKind::AgentMessage {
                text,
                r#final: true,
                in_reply_to,
                ..
            } => Some((text.clone(), *in_reply_to)),
            _ => None,
        })
        .collect();
    assert_eq!(finals, vec![("Hi there".to_string(), Some(i.event_id))]);
    assert!(k
        .iter()
        .any(|k| matches!(k, EventKind::Tasks { items } if items.len() == 2)));
    assert!(k.iter().any(|k| matches!(
        k,
        EventKind::Usage {
            input_tokens: 200,
            output_tokens: 20,
            cache_read: Some(700),
            cache_write: Some(100),
            context_tokens: Some(1020),
            context_limit: Some(400000),
            session_tokens: Some(5100),
            ..
        }
    )));
    // The first turn sends no policy: the thread started in its mode.
    let turn = &fake.calls("turn/start")[0]["params"];
    assert!(turn.get("sandboxPolicy").is_none(), "{turn}");
    ad.kill().await.unwrap();
}

/// A reasoning's time runs from its item's start, or from its first summary delta when no start
/// came; one without a summary leaves nothing to the next.
#[tokio::test]
async fn a_reasoning_is_timed() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeCodex::default();
    let s = spec(dir.path());
    let (mut ad, mut rx) = started(&fake, &s).await;
    let item = |method: &str, id: &str| {
        note(
            method,
            json!({"threadId": "th1", "turnId": "u1", "item": {"type": "reasoning", "id": id}}),
        )
    };
    let delta = |id: &str, text: &str| {
        note(
            "item/reasoning/summaryTextDelta",
            json!({"threadId": "th1", "turnId": "u1", "itemId": id, "delta": text}),
        )
    };
    const WAIT: u64 = 500;
    let frames = json!([
        item("item/started", "r1"),
        WAIT,
        delta("r1", "Started."),
        item("item/completed", "r1"),
        item("item/started", "r2"),
        item("item/completed", "r2"),
        WAIT,
        delta("r3", "Not started."),
        item("item/completed", "r3"),
        note(
            "turn/completed",
            json!({"threadId": "th1", "turn": {"id": "u1", "items": [], "status": "completed"}})
        ),
    ]);
    ad.input(&input(&format!("play {}", json!({ "frames": frames }))))
        .await
        .unwrap();
    let seen = until(&mut rx, |e| matches!(e, AdapterEvent::TurnEnded { .. })).await;
    let thoughts: Vec<_> = kinds(&seen)
        .into_iter()
        .filter_map(|k| match k {
            EventKind::AgentThinking { text, duration_ms } => {
                Some((text.as_str(), duration_ms.unwrap() >= WAIT / 2))
            }
            _ => None,
        })
        .collect();
    assert_eq!(thoughts, [("Started.", true), ("Not started.", false)]);
    ad.kill().await.unwrap();
}

#[tokio::test]
async fn a_denied_command_is_declined_and_another_is_asked() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeCodex::default();
    let s = spec(dir.path());
    let (mut ad, mut rx) = started(&fake, &s).await;
    ad.input(&input("run sudo rm -rf /x")).await.unwrap();
    let seen = until(&mut rx, |e| matches!(e, AdapterEvent::TurnEnded { .. })).await;
    assert!(kinds(&seen)
        .iter()
        .any(|k| matches!(k, EventKind::System { code, .. } if code == POLICY_DENIED)));
    assert!(!kinds(&seen)
        .iter()
        .any(|k| matches!(k, EventKind::ApprovalRequest { .. })));
    let answer = fake
        .got()
        .into_iter()
        .find(|v| v["id"] == 900 && v.get("result").is_some())
        .unwrap();
    assert_eq!(answer["result"]["decision"], "decline");
    ad.kill().await.unwrap();

    let fake = FakeCodex::default();
    let (mut ad, mut rx) = started(&fake, &s).await;
    ad.input(&input("run cargo build")).await.unwrap();
    let seen = until(&mut rx, |e| {
        matches!(e, AdapterEvent::Event(ev) if matches!(ev.kind, EventKind::ApprovalRequest { .. }))
    })
    .await;
    let Some(EventKind::ApprovalRequest {
        request_id,
        options,
        args_preview,
        ..
    }) = kinds(&seen).into_iter().last().cloned()
    else {
        panic!("no card")
    };
    assert_eq!(
        args_preview.as_deref(),
        Some(r#"{"command":"cargo build"}"#)
    );
    assert_eq!(
        options
            .iter()
            .map(|o| (o.id.as_str(), o.canonical))
            .collect::<Vec<_>>(),
        vec![
            ("accept", ApprovalCanonical::Once),
            ("acceptForSession", ApprovalCanonical::Session),
            ("decline", ApprovalCanonical::Deny),
            ("cancel", ApprovalCanonical::Deny)
        ]
    );
    ad.answer_approval(&request_id, "acceptForSession", None)
        .await
        .unwrap();
    let seen = until(&mut rx, |e| matches!(e, AdapterEvent::TurnEnded { .. })).await;
    assert!(kinds(&seen)
        .iter()
        .any(|k| matches!(k, EventKind::ToolResult { error: false, .. })));
    let answer = fake
        .got()
        .into_iter()
        .find(|v| v["id"] == 900 && v.get("result").is_some())
        .unwrap();
    assert_eq!(answer["result"]["decision"], "acceptForSession");
    ad.kill().await.unwrap();
}

#[tokio::test]
async fn a_command_card_shows_the_script_and_codexs_duration() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeCodex::default();
    let s = spec(dir.path());
    let (mut ad, mut rx) = started(&fake, &s).await;
    ad.input(&input("run /bin/zsh -lc 'cargo test'"))
        .await
        .unwrap();
    let seen = until(&mut rx, |e| {
        matches!(e, AdapterEvent::Event(ev) if matches!(ev.kind, EventKind::ApprovalRequest { .. }))
    })
    .await;
    assert!(kinds(&seen).iter().any(|k| matches!(
        k,
        EventKind::ToolCall { tool, args_preview, .. } if tool == "Bash" && args_preview == r#"{"command":"cargo test"}"#
    )));
    let Some(EventKind::ApprovalRequest { request_id, .. }) =
        kinds(&seen).into_iter().last().cloned()
    else {
        panic!("no card")
    };
    ad.answer_approval(&request_id, "accept", None)
        .await
        .unwrap();
    let seen = until(&mut rx, |e| matches!(e, AdapterEvent::TurnEnded { .. })).await;
    assert!(kinds(&seen).iter().any(|k| matches!(
        k,
        EventKind::ToolResult {
            duration_ms: Some(4321),
            ..
        }
    )));
    ad.kill().await.unwrap();
}

#[tokio::test]
async fn input_during_a_turn_steers_it_and_stop_interrupts() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeCodex::default();
    let s = spec(dir.path());
    let (mut ad, mut rx) = started(&fake, &s).await;
    ad.input(&input("wait")).await.unwrap();
    until(&mut rx, |e| matches!(e, AdapterEvent::InputAccepted { .. })).await;
    // `turn/started` gives the turn's id; then it takes input.
    for _ in 0..100 {
        if ad.can_inject() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let more = input("also this");
    assert!(ad.inject_with(&more, &[]).await.unwrap());
    let seen = until(&mut rx, |e| matches!(e, AdapterEvent::InputAccepted { .. })).await;
    assert!(seen.contains(&AdapterEvent::InputAccepted {
        event_id: more.event_id,
        joined: true
    }));
    let steer = &fake.calls("turn/steer")[0]["params"];
    assert_eq!(steer["expectedTurnId"], "u1");
    ad.stop().await.unwrap();
    let seen = until(&mut rx, |e| matches!(e, AdapterEvent::TurnEnded { .. })).await;
    assert!(!kinds(&seen)
        .iter()
        .any(|k| matches!(k, EventKind::AgentMessage { r#final: true, .. })));
    assert_eq!(fake.calls("turn/interrupt")[0]["params"]["turnId"], "u1");
    ad.kill().await.unwrap();
}

/// The timer after a Stop ends Codex only if the turn it stopped is still running: the turn that
/// follows (a mode switch's continuation) is not its to kill.
#[tokio::test]
async fn a_turn_after_a_stop_is_not_killed_by_the_stops_timer() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeCodex::default();
    let s = spec(dir.path());
    let (tx, mut rx) = mpsc::channel(256);
    let mut ad = adapters_with_grace(&fake, Duration::from_millis(300)).create(&s, tx);
    ad.start(&s).await.unwrap();
    until(&mut rx, |e| matches!(e, AdapterEvent::PermissionMode(_))).await;
    ad.input(&input("wait")).await.unwrap();
    until(&mut rx, |e| matches!(e, AdapterEvent::InputAccepted { .. })).await;
    // `turn/started` gives the turn's id, which the interrupt names.
    for _ in 0..100 {
        if ad.can_inject() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    ad.stop().await.unwrap();
    until(&mut rx, |e| matches!(e, AdapterEvent::TurnEnded { .. })).await;
    ad.input(&input("wait")).await.unwrap();
    until(&mut rx, |e| matches!(e, AdapterEvent::InputAccepted { .. })).await;
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert_eq!(*fake.signals.lock().unwrap(), []);
    ad.kill().await.unwrap();
}

#[tokio::test]
async fn a_mode_goes_with_the_next_turn_and_only_when_it_changed() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeCodex::default();
    let s = spec(dir.path());
    let (mut ad, mut rx) = started(&fake, &s).await;
    ad.set_permission_mode(PermissionMode::Auto).await.unwrap();
    until(&mut rx, |e| {
        *e == AdapterEvent::PermissionMode(PermissionMode::Auto)
    })
    .await;
    for _ in 0..2 {
        ad.input(&input("hello")).await.unwrap();
        until(&mut rx, |e| matches!(e, AdapterEvent::TurnEnded { .. })).await;
    }
    let turns = fake.calls("turn/start");
    assert_eq!(turns[0]["params"]["approvalPolicy"], "on-request");
    assert_eq!(
        turns[0]["params"]["sandboxPolicy"],
        json!({"type": "workspaceWrite"})
    );
    // Never Codex's own reviewer: the worker answers what the sandbox asks.
    assert_eq!(turns[0]["params"]["approvalsReviewer"], "user");
    assert!(turns[1]["params"].get("sandboxPolicy").is_none());
    // During a turn a switch is refused: the supervisor asks again before the next one.
    ad.input(&input("wait")).await.unwrap();
    until(&mut rx, |e| matches!(e, AdapterEvent::InputAccepted { .. })).await;
    assert!(ad.set_permission_mode(PermissionMode::Ask).await.is_err());
    // The turn runs in Auto: a switch to Ask needs it stopped, one to Auto does not.
    assert!(ad.turn_keeps_mode(PermissionMode::Ask));
    assert!(!ad.turn_keeps_mode(PermissionMode::Auto));
    ad.kill().await.unwrap();
}

#[tokio::test]
async fn a_signed_out_codex_fails_the_start_with_a_line() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeCodex {
        signed_out: true,
        ..FakeCodex::default()
    };
    let s = spec(dir.path());
    let (tx, mut rx) = mpsc::channel(256);
    let mut ad = adapters(&fake).create(&s, tx);
    assert!(ad.start(&s).await.is_err());
    until(&mut rx, |e| {
        matches!(e, AdapterEvent::Event(ev) if matches!(&ev.kind, EventKind::System { code, .. } if code == AGENT_SIGNED_OUT))
    })
    .await;
    assert!(fake.calls("thread/start").is_empty());
}

#[tokio::test]
async fn a_thread_is_resumed_and_a_lost_one_started_anew() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = spec(dir.path());
    s.runtime_session_id = Some("th1".into());
    let fake = FakeCodex::default();
    let (mut ad, _rx) = started(&fake, &s).await;
    assert_eq!(
        fake.calls("thread/resume")[0]["params"]["excludeTurns"],
        true
    );
    // In the session's folder: a moved session goes on there (SPEC §6, §8.6).
    assert_eq!(
        fake.calls("thread/resume")[0]["params"]["cwd"],
        s.workdir.display().to_string()
    );
    assert!(fake.calls("thread/start").is_empty());
    ad.kill().await.unwrap();

    let fake = FakeCodex {
        lost: true,
        ..FakeCodex::default()
    };
    let (tx, mut rx) = mpsc::channel(256);
    let mut ad = adapters(&fake).create(&s, tx);
    ad.resume(&s).await.unwrap();
    let seen = until(&mut rx, |e| matches!(e, AdapterEvent::PermissionMode(_))).await;
    assert!(kinds(&seen)
        .iter()
        .any(|k| matches!(k, EventKind::System { code, .. } if code == CONVERSATION_LOST)));
    assert_eq!(fake.calls("thread/start").len(), 1);
    ad.kill().await.unwrap();
}

/// SPEC §7.1.1, §8.6: the session's system prompt (an agent's role in a room) is Codex's
/// developer instructions, on a new thread and on a resumed one alike; none without one.
#[tokio::test]
async fn the_system_prompt_goes_as_developer_instructions() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = spec(dir.path());
    let fake = FakeCodex::default();
    let (mut ad, _rx) = started(&fake, &s).await;
    assert!(fake.calls("thread/start")[0]["params"]
        .get("developerInstructions")
        .is_none());
    ad.kill().await.unwrap();

    s.system_prompt = Some("You are the critic.".into());
    let fake = FakeCodex::default();
    let (mut ad, _rx) = started(&fake, &s).await;
    assert_eq!(
        fake.calls("thread/start")[0]["params"]["developerInstructions"],
        "You are the critic."
    );
    ad.kill().await.unwrap();

    s.runtime_session_id = Some("th1".into());
    let fake = FakeCodex::default();
    let (mut ad, _rx) = started(&fake, &s).await;
    assert_eq!(
        fake.calls("thread/resume")[0]["params"]["developerInstructions"],
        "You are the critic."
    );
    ad.kill().await.unwrap();
}

#[cfg(unix)]
/// Security review of the Codex adapter: a command is allowed by a rule only when it runs in the
/// session's own folder, resolved; a symlink or `..` out of it, an unresolvable `cwd` or none is
/// a card.
#[tokio::test]
async fn a_rule_allows_a_command_only_in_the_sessions_own_folder() {
    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(outside.path(), dir.path().join("h")).unwrap();
    let mut s = spec(dir.path());
    s.environment = Arc::new(crate::config::Environment::default_of(
        &crate::permissions::Permissions {
            allow: vec!["Bash(ls:*)".into()],
            ..Default::default()
        },
    ));
    let root = s.workdir.display().to_string();
    for (cwd, auto) in [
        (root.clone(), true),
        (format!("{root}/h"), false),
        (format!("{root}/.."), false),
        (format!("{root}/missing"), false),
    ] {
        let fake = FakeCodex::default();
        let (mut ad, mut rx) = started(&fake, &s).await;
        ad.input(&input(&format!("runat {cwd} ls -la")))
            .await
            .unwrap();
        let seen = until(&mut rx, |e| {
            matches!(e, AdapterEvent::TurnEnded { .. })
                || matches!(e, AdapterEvent::Event(ev) if matches!(ev.kind, EventKind::ApprovalRequest { .. }))
        })
        .await;
        let card = kinds(&seen)
            .iter()
            .any(|k| matches!(k, EventKind::ApprovalRequest { .. }));
        assert_eq!(!card, auto, "{cwd}");
        ad.kill().await.unwrap();
    }
    // No `cwd` at all: a card too.
    let fake = FakeCodex::default();
    let (mut ad, mut rx) = started(&fake, &s).await;
    ad.input(&input("run ls -la")).await.unwrap();
    until(&mut rx, |e| {
        matches!(e, AdapterEvent::Event(ev) if matches!(ev.kind, EventKind::ApprovalRequest { .. }))
    })
    .await;
    ad.kill().await.unwrap();
}

/// Security review of the Codex adapter: a refused `turn/start` leaves its mode unsent, so the
/// next turn sends it again.
#[tokio::test]
async fn a_refused_turn_leaves_its_mode_to_be_sent_again() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeCodex::default();
    let s = spec(dir.path());
    let (mut ad, mut rx) = started(&fake, &s).await;
    ad.set_permission_mode(PermissionMode::Auto).await.unwrap();
    ad.input(&input("toobig")).await.unwrap();
    until(&mut rx, |e| matches!(e, AdapterEvent::TurnEnded { .. })).await;
    ad.input(&input("hello")).await.unwrap();
    until(&mut rx, |e| matches!(e, AdapterEvent::TurnEnded { .. })).await;
    let turns = fake.calls("turn/start");
    assert_eq!(turns.len(), 2);
    for t in &turns {
        assert_eq!(
            t["params"]["sandboxPolicy"],
            json!({"type": "workspaceWrite"}),
            "{t}"
        );
    }
    ad.kill().await.unwrap();
}

/// The adapter's answer to the App Server's request `id`.
fn answer_to(fake: &FakeCodex, id: u64) -> Value {
    fake.got()
        .into_iter()
        .find(|v| v["id"] == id && v.get("method").is_none())
        .unwrap_or_else(|| panic!("no answer to {id}"))["result"]
        .clone()
}

fn with_rules(s: &mut StartSpec, allow: &[&str], deny: &[&str]) {
    s.environment = Arc::new(crate::config::Environment::default_of(
        &crate::permissions::Permissions {
            allow: allow.iter().map(|r| r.to_string()).collect(),
            deny: deny.iter().map(|r| r.to_string()).collect(),
            ..Default::default()
        },
    ));
}

#[tokio::test]
async fn the_worker_rules_on_mcp_tools_go_into_codexs_server_config() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeCodex::default();
    let mut s = spec(dir.path());
    s.mcp_servers = vec!["gh".into(), "db".into()];
    with_rules(
        &mut s,
        &["mcp__gh__get_issue"],
        &["mcp__gh__delete_repo", "mcp__db"],
    );
    let (mut ad, _rx) = started(&fake, &s).await;
    let start = &fake.calls("thread/start")[0]["params"];
    assert_eq!(start["approvalsReviewer"], "user");
    let servers = &start["config"]["mcp_servers"];
    // hqc's own server runs without approval, as for Claude Code.
    assert_eq!(servers["hqc"]["default_tools_approval_mode"], "approve");
    assert!(servers["hqc"].get("disabled_tools").is_none());
    // Its calls that wait for the owner wait for the answer, not Codex's 300 s nor
    // `ask_timeout_s` (600) (SPEC §7.1); other servers keep Codex's limit.
    assert_eq!(servers["hqc"]["tool_timeout_sec"], 2_147_483);
    let gh = &servers["gh"];
    assert!(gh.get("tool_timeout_sec").is_none(), "{gh}");
    assert!(gh.get("default_tools_approval_mode").is_none(), "{gh}");
    assert_eq!(gh["disabled_tools"], json!(["delete_repo"]));
    assert_eq!(gh["tools"]["get_issue"]["approval_mode"], "approve");
    // A server denied as a whole is not offered at all.
    assert!(servers.get("db").is_none(), "{servers}");
    ad.kill().await.unwrap();
}

#[tokio::test]
async fn an_mcp_tool_call_codex_asks_about_goes_through_the_rules_or_a_card() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = spec(dir.path());
    s.mcp_servers = vec!["gh".into()];
    with_rules(&mut s, &["mcp__gh__get_issue"], &["mcp__gh__delete_repo"]);

    // Denied: declined at once, with a line and no card.
    let fake = FakeCodex::default();
    let (mut ad, mut rx) = started(&fake, &s).await;
    ad.input(&input("mcp gh delete_repo")).await.unwrap();
    let seen = until(&mut rx, |e| matches!(e, AdapterEvent::TurnEnded { .. })).await;
    assert!(kinds(&seen)
        .iter()
        .any(|k| matches!(k, EventKind::System { code, .. } if code == POLICY_DENIED)));
    assert!(!kinds(&seen)
        .iter()
        .any(|k| matches!(k, EventKind::ApprovalRequest { .. })));
    assert_eq!(answer_to(&fake, 901), json!({"action": "decline"}));
    ad.kill().await.unwrap();

    // Allowed by a rule, and hqc's own server: accepted without a card.
    for call in ["mcp gh get_issue", "mcp hqc hqc_rename"] {
        let fake = FakeCodex::default();
        let (mut ad, mut rx) = started(&fake, &s).await;
        ad.input(&input(call)).await.unwrap();
        let seen = until(&mut rx, |e| matches!(e, AdapterEvent::TurnEnded { .. })).await;
        assert!(!kinds(&seen)
            .iter()
            .any(|k| matches!(k, EventKind::ApprovalRequest { .. })));
        assert_eq!(
            answer_to(&fake, 901),
            json!({"action": "accept", "content": {}}),
            "{call}"
        );
        ad.kill().await.unwrap();
    }

    // Neither, in `ask`: a card; "for this session" goes back as Codex's `persist`.
    let fake = FakeCodex::default();
    let (mut ad, mut rx) = started(&fake, &s).await;
    ad.input(&input("mcp gh list_issues")).await.unwrap();
    let seen = until(&mut rx, |e| {
        matches!(e, AdapterEvent::Event(ev) if matches!(ev.kind, EventKind::ApprovalRequest { .. }))
    })
    .await;
    let Some(EventKind::ApprovalRequest {
        request_id,
        tool,
        description,
        args_preview,
        options,
        ..
    }) = kinds(&seen).into_iter().last().cloned()
    else {
        panic!("no card")
    };
    assert_eq!(tool, "mcp__gh__list_issues");
    assert_eq!(
        description,
        "Allow the gh MCP server to run tool \"list_issues\"?"
    );
    assert_eq!(args_preview.as_deref(), Some(r#"{"title":"x"}"#));
    assert_eq!(
        options
            .iter()
            .map(|o| (o.id.as_str(), o.canonical))
            .collect::<Vec<_>>(),
        vec![
            ("accept", ApprovalCanonical::Once),
            ("acceptForSession", ApprovalCanonical::Session),
            ("decline", ApprovalCanonical::Deny),
        ]
    );
    ad.answer_approval(&request_id, "acceptForSession", None)
        .await
        .unwrap();
    until(&mut rx, |e| matches!(e, AdapterEvent::TurnEnded { .. })).await;
    assert_eq!(
        answer_to(&fake, 901),
        json!({"action": "accept", "content": {}, "_meta": {"persist": "session"}})
    );
    ad.kill().await.unwrap();

    // In `auto` the same call runs without a card, a denied one is still declined.
    let mut auto = s.clone();
    auto.permission_mode = PermissionMode::Auto;
    for (call, answer) in [
        (
            "mcp gh list_issues",
            json!({"action": "accept", "content": {}}),
        ),
        ("mcp gh delete_repo", json!({"action": "decline"})),
    ] {
        let fake = FakeCodex::default();
        let (mut ad, mut rx) = started(&fake, &auto).await;
        ad.input(&input(call)).await.unwrap();
        let seen = until(&mut rx, |e| matches!(e, AdapterEvent::TurnEnded { .. })).await;
        assert!(!kinds(&seen)
            .iter()
            .any(|k| matches!(k, EventKind::ApprovalRequest { .. })));
        assert_eq!(answer_to(&fake, 901), answer, "{call}");
        ad.kill().await.unwrap();
    }
}

#[tokio::test]
async fn in_auto_the_worker_answers_every_request_unless_denied() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = spec(dir.path());
    s.permission_mode = PermissionMode::Auto;
    let fake = FakeCodex::default();
    let (mut ad, mut rx) = started(&fake, &s).await;
    let start = &fake.calls("thread/start")[0]["params"];
    assert_eq!(start["approvalsReviewer"], "user");
    assert_eq!(start["sandbox"], "workspace-write");
    // A denied command is declined, another one accepted: no card either way.
    ad.input(&input("run sudo rm -rf /x")).await.unwrap();
    let seen = until(&mut rx, |e| matches!(e, AdapterEvent::TurnEnded { .. })).await;
    assert!(kinds(&seen)
        .iter()
        .any(|k| matches!(k, EventKind::System { code, .. } if code == POLICY_DENIED)));
    assert!(!kinds(&seen)
        .iter()
        .any(|k| matches!(k, EventKind::ApprovalRequest { .. })));
    assert_eq!(answer_to(&fake, 900)["decision"], "decline");
    ad.kill().await.unwrap();

    let fake = FakeCodex::default();
    let (mut ad, mut rx) = started(&fake, &s).await;
    ad.input(&input("runat /elsewhere curl example.com"))
        .await
        .unwrap();
    let seen = until(&mut rx, |e| matches!(e, AdapterEvent::TurnEnded { .. })).await;
    assert!(!kinds(&seen)
        .iter()
        .any(|k| matches!(k, EventKind::ApprovalRequest { .. })));
    assert_eq!(answer_to(&fake, 900)["decision"], "accept");
    // A session switched to `ask` keeps its cards.
    ad.set_permission_mode(PermissionMode::Ask).await.unwrap();
    ad.input(&input("run cargo build")).await.unwrap();
    until(&mut rx, |e| {
        matches!(e, AdapterEvent::Event(ev) if matches!(ev.kind, EventKind::ApprovalRequest { .. }))
    })
    .await;
    ad.kill().await.unwrap();
}

#[tokio::test]
async fn an_mcp_servers_own_form_or_link_is_a_clarify_card() {
    let dir = tempfile::tempdir().unwrap();
    let s = spec(dir.path());

    let fake = FakeCodex::default();
    let (mut ad, mut rx) = started(&fake, &s).await;
    let form = json!({"mode": "form", "message": "Deploy where?", "requestedSchema": {"type": "object",
        "properties": {"env": {"type": "string", "enum": ["prod", "dev"], "title": "Environment"},
            "force": {"type": "boolean", "title": "Force"}},
        "required": ["env"]}});
    ad.input(&input(&format!("elicit {form}"))).await.unwrap();
    let seen = until(&mut rx, |e| {
        matches!(e, AdapterEvent::Event(ev) if matches!(ev.kind, EventKind::ClarifyRequest { .. }))
    })
    .await;
    let Some(EventKind::ClarifyRequest {
        request_id,
        questions,
        server,
        message,
        url,
        ..
    }) = kinds(&seen).into_iter().last().cloned()
    else {
        panic!("no card")
    };
    assert_eq!(server.as_deref(), Some("deploy"));
    assert_eq!(message.as_deref(), Some("Deploy where?"));
    assert_eq!(url, None);
    assert_eq!(questions.len(), 2);
    assert_eq!(
        questions[0].options,
        Some(vec!["prod".to_string(), "dev".to_string()])
    );
    assert!(questions[0].required);
    let answers = BTreeMap::from([
        ("1".to_string(), ClarifyAnswer::One("dev".into())),
        ("2".to_string(), ClarifyAnswer::One("Yes".into())),
    ]);
    ad.answer_clarify(&request_id, &answers, Some(ClarifyAction::Accept))
        .await
        .unwrap();
    until(&mut rx, |e| matches!(e, AdapterEvent::TurnEnded { .. })).await;
    assert_eq!(
        answer_to(&fake, 902),
        json!({"action": "accept", "content": {"env": "dev", "force": true}})
    );
    ad.kill().await.unwrap();

    // A link: its URL on the card, declined by the person.
    let fake = FakeCodex::default();
    let (mut ad, mut rx) = started(&fake, &s).await;
    let link = json!({"mode": "url", "message": "Sign in", "url": "https://example.com/login",
        "elicitationId": "e1"});
    ad.input(&input(&format!("elicit {link}"))).await.unwrap();
    let seen = until(&mut rx, |e| {
        matches!(e, AdapterEvent::Event(ev) if matches!(ev.kind, EventKind::ClarifyRequest { .. }))
    })
    .await;
    let Some(EventKind::ClarifyRequest {
        request_id,
        questions,
        url,
        ..
    }) = kinds(&seen).into_iter().last().cloned()
    else {
        panic!("no card")
    };
    assert!(questions.is_empty());
    assert_eq!(url.as_deref(), Some("https://example.com/login"));
    ad.answer_clarify(&request_id, &BTreeMap::new(), Some(ClarifyAction::Decline))
        .await
        .unwrap();
    until(&mut rx, |e| matches!(e, AdapterEvent::TurnEnded { .. })).await;
    assert_eq!(answer_to(&fake, 902), json!({"action": "decline"}));
    ad.kill().await.unwrap();

    // A form the card cannot ask: cancelled at once, with a line.
    let fake = FakeCodex::default();
    let (mut ad, mut rx) = started(&fake, &s).await;
    let odd = json!({"mode": "openai/form", "message": "?", "requestedSchema": {}});
    ad.input(&input(&format!("elicit {odd}"))).await.unwrap();
    let seen = until(&mut rx, |e| matches!(e, AdapterEvent::TurnEnded { .. })).await;
    assert!(kinds(&seen)
        .iter()
        .any(|k| matches!(k, EventKind::System { code, .. } if code == ELICITATION_UNSUPPORTED)));
    assert_eq!(answer_to(&fake, 902), json!({"action": "cancel"}));
    ad.kill().await.unwrap();
}

/// Codex has no way to decline its own questions: each one's answer tells the agent.
#[tokio::test]
async fn a_declined_question_tells_codex_not_to_ask_again() {
    let dir = tempfile::tempdir().unwrap();
    let s = spec(dir.path());
    let fake = FakeCodex::default();
    let (mut ad, mut rx) = started(&fake, &s).await;
    let script = json!({
        "frames": [{"id": 903, "method": "item/tool/requestUserInput", "params": {
            "threadId": "th1", "turnId": "u1", "itemId": "q1", "questions": [
                {"id": "area", "header": "Area", "question": "Which area?",
                 "options": [{"label": "Hub", "description": ""}]},
                {"id": "name", "header": "Name", "question": "Which name?"}]}}],
        "on_answer": {"903": [note("turn/completed",
            json!({"threadId": "th1", "turn": {"id": "u1", "items": [], "status": "completed"}}))]},
    });
    ad.input(&input(&format!("play {script}"))).await.unwrap();
    let seen = until(&mut rx, |e| {
        matches!(e, AdapterEvent::Event(ev) if matches!(ev.kind, EventKind::ClarifyRequest { .. }))
    })
    .await;
    let Some(EventKind::ClarifyRequest { request_id, .. }) = kinds(&seen).into_iter().last() else {
        panic!("no card")
    };
    ad.answer_clarify(request_id, &BTreeMap::new(), Some(ClarifyAction::Decline))
        .await
        .unwrap();
    until(&mut rx, |e| matches!(e, AdapterEvent::TurnEnded { .. })).await;
    let told = json!({"answers": ["The user decided not to answer the questions. Do not ask them again."]});
    assert_eq!(
        answer_to(&fake, 903),
        json!({"answers": {"area": told, "name": told}})
    );
    ad.kill().await.unwrap();
}

/// The answer to request 900 of a turn in `auto` for `text`, and whether a card was shown.
async fn auto_answer(allow: &[&str], deny: &[&str], text: &str) -> (Value, bool) {
    let dir = tempfile::tempdir().unwrap();
    let mut s = spec(dir.path());
    s.permission_mode = PermissionMode::Auto;
    if !(allow.is_empty() && deny.is_empty()) {
        with_rules(&mut s, allow, deny);
    }
    let fake = FakeCodex::default();
    let (mut ad, mut rx) = started(&fake, &s).await;
    ad.input(&input(text)).await.unwrap();
    let seen = until(&mut rx, |e| {
        matches!(e, AdapterEvent::TurnEnded { .. })
            || matches!(e, AdapterEvent::Event(ev) if matches!(ev.kind, EventKind::ApprovalRequest { .. }))
    })
    .await;
    let card = kinds(&seen)
        .iter()
        .any(|k| matches!(k, EventKind::ApprovalRequest { .. }));
    let answer = if card {
        Value::Null
    } else {
        answer_to(&fake, 900)["decision"].clone()
    };
    ad.kill().await.unwrap();
    (answer, card)
}

#[tokio::test]
async fn in_auto_what_the_deny_rules_cannot_check_is_a_card() {
    // A request without a command (network access): a card.
    assert_eq!(auto_answer(&[], &[], "net").await, (Value::Null, true));
    // A file change: a card, declined by a tool-wide `Edit` or `Write` deny.
    assert_eq!(auto_answer(&[], &[], "patch").await, (Value::Null, true));
    assert_eq!(
        auto_answer(&[], &["Write"], "patch").await,
        (json!("decline"), false)
    );
    // Codex's shell wrapper: the deny rules read its script, every part of it.
    assert_eq!(
        auto_answer(&[], &[], "run /bin/zsh -lc 'cd x && sudo rm -rf /y'").await,
        (json!("decline"), false)
    );
    assert_eq!(
        auto_answer(&[], &[], "run /bin/zsh -lc 'cargo build && git status'").await,
        (json!("accept"), false)
    );
    // A script it cannot read, a nested shell, a shell called another way: a card.
    for cmd in [
        "run /bin/zsh -lc 'echo $(whoami)'",
        "run /bin/zsh -lc 'bash -c \"sudo x\"'",
        "run /bin/bash ./install.sh",
    ] {
        assert_eq!(
            auto_answer(&[], &[], cmd).await,
            (Value::Null, true),
            "{cmd}"
        );
    }
}

/// A `play` turn's input: these frames at the turn's start, those once request `<id>` is
/// answered.
fn play(frames: Value, on_answer: Value) -> SessionInput {
    input(&format!(
        "play {}",
        json!({"frames": frames, "on_answer": on_answer})
    ))
}

fn calls_of<'a>(k: &[&'a EventKind], id: &str) -> Vec<(&'a str, Value)> {
    k.iter()
        .filter_map(|k| match k {
            EventKind::ToolCall {
                call_id,
                tool,
                args_preview,
                ..
            } if call_id == id => Some((
                tool.as_str(),
                serde_json::from_str(args_preview).unwrap_or(Value::Null),
            )),
            _ => None,
        })
        .collect()
}

fn result_of<'a>(k: &[&'a EventKind], id: &str) -> Option<&'a str> {
    k.iter().find_map(|k| match k {
        EventKind::ToolResult {
            call_id,
            result_preview,
            ..
        } if call_id == id => Some(result_preview.as_str()),
        _ => None,
    })
}

fn systems<'a>(k: &[&'a EventKind], which: &str) -> Vec<&'a str> {
    k.iter()
        .filter_map(|k| match k {
            EventKind::System { code, text, .. } if code == which => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn a_file_change_card_has_its_files_and_diffs_as_json() {
    let dir = tempfile::tempdir().unwrap();
    let s = spec(dir.path());
    // Each file's diff names what the change does to it,
    // so the hub's approver does not read a deletion or a move as an edit.
    let args = card_args(
        &s,
        play(
            json!([
                note("item/started", json!({"threadId": "th1", "turnId": "u1", "item": {"type": "fileChange", "id": "f1", "status": "inProgress",
                    "changes": [{"path": "src/a.rs", "kind": {"type": "update", "move_path": null}, "diff": "-x\n+y"},
                        {"path": "src/b.rs", "kind": {"type": "add"}, "diff": "+z"},
                        {"path": "src/c.rs", "kind": {"type": "delete"}, "diff": "-old"},
                        {"path": "src/d.rs", "kind": {"type": "update", "move_path": "src/e.rs"}, "diff": "-p\n+q"}]}})),
                json!({"id": 900, "method": "item/fileChange/requestApproval",
                    "params": {"threadId": "th1", "turnId": "u1", "itemId": "f1", "startedAtMs": 1, "reason": "write"}}),
            ]),
            json!({}),
        ),
    )
    .await;
    assert_eq!(
        serde_json::from_str::<Value>(&args).unwrap(),
        json!({"file_path": "src/a.rs", "paths": ["src/a.rs", "src/b.rs", "src/c.rs", "src/d.rs"],
            "diff": "Update src/a.rs\n-x\n+y\nAdd src/b.rs\n+z\nDelete src/c.rs\n-old\nUpdate src/d.rs, moved to src/e.rs\n-p\n+q"})
    );
}

/// The `args_preview` of the first card the turn of `inp` raises, in a fresh adapter.
async fn card_args(s: &StartSpec, inp: SessionInput) -> String {
    let fake = FakeCodex::default();
    let (mut ad, mut rx) = started(&fake, s).await;
    ad.input(&inp).await.unwrap();
    let seen = until(&mut rx, |e| {
        matches!(e, AdapterEvent::Event(ev) if matches!(ev.kind, EventKind::ApprovalRequest { .. }))
    })
    .await;
    let Some(EventKind::ApprovalRequest { args_preview, .. }) =
        kinds(&seen).into_iter().last().cloned()
    else {
        panic!("no card")
    };
    ad.kill().await.unwrap();
    args_preview.unwrap()
}

/// A command's card names its `cwd` when it runs outside
/// the session's folder, where the approver would otherwise read it as run inside.
#[tokio::test]
async fn a_command_card_names_a_cwd_outside_the_sessions_folder() {
    let dir = tempfile::tempdir().unwrap();
    let s = spec(dir.path());
    let args = card_args(&s, input("runat /elsewhere cargo build")).await;
    assert_eq!(
        serde_json::from_str::<Value>(&args).unwrap(),
        json!({"command": "cargo build", "cwd": "/elsewhere"})
    );
}

/// ... and not when it runs in the session's folder, nor when Codex names no `cwd`.
#[tokio::test]
async fn a_command_card_in_the_sessions_folder_has_no_cwd() {
    let dir = tempfile::tempdir().unwrap();
    let s = spec(dir.path());
    let root = s.workdir.display().to_string();
    for inp in [
        format!("runat {root} cargo build"),
        "run cargo build".into(),
    ] {
        let args = card_args(&s, input(&inp)).await;
        assert_eq!(
            serde_json::from_str::<Value>(&args).unwrap(),
            json!({"command": "cargo build"}),
            "{inp}"
        );
    }
}

/// Input to a running command is not a command the
/// approver can read: its card's arguments are not JSON (the hub reads them as cut and asks the
/// owner), also for an input that is JSON itself.
#[tokio::test]
async fn a_cards_input_to_a_running_command_is_not_json() {
    let dir = tempfile::tempdir().unwrap();
    let s = spec(dir.path());
    let root = s.workdir.display().to_string();
    let args = card_args(
        &s,
        play(
            json!([{"id": 900, "method": "item/commandExecution/requestApproval",
                "params": {"threadId": "th1", "turnId": "u1", "itemId": "c1", "startedAtMs": 1,
                    "command": "1\n", "cwd": root, "kind": "writeStdin"}}]),
            json!({}),
        ),
    )
    .await;
    assert!(serde_json::from_str::<Value>(&args).is_err(), "{args}");
    assert_eq!(args, "writeStdin: 1\n");
}

/// A card names the host a command asks to reach and the root a file change asks to write
/// under for the rest of the session: both widen what the call does beyond its command or diff.
#[tokio::test]
async fn a_cards_network_access_and_write_root_are_in_its_arguments() {
    let dir = tempfile::tempdir().unwrap();
    let s = spec(dir.path());
    let root = s.workdir.display().to_string();
    let net = card_args(
        &s,
        play(
            json!([{"id": 900, "method": "item/commandExecution/requestApproval",
                "params": {"threadId": "th1", "turnId": "u1", "itemId": "c1", "startedAtMs": 1,
                    "command": "curl https://example.com", "cwd": root,
                    "networkApprovalContext": {"host": "example.com", "protocol": "https"}}}]),
            json!({}),
        ),
    )
    .await;
    assert_eq!(
        serde_json::from_str::<Value>(&net).unwrap(),
        json!({"command": "curl https://example.com",
            "network": {"host": "example.com", "protocol": "https"}})
    );
    let write = card_args(
        &s,
        play(
            json!([
                note("item/started", json!({"threadId": "th1", "turnId": "u1", "item": {"type": "fileChange", "id": "f1", "status": "inProgress",
                    "changes": [{"path": "src/a.rs", "kind": {"type": "add"}, "diff": "+z"}]}})),
                json!({"id": 900, "method": "item/fileChange/requestApproval",
                    "params": {"threadId": "th1", "turnId": "u1", "itemId": "f1", "startedAtMs": 1, "grantRoot": "/etc"}}),
            ]),
            json!({}),
        ),
    )
    .await;
    assert_eq!(
        serde_json::from_str::<Value>(&write).unwrap(),
        json!({"file_path": "src/a.rs", "diff": "Add src/a.rs\n+z", "grant_root": "/etc"})
    );
}

/// A network approval comes without a command: its card's arguments are the host and protocol
/// it asks to reach, not "command not known".
#[tokio::test]
async fn a_network_approval_without_a_command_names_its_host() {
    let dir = tempfile::tempdir().unwrap();
    let s = spec(dir.path());
    let args = card_args(&s, input("net")).await;
    assert_eq!(
        serde_json::from_str::<Value>(&args).unwrap(),
        json!({"network": {"host": "example.com", "protocol": "https"}})
    );
}

/// A command in the workspace's root while the session works in a folder inside it names that
/// `cwd`: the approver is told the session works in its own folder.
#[tokio::test]
async fn a_command_card_in_the_workspace_root_names_its_cwd_for_a_nested_session() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = spec(dir.path());
    let sub = s.workspace.join("sub");
    std::fs::create_dir(&sub).unwrap();
    s.workdir = sub;
    let root = s.workspace.display().to_string();
    let args = card_args(&s, input(&format!("runat {root} cargo build"))).await;
    assert_eq!(
        serde_json::from_str::<Value>(&args).unwrap(),
        json!({"command": "cargo build", "cwd": root})
    );
}

/// A file change whose changes the worker did not see
/// (none started, or none in it) has arguments that are neither JSON nor empty, which the hub
/// reads as cut: the owner decides it, not the approver on an empty diff.
#[tokio::test]
async fn a_file_change_card_without_its_changes_is_not_json() {
    let dir = tempfile::tempdir().unwrap();
    let s = spec(dir.path());
    let empty = play(
        json!([
            note("item/started", json!({"threadId": "th1", "turnId": "u1", "item": {"type": "fileChange", "id": "f1", "status": "inProgress", "changes": []}})),
            {"id": 900, "method": "item/fileChange/requestApproval",
                "params": {"threadId": "th1", "turnId": "u1", "itemId": "f1", "startedAtMs": 1}},
        ]),
        json!({}),
    );
    // The root it asks to write under stays on the card the owner answers.
    for (inp, want) in [
        (
            input("patch"),
            "changes not known; writes under /etc for the rest of the session",
        ),
        (empty, "changes not known"),
    ] {
        let args = card_args(&s, inp).await;
        assert!(serde_json::from_str::<Value>(&args).is_err(), "{args}");
        assert_eq!(args, want);
    }
}

/// A subagent's file change that starts before the
/// session's `started` item makes the subagent known still gives its card its files.
#[tokio::test]
async fn a_subagents_file_change_started_before_it_is_known_is_on_its_card() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeCodex::default();
    let s = spec(dir.path());
    let (mut ad, mut rx) = started(&fake, &s).await;
    ad.input(&play(
        json!([
            kid("item/started", json!({"turnId": "kt1", "item": {"type": "fileChange", "id": "kf1", "status": "inProgress",
                "changes": [{"path": "src/c.rs", "kind": {"type": "update"}, "diff": "-a\n+b"}]}})),
            agent_item("item/completed", "call_sp1", "started"),
            {"id": 903, "method": "item/fileChange/requestApproval",
                "params": {"threadId": "kid", "turnId": "kt1", "itemId": "kf1", "startedAtMs": 1, "reason": "write"}},
        ]),
        json!({}),
    ))
    .await
    .unwrap();
    let seen = until(&mut rx, |e| {
        matches!(e, AdapterEvent::Event(ev) if matches!(ev.kind, EventKind::ApprovalRequest { .. }))
    })
    .await;
    let Some(EventKind::ApprovalRequest {
        args_preview,
        subagent,
        ..
    }) = kinds(&seen).into_iter().last().cloned()
    else {
        panic!("no card")
    };
    assert_eq!(subagent.map(|s| s.task_id), Some("kid".to_string()));
    assert_eq!(
        serde_json::from_str::<Value>(args_preview.as_deref().unwrap()).unwrap(),
        json!({"file_path": "src/c.rs", "diff": "Update src/c.rs\n-a\n+b"})
    );
    ad.kill().await.unwrap();
}

/// A subagent's name from its `agentPath` is bounded and
/// has no NUL, on its call and its row, as the Claude Code adapter's.
#[tokio::test]
async fn a_subagents_name_is_bounded_and_has_no_nul() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeCodex::default();
    let s = spec(dir.path());
    let (mut ad, mut rx) = started(&fake, &s).await;
    let name = format!("a\u{0}{}", "é".repeat(299));
    ad.input(&play(
        json!([note("item/completed", json!({"threadId": "th1", "turnId": "u1", "item": {"type": "subAgentActivity",
            "id": "call_sp1", "kind": "started", "agentThreadId": "kid", "agentPath": format!("/root/{name}")}}))]),
        json!({}),
    ))
    .await
    .unwrap();
    let seen = until(
        &mut rx,
        |e| matches!(e, AdapterEvent::LiveSubagents(r) if !r.is_empty()),
    )
    .await;
    let k = kinds(&seen);
    let (_, args) = calls_of(&k, "call_sp1").pop().expect("the Agent call");
    let Some(AdapterEvent::LiveSubagents(rows)) = seen.last() else {
        panic!("no row")
    };
    for d in [
        args["description"].as_str().unwrap(),
        rows[0].description.as_str(),
    ] {
        assert!(d.len() <= 200, "{} bytes", d.len());
        assert!(!d.contains('\0'), "{d:?}");
        assert!(d.starts_with("a\u{FFFD}é"), "{d:?}");
    }
    assert!(!args["agent_path"].as_str().unwrap().contains('\0'));
    ad.kill().await.unwrap();
}

#[tokio::test]
async fn a_web_search_is_one_call_with_its_query_and_results_and_a_change_names_its_files() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeCodex::default();
    let s = spec(dir.path());
    let (mut ad, mut rx) = started(&fake, &s).await;
    let ws = |id: &str, query: &str, action: Value, results: Value| json!({"type": "webSearch", "id": id, "query": query, "action": action, "results": results});
    let item = |method: &str, item: Value| {
        note(
            method,
            json!({"threadId": "th1", "turnId": "u1", "item": item}),
        )
    };
    ad.input(&play(
        json!([
            // Codex starts a search empty and fills it at its end.
            item("item/started", ws("ws1", "", Value::Null, Value::Null)),
            item("item/completed", ws("ws1", "tokio select", json!({"type": "search", "query": "tokio select", "queries": ["tokio select", "tokio::select! docs"]}),
                json!([{"type": "web", "title": "Tokio\n  select", "url": "https://tokio.rs/select"}, {"type": "web", "title": "", "url": "https://docs.rs/tokio"}, {"type": "web"}]))),
            item("item/started", ws("ws2", "", Value::Null, Value::Null)),
            item("item/completed", ws("ws2", "'select!' in https://tokio.rs", json!({"type": "findInPage", "url": "https://tokio.rs", "pattern": "select!"}), Value::Null)),
            item("item/started", ws("ws3", "", Value::Null, Value::Null)),
            item("item/completed", ws("ws3", "https://tokio.rs/a", json!({"type": "openPage", "url": "https://tokio.rs/a"}), json!([{"title": "A page", "url": null}]))),
            item("item/started", json!({"type": "fileChange", "id": "f1", "status": "inProgress",
                "changes": [{"path": "src/a.rs", "kind": {"type": "update"}, "diff": ""}, {"path": "src/b.rs", "kind": {"type": "add"}, "diff": ""}]})),
            note("turn/completed", json!({"threadId": "th1", "turn": {"id": "u1", "items": [], "status": "completed"}})),
        ]),
        json!({}),
    ))
    .await
    .unwrap();
    let seen = until(&mut rx, |e| matches!(e, AdapterEvent::TurnEnded { .. })).await;
    let k = kinds(&seen);
    assert_eq!(
        calls_of(&k, "ws1"),
        vec![(
            "WebSearch",
            json!({"query": "tokio select", "queries": ["tokio select", "tokio::select! docs"]})
        )]
    );
    assert_eq!(
        result_of(&k, "ws1"),
        Some("3 results\nTokio select — https://tokio.rs/select\nhttps://docs.rs/tokio")
    );
    assert_eq!(
        calls_of(&k, "ws2"),
        vec![(
            "WebSearch",
            json!({"query": "'select!' in https://tokio.rs"})
        )]
    );
    assert_eq!(result_of(&k, "ws2"), Some("No results"));
    assert_eq!(
        calls_of(&k, "ws3"),
        vec![("WebSearch", json!({"url": "https://tokio.rs/a"}))]
    );
    assert_eq!(result_of(&k, "ws3"), Some("1 result\nA page"));
    assert_eq!(
        calls_of(&k, "f1"),
        vec![(
            "Edit",
            json!({"file_path": "src/a.rs", "paths": ["src/a.rs", "src/b.rs"]})
        )]
    );
    ad.kill().await.unwrap();
}

/// A `thread/tokenUsage/updated` of turn `u<turn>`: `total` and `last` as
/// `[input, cached input, cache write input, output]`.
fn token_usage(turn: u32, total: [u64; 4], last: [u64; 4]) -> Value {
    let counts = |[input, cached, written, output]: [u64; 4]| {
        json!({"inputTokens": input, "cachedInputTokens": cached, "cacheWriteInputTokens": written,
            "outputTokens": output, "reasoningOutputTokens": 0, "totalTokens": input + output})
    };
    note(
        "thread/tokenUsage/updated",
        json!({"threadId": "th1", "turnId": format!("u{turn}"), "tokenUsage":
            {"modelContextWindow": 400000, "total": counts(total), "last": counts(last)}}),
    )
}

/// Runs turn `u<turn>` with these frames before its end; the `usage` it gives, as `(input,
/// output, cache read, cache write, context tokens, model)`.
#[allow(clippy::type_complexity)]
async fn usage_of_turn(
    ad: &mut Box<dyn Adapter>,
    rx: &mut mpsc::Receiver<AdapterEvent>,
    turn: u32,
    mut frames: Vec<Value>,
) -> Vec<(
    u64,
    u64,
    Option<u64>,
    Option<u64>,
    Option<u64>,
    Option<String>,
)> {
    frames.push(note(
        "turn/completed",
        json!({"threadId": "th1", "turn": {"id": format!("u{turn}"), "items": [], "status": "completed"}}),
    ));
    ad.input(&play(json!(frames), json!({}))).await.unwrap();
    let seen = until(rx, |e| matches!(e, AdapterEvent::TurnEnded { .. })).await;
    kinds(&seen)
        .into_iter()
        .filter_map(|k| match k {
            EventKind::Usage {
                input_tokens,
                output_tokens,
                cache_read,
                cache_write,
                context_tokens,
                model,
                ..
            } => Some((
                *input_tokens,
                *output_tokens,
                *cache_read,
                *cache_write,
                *context_tokens,
                model.clone(),
            )),
            _ => None,
        })
        .collect()
}

/// A turn's `usage` counts every request of it, as the growth of the thread's totals; a turn
/// Codex counted nothing in gives none.
#[tokio::test]
async fn a_turns_usage_counts_all_its_requests() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeCodex::default();
    let s = spec(dir.path());
    let (mut ad, mut rx) = started(&fake, &s).await;
    let model = Some("gpt-5.6".to_string());
    let turn = usage_of_turn(
        &mut ad,
        &mut rx,
        1,
        vec![
            token_usage(1, [1000, 700, 100, 20], [1000, 700, 100, 20]),
            token_usage(1, [3000, 1700, 300, 50], [2000, 1000, 200, 30]),
        ],
    )
    .await;
    assert_eq!(
        turn,
        [(1000, 50, Some(1700), Some(300), Some(2030), model.clone())]
    );
    assert_eq!(usage_of_turn(&mut ad, &mut rx, 2, vec![]).await, []);
    let turn = usage_of_turn(
        &mut ad,
        &mut rx,
        3,
        vec![token_usage(3, [3500, 2000, 300, 60], [500, 300, 0, 10])],
    )
    .await;
    assert_eq!(
        turn,
        [(200, 10, Some(300), Some(0), Some(510), model.clone())]
    );
    // The context overflowed: Codex starts `total` over in the middle of the turn.
    let turn = usage_of_turn(
        &mut ad,
        &mut rx,
        4,
        vec![
            token_usage(4, [4500, 2600, 300, 80], [1000, 600, 0, 20]),
            token_usage(4, [0, 0, 0, 0], [0, 0, 0, 0]),
            token_usage(4, [800, 300, 0, 20], [800, 300, 0, 20]),
        ],
    )
    .await;
    assert_eq!(turn, [(900, 40, Some(900), Some(0), Some(820), model)]);
    ad.kill().await.unwrap();
}

/// A resumed thread's totals hold its earlier turns, whose last request Codex counts again in
/// the replay it sends on resume: the turns here count only their own requests, whether the
/// replay is seen or comes before the adapter knows the thread. A session without a model of
/// its own names the one Codex answered `thread/resume` with.
#[tokio::test]
async fn a_resumed_threads_usage_leaves_out_its_earlier_turns() {
    for replay_early in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let fake = FakeCodex {
            replay: Some(token_usage(0, [89000, 59300, 0, 880], [3000, 2000, 0, 40])),
            replay_early,
            ..FakeCodex::default()
        };
        let mut s = spec(dir.path());
        s.runtime_session_id = Some("th1".into());
        s.model = None;
        let (mut ad, mut rx) = started(&fake, &s).await;
        assert_eq!(usage_of_turn(&mut ad, &mut rx, 1, vec![]).await, []);
        let turn = usage_of_turn(
            &mut ad,
            &mut rx,
            2,
            vec![
                token_usage(2, [90000, 60000, 0, 900], [1000, 700, 0, 20]),
                token_usage(2, [92000, 61000, 0, 950], [2000, 1000, 0, 50]),
            ],
        )
        .await;
        assert_eq!(
            turn,
            [(
                1300,
                70,
                Some(1700),
                Some(0),
                Some(2050),
                Some("gpt-5.4".to_string())
            )],
            "early: {replay_early}"
        );
        ad.kill().await.unwrap();
    }
}

#[tokio::test]
async fn a_session_on_codexs_default_model_names_the_threads() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeCodex::default();
    let mut s = spec(dir.path());
    s.model = None;
    let (mut ad, mut rx) = started(&fake, &s).await;
    let turn = usage_of_turn(
        &mut ad,
        &mut rx,
        1,
        vec![token_usage(1, [10, 0, 0, 1], [10, 0, 0, 1])],
    )
    .await;
    assert_eq!(turn[0].5.as_deref(), Some("gpt-5.6-codex"));
    ad.kill().await.unwrap();
}

#[tokio::test]
async fn a_compaction_is_the_compacting_activity_then_its_line() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeCodex::default();
    let s = spec(dir.path());
    let (mut ad, mut rx) = started(&fake, &s).await;
    let usage = |last: u64| {
        note(
            "thread/tokenUsage/updated",
            json!({"threadId": "th1", "turnId": "u1", "tokenUsage": {"modelContextWindow": 400000,
            "last": {"inputTokens": last, "outputTokens": 0, "cachedInputTokens": 0, "reasoningOutputTokens": 0, "totalTokens": last},
            "total": {"inputTokens": last, "outputTokens": 0, "cachedInputTokens": 0, "reasoningOutputTokens": 0, "totalTokens": last}}}),
        )
    };
    let item = |method: &str| {
        note(
            method,
            json!({"threadId": "th1", "turnId": "u1", "item": {"type": "contextCompaction", "id": "cc1"}}),
        )
    };
    ad.input(&play(
        json!([
            usage(120000),
            item("item/started"),
            // Codex counts the compacted history before the item ends.
            usage(9000),
            item("item/completed"),
            note(
                "turn/completed",
                json!({"threadId": "th1", "turn": {"id": "u1", "items": [], "status": "completed"}})
            ),
        ]),
        json!({}),
    ))
    .await
    .unwrap();
    let seen = until(&mut rx, |e| matches!(e, AdapterEvent::TurnEnded { .. })).await;
    let order: Vec<String> = seen
        .iter()
        .filter_map(|e| match e {
            AdapterEvent::Activity(a) => Some(format!("{a:?}")),
            AdapterEvent::Event(ev) => match &ev.kind {
                EventKind::System {
                    code,
                    text,
                    compaction,
                    ..
                } if code == CONTEXT_COMPACTED => Some(format!("{text} {compaction:?}")),
                _ => None,
            },
            _ => None,
        })
        .collect();
    assert_eq!(
        order,
        vec![
            format!("{:?}", Some(Activity::Compacting)),
            format!("{:?}", None::<Activity>),
            format!(
                "{CONTEXT_COMPACTED_TEXT} {:?}",
                Some(ContextCompacted {
                    trigger: "auto".into(),
                    pre_tokens: 120000,
                    post_tokens: Some(9000)
                })
            ),
        ]
    );
    ad.kill().await.unwrap();
}

#[tokio::test]
async fn a_retry_is_an_activity_a_warning_a_line_and_a_rerouted_model_names_the_usage() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeCodex::default();
    let s = spec(dir.path());
    let (mut ad, mut rx) = started(&fake, &s).await;
    let error = |message: &str, will_retry: bool| {
        note(
            "error",
            json!({"threadId": "th1", "turnId": "u1", "willRetry": will_retry,
            "error": {"message": message, "codexErrorInfo": {"responseStreamDisconnected": {"httpStatusCode": 502}}, "additionalDetails": null}}),
        )
    };
    ad.input(&play(
        json!([
            // No count: the worker's log only.
            error("Reconnecting... waiting for network", true),
            error("Reconnecting... 2/5", true),
            note("item/agentMessage/delta", json!({"threadId": "th1", "turnId": "u1", "itemId": "m1", "delta": "Back"})),
            note("warning", json!({"threadId": "th1", "message": "Repository snapshot took long"})),
            note("guardianWarning", json!({"threadId": "th1", "message": "Guardian flagged the command"})),
            note("configWarning", json!({"summary": "Unknown key", "details": "x.y"})),
            note("deprecationNotice", json!({"summary": "Old flag", "details": "use z"})),
            note("model/rerouted", json!({"threadId": "th1", "turnId": "u1", "fromModel": "gpt-5.6", "toModel": "gpt-5.5", "reason": "highRiskCyberActivity"})),
            // Not retried: the failed turn says it.
            error("boom", false),
            note("thread/tokenUsage/updated", json!({"threadId": "th1", "turnId": "u1", "tokenUsage": {"modelContextWindow": 400000,
                "last": {"inputTokens": 10, "outputTokens": 1, "cachedInputTokens": 0, "reasoningOutputTokens": 0, "totalTokens": 11},
                "total": {"inputTokens": 10, "outputTokens": 1, "cachedInputTokens": 0, "reasoningOutputTokens": 0, "totalTokens": 11}}})),
            note("turn/completed", json!({"threadId": "th1", "turn": {"id": "u1", "items": [], "status": "completed"}})),
        ]),
        json!({}),
    ))
    .await
    .unwrap();
    let seen = until(&mut rx, |e| matches!(e, AdapterEvent::TurnEnded { .. })).await;
    let activities: Vec<&Option<Activity>> = seen
        .iter()
        .filter_map(|e| match e {
            AdapterEvent::Activity(a) => Some(a),
            _ => None,
        })
        .collect();
    assert_eq!(
        activities,
        vec![
            &Some(Activity::Retrying(ApiRetry {
                attempt: 2,
                max_retries: 5,
                retry_delay_ms: 0,
                error_status: Some(502),
                resets_at: None
            })),
            &None
        ]
    );
    // The answer that came after the retry ends it, before the warnings that follow.
    let cleared = seen
        .iter()
        .position(|e| matches!(e, AdapterEvent::Activity(None)))
        .unwrap();
    let warned = seen
        .iter()
        .position(|e| {
            matches!(e, AdapterEvent::Event(ev) if matches!(&ev.kind, EventKind::System { code, .. } if code == RUNTIME_NOTICE))
        })
        .unwrap();
    assert!(cleared < warned, "{seen:#?}");
    let k = kinds(&seen);
    assert_eq!(
        systems(&k, RUNTIME_NOTICE),
        vec![
            "Repository snapshot took long",
            "Guardian flagged the command"
        ]
    );
    assert_eq!(
        systems(&k, MODEL_FALLBACK),
        vec!["gpt-5.6 → gpt-5.5: highRiskCyberActivity"]
    );
    assert!(
        !k.iter().any(|k| matches!(k, EventKind::System { text, .. }
            if text.contains("Unknown key") || text.contains("Old flag") || text.contains("boom"))),
        "{k:#?}"
    );
    assert!(k.iter().any(|k| matches!(
        k,
        EventKind::Usage { model: Some(m), .. } if m == "gpt-5.5"
    )));
    ad.kill().await.unwrap();
}

#[tokio::test]
async fn codexs_usage_limits_are_merged_and_go_as_codexs() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeCodex::default();
    let s = spec(dir.path());
    let (mut ad, mut rx) = started(&fake, &s).await;
    let limits = |r: Value| note("account/rateLimits/updated", json!({ "rateLimits": r }));
    let window = |used: i64, mins: i64, resets: i64| json!({"usedPercent": used, "windowDurationMins": mins, "resetsAt": resets});
    ad.input(&play(
        json!([
            limits(json!({"limitId": "codex", "primary": window(35, 10080, 1796918200), "secondary": null})),
            // A partial update: the 7-day window stays.
            limits(json!({"limitId": "codex", "primary": window(12, 300, 1796900000)})),
            // Another limit, a window of another length, a window without its reset: left out.
            limits(json!({"limitId": "codex_other", "primary": window(99, 300, 1)})),
            limits(json!({"limitId": "codex", "primary": window(50, 60, 1), "secondary": {"usedPercent": 70, "windowDurationMins": 300}})),
            limits(json!({"limitId": "codex", "primary": window(100, 300, 1796900000), "rateLimitReachedType": "rate_limit_reached"})),
            // An update that no longer names it: merged, and the whole state is read.
            limits(json!({"limitId": "codex", "primary": window(5, 300, 1796950000)})),
            note("turn/completed", json!({"threadId": "th1", "turn": {"id": "u1", "items": [], "status": "completed"}})),
        ]),
        json!({}),
    ))
    .await
    .unwrap();
    let mut seen = until(&mut rx, |e| matches!(e, AdapterEvent::TurnEnded { .. })).await;
    seen.extend(until(&mut rx, |e| matches!(e, AdapterEvent::Limits(l) if l.status.is_none() && l.seven_day.as_ref().is_some_and(|w| w.utilization == 0.4))).await);
    assert_eq!(fake.calls("account/rateLimits/read").len(), 1);
    let got: Vec<&Limits> = seen
        .iter()
        .filter_map(|e| match e {
            AdapterEvent::Limits(l) => Some(l),
            _ => None,
        })
        .collect();
    let w = |utilization: f64, resets_at: i64| {
        Some(LimitWindow {
            utilization,
            resets_at,
        })
    };
    let l = |five_hour, seven_day, rejected: bool| Limits {
        runtime: Some(Runtime::Codex),
        five_hour,
        seven_day,
        status: rejected.then(|| "rejected".to_string()),
        rate_limit_type: rejected.then(|| "rate_limit_reached".to_string()),
        resets_at: rejected.then_some(1796900000),
    };
    assert_eq!(
        got,
        vec![
            &l(None, w(0.35, 1796918200), false),
            &l(w(0.12, 1796900000), w(0.35, 1796918200), false),
            &l(w(0.12, 1796900000), w(0.35, 1796918200), false),
            &l(w(1.0, 1796900000), w(0.35, 1796918200), true),
            &l(w(0.05, 1796950000), w(0.35, 1796918200), true),
            &l(w(0.2, 1796950000), w(0.4, 1796918200), false),
        ]
    );
    ad.kill().await.unwrap();
}

fn agent_item(method: &str, id: &str, kind: &str) -> Value {
    note(
        method,
        json!({"threadId": "th1", "turnId": "u1", "item": {"type": "subAgentActivity", "id": id, "kind": kind,
        "agentThreadId": "kid", "agentPath": "/root/worker", "model": if kind == "started" { json!("gpt-5.6") } else { Value::Null }}}),
    )
}

fn kid(method: &str, params: Value) -> Value {
    let mut p = params;
    p["threadId"] = json!("kid");
    note(method, p)
}

fn ends(seen: &[AdapterEvent]) -> Vec<(String, String, Option<TaskUsage>)> {
    kinds(seen)
        .into_iter()
        .filter_map(|k| match k {
            EventKind::System {
                code,
                text,
                call_id,
                status,
                task_id,
                usage,
                ..
            } if code == TASK_NOTIFICATION => {
                assert_eq!(call_id.as_deref(), Some("call_sp1"));
                assert_eq!(task_id.as_deref(), Some("kid"));
                Some((status.clone().unwrap(), text.clone(), *usage))
            }
            _ => None,
        })
        .collect()
}

fn counts(seen: &[AdapterEvent]) -> Vec<u32> {
    seen.iter()
        .filter_map(|e| match e {
            AdapterEvent::Subagents(n) => Some(*n),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn a_subagent_is_a_background_call_a_row_with_its_work_and_one_end() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeCodex::default();
    let s = spec(dir.path());
    let (mut ad, mut rx) = started(&fake, &s).await;
    ad.input(&play(
        json!([
            agent_item("item/started", "call_sp1", "started"),
            agent_item("item/completed", "call_sp1", "started"),
            kid("turn/started", json!({"turn": {"id": "kt1", "items": [], "status": "inProgress"}})),
            kid("item/started", json!({"turnId": "kt1", "item": {"type": "commandExecution", "id": "kc1", "command": "/bin/zsh -lc 'sleep 1\necho x'", "commandActions": [], "cwd": "/w", "status": "inProgress"}})),
            kid("item/agentMessage/delta", json!({"turnId": "kt1", "itemId": "km1", "delta": "NOT MINE"})),
            kid("thread/tokenUsage/updated", json!({"turnId": "kt1", "tokenUsage": {"modelContextWindow": 400000,
                "last": {"inputTokens": 3000, "outputTokens": 0, "cachedInputTokens": 0, "reasoningOutputTokens": 0, "totalTokens": 3000},
                "total": {"inputTokens": 3000, "outputTokens": 0, "cachedInputTokens": 0, "reasoningOutputTokens": 0, "totalTokens": 3000}}})),
            {"id": 903, "method": "item/commandExecution/requestApproval",
                "params": {"threadId": "kid", "turnId": "kt1", "itemId": "kc2", "startedAtMs": 1, "command": "cargo build"}},
        ]),
        json!({"903": [
            kid("item/completed", json!({"turnId": "kt1", "item": {"type": "agentMessage", "id": "km1", "text": "Working on it"}})),
            kid("turn/completed", json!({"turn": {"id": "kt1", "status": "completed", "items": [{"type": "agentMessage", "id": "km2", "text": "DONE: 42"}]}})),
            // The parent's own word of the end: the same end.
            agent_item("item/started", "subagent-completed-kt1", "completed"),
            agent_item("item/completed", "subagent-completed-kt1", "completed"),
            note("turn/completed", json!({"threadId": "th1", "turn": {"id": "u1", "items": [], "status": "completed"}})),
        ]}),
    ))
    .await
    .unwrap();
    let seen = until(&mut rx, |e| {
        matches!(e, AdapterEvent::Event(ev) if matches!(ev.kind, EventKind::ApprovalRequest { .. }))
    })
    .await;
    let k = kinds(&seen);
    assert_eq!(
        calls_of(&k, "call_sp1"),
        vec![(
            "Agent",
            json!({"description": "worker", "agent_path": "/root/worker", "run_in_background": true, "model": "gpt-5.6"})
        )]
    );
    assert_eq!(
        result_of(&k, "call_sp1"),
        Some("Async agent launched successfully.\nagentId: kid")
    );
    let rows: Vec<&Vec<LiveSubagent>> = seen
        .iter()
        .filter_map(|e| match e {
            AdapterEvent::LiveSubagents(r) => Some(r),
            _ => None,
        })
        .collect();
    let last = rows.last().unwrap();
    assert_eq!(last.len(), 1);
    let row = &last[0];
    assert_eq!(
        (
            row.task_id.as_str(),
            row.description.as_str(),
            row.activity.as_deref(),
            row.total_tokens,
            row.tool_uses,
            row.call_id.as_deref(),
            row.kind,
            row.stoppable
        ),
        (
            "kid",
            "worker",
            Some("Running sleep 1"),
            Some(3000),
            Some(1),
            Some("call_sp1"),
            Some(LiveKind::Agent),
            true
        )
    );
    assert_eq!(counts(&seen).last(), Some(&1));
    assert!(!k
        .iter()
        .any(|k| matches!(k, EventKind::AgentMessage { text, .. } if text.contains("NOT MINE"))));
    let Some(EventKind::ApprovalRequest {
        request_id,
        subagent,
        ..
    }) = k.last().cloned().cloned()
    else {
        panic!("no card")
    };
    assert_eq!(
        subagent,
        Some(RequestSubagent {
            task_id: "kid".into(),
            description: "worker".into()
        })
    );
    ad.answer_approval(&request_id, "accept", None)
        .await
        .unwrap();
    let seen = until(&mut rx, |e| matches!(e, AdapterEvent::TurnEnded { .. })).await;
    assert_eq!(answer_to(&fake, 903)["decision"], "accept");
    let ended = ends(&seen);
    assert_eq!(ended.len(), 1, "{ended:?}");
    let (status, text, usage) = &ended[0];
    assert_eq!((status.as_str(), text.as_str()), ("completed", "DONE: 42"));
    let usage = usage.unwrap();
    assert_eq!((usage.total_tokens, usage.tool_uses), (3000, 1));
    assert_eq!(counts(&seen).last(), Some(&0));
    assert!(!kinds(&seen)
        .iter()
        .any(|k| matches!(k, EventKind::AgentMessage { text, .. } if text.contains("DONE"))));
    ad.kill().await.unwrap();
}

/// What a subagent spends is in the session's next `usage`, by model: in its turn's, or in the
/// one after it when the subagent goes on past the turn. One with its parent's context counts
/// from the parent's totals, which Codex repeats after a first request that failed.
#[tokio::test]
async fn a_subagents_tokens_are_in_the_sessions_usage() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeCodex::default();
    let s = spec(dir.path());
    let (mut ad, mut rx) = started(&fake, &s).await;
    let mut kid_started = agent_item("item/completed", "call_sp1", "started");
    kid_started["params"]["item"]["model"] = json!("gpt-5.6-mini");
    let kid_usage = |total: [u64; 4], last: [u64; 4]| {
        let mut n = token_usage(9, total, last);
        n["params"]["threadId"] = json!("kid");
        n
    };
    let mut turn = async |n: u32, frames: Vec<Value>| {
        let end = note(
            "turn/completed",
            json!({"threadId": "th1", "turn": {"id": format!("u{n}"), "items": [], "status": "completed"}}),
        );
        let frames: Vec<Value> = frames.into_iter().chain([end]).collect();
        ad.input(&play(json!(frames), json!({}))).await.unwrap();
        let seen = until(&mut rx, |e| matches!(e, AdapterEvent::TurnEnded { .. })).await;
        let usage = kinds(&seen).into_iter().find_map(|k| match k {
            EventKind::Usage {
                input_tokens,
                output_tokens,
                cost_models,
                ..
            } => Some((*input_tokens, *output_tokens, cost_models.clone())),
            _ => None,
        });
        usage.expect("no usage")
    };
    let part = |model: &str, [input, output, cache_read, cache_write]: [u64; 4]| ModelCost {
        model: model.into(),
        tokens: CostTokens {
            input,
            output,
            cache_read,
            cache_write,
        },
        cost_usd: None,
    };
    let got = turn(
        1,
        vec![
            token_usage(1, [1000, 700, 100, 20], [1000, 700, 100, 20]),
            kid_started,
            kid_usage([1000, 700, 100, 20], [1000, 700, 100, 20]),
            kid_usage([3000, 1700, 300, 50], [2000, 1000, 200, 30]),
            kid_usage([3500, 2100, 300, 60], [500, 400, 0, 10]),
        ],
    )
    .await;
    let both = vec![
        part("gpt-5.6", [200, 20, 700, 100]),
        part("gpt-5.6-mini", [900, 40, 1400, 200]),
    ];
    assert_eq!(got, (200, 20, both));
    // The subagent goes on while the session has no turn, then says no more.
    let got = turn(
        2,
        vec![
            kid_usage([3600, 2100, 300, 65], [100, 0, 0, 5]),
            token_usage(2, [1100, 700, 100, 25], [100, 0, 0, 5]),
        ],
    )
    .await;
    let both = vec![
        part("gpt-5.6", [100, 5, 0, 0]),
        part("gpt-5.6-mini", [100, 5, 0, 0]),
    ];
    assert_eq!(got, (100, 5, both));
    let last = token_usage(3, [1200, 700, 100, 30], [100, 0, 0, 5]);
    assert_eq!(turn(3, vec![last]).await, (100, 5, vec![]));
    ad.kill().await.unwrap();
}

#[tokio::test]
async fn a_subagent_outlives_the_turn_with_its_request_and_its_stop_interrupts_its_turn() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeCodex::default();
    let s = spec(dir.path());
    let (mut ad, mut rx) = started(&fake, &s).await;
    ad.input(&play(
        json!([
            agent_item("item/completed", "call_sp1", "started"),
            kid("turn/started", json!({"turn": {"id": "kt1", "items": [], "status": "inProgress"}})),
            {"id": 903, "method": "item/commandExecution/requestApproval",
                "params": {"threadId": "kid", "turnId": "kt1", "itemId": "kc2", "startedAtMs": 1, "command": "cargo build"}},
            note("turn/completed", json!({"threadId": "th1", "turn": {"id": "u1", "items": [], "status": "completed"}})),
        ]),
        json!({}),
    ))
    .await
    .unwrap();
    let mut seen = until(&mut rx, |e| matches!(e, AdapterEvent::TurnEnded { .. })).await;
    // The session's Stop is not the subagent's.
    ad.stop().await.unwrap();
    ad.stop_task("kid").await.unwrap();
    seen.extend(until(&mut rx, |e| matches!(e, AdapterEvent::Subagents(0))).await);
    let k = kinds(&seen);
    let card = k
        .iter()
        .position(|k| {
            matches!(
                k,
                EventKind::ApprovalRequest {
                    subagent: Some(_),
                    ..
                }
            )
        })
        .expect("the subagent's card");
    let cancel = k
        .iter()
        .position(|k| matches!(k, EventKind::ApprovalCancel { .. }))
        .expect("its cancel at its stop");
    let turn_end = k
        .iter()
        .position(|k| {
            matches!(
                k,
                EventKind::Status {
                    state: SessionState::Idle,
                    ..
                }
            )
        })
        .unwrap();
    assert!(card < turn_end && turn_end < cancel, "{k:#?}");
    assert_eq!(answer_to(&fake, 903)["decision"], "cancel");
    let interrupt = fake.calls("turn/interrupt");
    assert_eq!(interrupt.len(), 1, "{interrupt:?}");
    assert_eq!(
        interrupt[0]["params"],
        json!({"threadId": "kid", "turnId": "kt1"})
    );
    let ended = ends(&seen);
    assert_eq!(ended.len(), 1, "{ended:?}");
    assert_eq!(ended[0].0, "stopped");
    ad.kill().await.unwrap();
}

#[tokio::test]
async fn a_subagent_working_again_is_a_new_row_and_its_interruption_stops_it() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeCodex::default();
    let s = spec(dir.path());
    let (mut ad, mut rx) = started(&fake, &s).await;
    ad.input(&play(
        json!([
            agent_item("item/completed", "call_sp1", "started"),
            kid("turn/started", json!({"turn": {"id": "kt1", "items": [], "status": "inProgress"}})),
            kid("turn/completed", json!({"turn": {"id": "kt1", "status": "completed", "items": [{"type": "agentMessage", "id": "km1", "text": "first"}]}})),
            // Codex sent it a message: a turn of its own.
            agent_item("item/completed", "call_sp9", "interacted"),
            kid("turn/started", json!({"turn": {"id": "kt2", "items": [], "status": "inProgress"}})),
            // The parent's word of the first end comes late: not this turn's.
            agent_item("item/completed", "subagent-completed-kt1", "completed"),
            kid("item/completed", json!({"turnId": "kt2", "item": {"type": "agentMessage", "id": "km2", "text": "half way"}})),
            agent_item("item/completed", "call_sp10", "interrupted"),
            kid("turn/completed", json!({"turn": {"id": "kt2", "status": "interrupted", "items": []}})),
            note("turn/completed", json!({"threadId": "th1", "turn": {"id": "u1", "items": [], "status": "completed"}})),
        ]),
        json!({}),
    ))
    .await
    .unwrap();
    let seen = until(&mut rx, |e| matches!(e, AdapterEvent::TurnEnded { .. })).await;
    let ended: Vec<(String, String)> = ends(&seen).into_iter().map(|(s, t, _)| (s, t)).collect();
    assert_eq!(
        ended,
        vec![
            ("completed".to_string(), "first".to_string()),
            ("stopped".to_string(), "half way".to_string())
        ]
    );
    assert_eq!(counts(&seen), vec![1, 0, 1, 0]);
    ad.kill().await.unwrap();
}

#[tokio::test]
async fn a_message_left_in_an_ended_subagents_mailbox_is_no_row() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeCodex::default();
    let s = spec(dir.path());
    let (mut ad, mut rx) = started(&fake, &s).await;
    ad.input(&play(
        json!([
            agent_item("item/completed", "call_sp1", "started"),
            kid("turn/started", json!({"turn": {"id": "kt1", "items": [], "status": "inProgress"}})),
            kid("turn/completed", json!({"turn": {"id": "kt1", "status": "completed", "items": [{"type": "agentMessage", "id": "km1", "text": "first"}]}})),
            // `send_message`: the message waits in its mailbox, no turn follows.
            agent_item("item/completed", "call_sp9", "interacted"),
            note("turn/completed", json!({"threadId": "th1", "turn": {"id": "u1", "items": [], "status": "completed"}})),
        ]),
        json!({}),
    ))
    .await
    .unwrap();
    let seen = until(&mut rx, |e| matches!(e, AdapterEvent::TurnEnded { .. })).await;
    assert_eq!(counts(&seen), vec![1, 0]);
    ad.kill().await.unwrap();
}

#[tokio::test]
async fn a_subagents_turn_started_before_its_item_is_taken_from_its_next_notification() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeCodex::default();
    let s = spec(dir.path());
    let (mut ad, mut rx) = started(&fake, &s).await;
    ad.input(&play(
        json!([
            // As recorded: the child's turn starts a millisecond before the parent's item.
            kid("turn/started", json!({"turn": {"id": "kt1", "items": [], "status": "inProgress"}})),
            agent_item("item/completed", "call_sp1", "started"),
            kid("item/started", json!({"turnId": "kt1", "item": {"type": "commandExecution", "id": "kc1", "command": "sleep 60", "commandActions": [], "cwd": "/w", "status": "inProgress"}})),
            note("turn/completed", json!({"threadId": "th1", "turn": {"id": "u1", "items": [], "status": "completed"}})),
        ]),
        json!({}),
    ))
    .await
    .unwrap();
    let mut seen = until(&mut rx, |e| matches!(e, AdapterEvent::TurnEnded { .. })).await;
    ad.stop_task("kid").await.unwrap();
    seen.extend(until(&mut rx, |e| matches!(e, AdapterEvent::Subagents(0))).await);
    assert_eq!(
        fake.calls("turn/interrupt")[0]["params"],
        json!({"threadId": "kid", "turnId": "kt1"})
    );
    let ended = ends(&seen);
    assert_eq!(ended.len(), 1, "{ended:?}");
    assert_eq!(ended[0].0, "stopped");
    ad.kill().await.unwrap();
}

#[tokio::test]
async fn a_subagents_file_change_card_has_its_files_after_the_sessions_turn() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeCodex::default();
    let s = spec(dir.path());
    let (mut ad, mut rx) = started(&fake, &s).await;
    ad.input(&play(
        json!([
            agent_item("item/completed", "call_sp1", "started"),
            kid("turn/started", json!({"turn": {"id": "kt1", "items": [], "status": "inProgress"}})),
            kid("item/started", json!({"turnId": "kt1", "item": {"type": "fileChange", "id": "kf1", "status": "inProgress",
                "changes": [{"path": "src/c.rs", "kind": {"type": "update"}, "diff": "-a\n+b"}]}})),
            note("turn/completed", json!({"threadId": "th1", "turn": {"id": "u1", "items": [], "status": "completed"}})),
            {"id": 903, "method": "item/fileChange/requestApproval",
                "params": {"threadId": "kid", "turnId": "kt1", "itemId": "kf1", "startedAtMs": 1, "reason": "write"}},
        ]),
        json!({}),
    ))
    .await
    .unwrap();
    let seen = until(&mut rx, |e| {
        matches!(e, AdapterEvent::Event(ev) if matches!(ev.kind, EventKind::ApprovalRequest { .. }))
    })
    .await;
    let Some(EventKind::ApprovalRequest {
        args_preview,
        subagent,
        ..
    }) = kinds(&seen).into_iter().last().cloned()
    else {
        panic!("no card")
    };
    assert_eq!(subagent.map(|s| s.task_id), Some("kid".to_string()));
    assert_eq!(
        serde_json::from_str::<Value>(args_preview.as_deref().unwrap()).unwrap(),
        json!({"file_path": "src/c.rs", "diff": "Update src/c.rs\n-a\n+b"})
    );
    ad.kill().await.unwrap();
}
