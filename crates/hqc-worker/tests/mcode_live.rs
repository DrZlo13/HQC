//! Live acceptance of the generic ACP adapter against the real MiniMax Code CLI
//! (`mcode acp`). Spends the subscription, so it only runs with `HQC_LIVE_MCODE=1` (never in
//! CI):
//!
//! ```
//! HQC_LIVE_MCODE=1 HQC_MCODE_NODE=/usr/local/bin/node \
//!   HQC_MCODE_CLI=/opt/minimax-code/releases/0.8.2/node_modules/@minimax-ai/code/cli.js \
//!   cargo test -p hqc-worker --test mcode_live -- --nocapture
//! ```
//!
//! What the worker asks of every agent at its start (`initialize`, then the process ends),
//! then one turn in a fresh folder under `tmp/` in Ask: the mode goes through the config
//! option `permissionMode` (the agent's session mode `default` is not it), the model runs a
//! command MiniMax Code's own rules do not let through, the adapter answers `allow-once`, the
//! tool's result comes from `rawOutput` alone, and the process is ended.

use std::sync::Arc;
use std::time::Duration;

use hqc_proto::event::EventKind;
use hqc_proto::frame::{PermissionMode, Runtime, SessionInput};
use hqc_worker::adapter::acp::{probe, AcpAdapters, AcpOptions};
use hqc_worker::adapter::claude_code::process::OsSpawner;
use hqc_worker::adapter::AdapterEvent;
use hqc_worker::config::{AcpAgent, AcpModes, AcpSteer, EnvVars, Environment, StartSpec};
use hqc_worker::permissions::Permissions;
use tokio::sync::mpsc;
use uuid::Uuid;

/// A network call: in Ask, MiniMax Code lets safe commands, reads and writes in the working
/// folder through by its own rules and asks for this.
#[cfg(windows)]
const COMMAND: &str = "curl.exe -s https://example.com";
#[cfg(not(windows))]
const COMMAND: &str = "curl -s https://example.com";

/// Whether a process still runs.
fn alive(pid: u32) -> bool {
    let pid = pid.to_string();
    #[cfg(windows)]
    {
        // `taskkill` without `/F` answers 128 for no such process.
        std::process::Command::new("taskkill")
            .args(["/PID", &pid])
            .output()
            .map(|o| o.status.code() != Some(128))
            .unwrap_or(false)
    }
    #[cfg(unix)]
    {
        std::process::Command::new("kill")
            .args(["-0", &pid])
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }
    #[cfg(not(any(windows, unix)))]
    {
        false
    }
}

#[tokio::test]
async fn live_mcode_turn_asks_and_answers_over_acp() {
    if std::env::var("HQC_LIVE_MCODE").as_deref() != Ok("1") {
        eprintln!("skipped: set HQC_LIVE_MCODE=1 to run against the real MiniMax Code");
        return;
    }
    let node = std::env::var("HQC_MCODE_NODE").expect("HQC_MCODE_NODE: the node binary");
    let cli = std::env::var("HQC_MCODE_CLI").expect("HQC_MCODE_CLI: the cli.js of MiniMax Code");
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tmp");
    let work = root.join(format!("mcode-live-{}", Uuid::now_v7()));
    std::fs::create_dir_all(&work).unwrap();
    // Canonical, as `start` checks the working directory against the canonical workspace.
    let work = std::fs::canonicalize(&work).unwrap();
    let agent = Arc::new(AcpAgent {
        name: "mcode".into(),
        command: node.into(),
        args: vec![cli, "acp".into()],
        env: EnvVars::default(),
        modes: AcpModes {
            ask: Some("default".into()),
            auto: Some("auto".into()),
            allow_all: Some("bypassPermissions".into()),
            ask_also: vec![],
        },
        mode_option: Some("permissionMode".into()),
        allow_all_args: vec![],
        warning: None,
        steer: AcpSteer::Off,
    });

    // What the worker asks of every agent at its start: `initialize`, and the process ends.
    let found = probe(&agent, work.clone(), Duration::from_secs(60))
        .await
        .expect("mcode acp answers initialize");
    println!("probe: {found:?}");
    assert!(found.version.is_some());

    let factory = AcpAdapters::new(
        AcpOptions {
            mcp: None,
            ssh: hqc_worker::ssh::Store::in_home(&root),
            setup_timeout: Duration::from_secs(60),
            stop_grace: Duration::from_secs(10),
            kill_grace: Duration::from_secs(5),
            own_turn_quiet: Duration::from_secs(30),
            own_turn_settle: Duration::from_secs(3),
        },
        Arc::new(OsSpawner),
    );
    let session_id = Uuid::now_v7();
    let spec = StartSpec {
        agent_config: Default::default(),
        session_id,
        runtime: Runtime::Acp,
        model: None,
        workspace: work.clone(),
        workdir: work.clone(),
        environment: Arc::new(Environment::default_of(&Permissions::default())),
        runtime_session_id: None,
        system_prompt: None,
        disallowed_tools: vec![],
        auto_approve: false,
        session_token: hqc_worker::token::Secret::new("st"),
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
        acp_agent: Some(agent),
        fork: None,
        approver: false,
        decider: false,
    };
    let (tx, mut rx) = mpsc::channel(4096);
    let mut adapter = factory.create(&spec, tx);
    adapter.start(&spec).await.expect("mcode acp starts");
    adapter
        .input(&SessionInput {
            session_id,
            event_id: Uuid::now_v7(),
            text: format!(
                "Use the bash tool to run exactly this command once, verbatim: {COMMAND}. \
                 Then reply with exactly: DONE"
            ),
            artifact_ids: vec![],
            peer_prefix: vec![],
            peer: None,
            schedule_id: None,
            trigger_id: None,
            human: false,
            approval: None,
            quiet: false,
            moved: false,
            answers_question: false,
            after_turn: false,
        })
        .await
        .unwrap();

    let (mut asked, mut bash, mut result, mut final_text) = (None, None, None, None);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(300);
    loop {
        let ev = tokio::time::timeout_at(deadline, rx.recv())
            .await
            .expect("the turn did not end in 300 s")
            .expect("channel closed");
        match &ev {
            AdapterEvent::PermissionMode(m) => println!("permission_mode {}", m.as_str()),
            AdapterEvent::Event(e) => match &e.kind {
                EventKind::ApprovalRequest {
                    request_id,
                    tool,
                    options,
                    ..
                } => {
                    let ids: Vec<String> = options.iter().map(|o| o.id.clone()).collect();
                    println!("approval.request {tool} {ids:?} -> allow-once");
                    asked = Some(ids);
                    adapter
                        .answer_approval(request_id, "allow-once", None)
                        .await
                        .unwrap();
                }
                EventKind::ToolCall {
                    call_id,
                    tool,
                    args_preview,
                } => {
                    println!("tool.call {tool} {args_preview}");
                    if tool == "bash" && args_preview.contains("curl") {
                        bash = Some(call_id.clone());
                    }
                }
                EventKind::ToolResult {
                    call_id,
                    error,
                    result_preview,
                    ..
                } => {
                    if Some(call_id) == bash.as_ref() {
                        println!("tool.result error={error} {}", head(result_preview));
                        result = Some((*error, result_preview.clone()));
                    }
                }
                EventKind::AgentMessage {
                    text,
                    r#final: true,
                    ..
                } => final_text = Some(text.clone()),
                _ => {}
            },
            AdapterEvent::ToolResult { event, .. } => {
                if let EventKind::ToolResult {
                    call_id,
                    error,
                    result_preview,
                    ..
                } = &event.kind
                {
                    if Some(call_id) == bash.as_ref() {
                        println!("tool.result error={error} {}", head(result_preview));
                        result = Some((*error, result_preview.clone()));
                    }
                }
            }
            AdapterEvent::TurnEnded { .. } => break,
            AdapterEvent::Exited { error } => panic!("mcode exited: {error:?}"),
            _ => {}
        }
    }
    let pid = adapter.pid().expect("a process");
    adapter.kill().await.unwrap();
    assert!(!alive(pid), "the agent process {pid} is gone");

    let ids = asked.expect("MiniMax Code asked for the network call in Ask");
    assert!(ids.iter().any(|i| i == "allow-once"), "{ids:?}");
    assert!(ids.iter().any(|i| i == "deny"), "{ids:?}");
    assert!(bash.is_some(), "the bash call with curl was shown");
    let (error, preview) = result.expect("the bash call's result");
    assert!(!error);
    // The result of `rawOutput` alone is its text, not the JSON around it.
    assert!(preview.contains("Example Domain"), "{}", head(&preview));
    assert!(!preview.trim_start().starts_with('{'), "{}", head(&preview));
    assert!(
        final_text.as_deref().is_some_and(|t| t.contains("DONE")),
        "{final_text:?}"
    );
    let _ = std::fs::remove_dir_all(&work);
}

/// The first 120 bytes of a text, for the log.
fn head(text: &str) -> String {
    let mut end = text.len().min(120);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].replace('\n', " ")
}
