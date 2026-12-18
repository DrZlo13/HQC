//! The ACP adapter against a fake agent that speaks ACP v1 over in-memory pipes.

use std::io;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use hqc_proto::event::{ApprovalCanonical, EventKind};
use hqc_proto::frame::{PermissionMode, Runtime, SessionInput};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, watch};
use uuid::Uuid;

use super::*;
use crate::adapter::claude_code::process::{ExitInfo, Spawned};
use crate::config::{AcpModes, EnvVars};

/// What the fake agent does; every message it got is recorded.
#[derive(Clone, Default)]
struct FakeAgent {
    got: Arc<Mutex<Vec<Value>>>,
    commands: Arc<Mutex<Vec<CommandSpec>>>,
    /// `session/new` fails with this error code.
    new_error: Option<i64>,
    /// `initialize` offers `session/resume`.
    resume: bool,
    /// `session/resume` fails: the agent lost the session.
    lost: bool,
    /// The process's pid, as the spawner reports it.
    pid: Option<u32>,
    /// What the adapter's spawn hook was told ([`Adapter::on_spawn`]), and what of it there
    /// was at each `session/load`.
    told: Arc<Mutex<Vec<u32>>>,
    told_at_load: Arc<Mutex<Vec<Vec<u32>>>>,
}

impl FakeAgent {
    fn got(&self) -> Vec<Value> {
        self.got.lock().unwrap().clone()
    }

    fn methods(&self) -> Vec<String> {
        self.got()
            .iter()
            .filter_map(|v| v["method"].as_str().map(str::to_owned))
            .collect()
    }
}

/// The fake agent's config options with `model` and `thought` current: a model, a thinking
/// level whose values come in groups, and one of a category hqc does not offer.
fn config_options(model: &str, thought: &str) -> Value {
    config_options_with_mode(model, thought, "bypassPermissions")
}

/// [`config_options`] with the permission mode of category `_permission` at `mode`, as MiniMax
/// Code offers it.
fn config_options_with_mode(model: &str, thought: &str, mode: &str) -> Value {
    json!([
        {"id": "model", "name": "Model", "category": "model", "type": "select",
            "currentValue": model,
            "options": [{"value": "m1", "name": "M1"},
                {"value": "m2", "name": "M2", "description": "Faster\nand cheaper"}]},
        {"id": "effort", "name": "Thinking", "category": "thought_level", "type": "select",
            "currentValue": thought,
            "options": [{"group": "g", "name": "Levels",
                "options": [{"value": "low"}, {"value": "medium"}, {"value": "high"}]}]},
        {"id": "verbose", "name": "Verbose", "category": "_other", "type": "boolean",
            "currentValue": true},
        {"id": "permissionMode", "name": "Permission mode", "category": "_permission",
            "type": "select", "currentValue": mode,
            "options": [{"value": "default", "name": "Ask"}, {"value": "auto", "name": "Auto"},
                {"value": "bypassPermissions", "name": "Full access"}]},
    ])
}

async fn send(out: &mut tokio::io::DuplexStream, v: Value) {
    out.write_all(format!("{v}\n").as_bytes()).await.unwrap();
}

fn update(update: Value) -> Value {
    json!({"jsonrpc": "2.0", "method": "session/update",
        "params": {"sessionId": "s1", "update": update}})
}

impl Spawner for FakeAgent {
    fn spawn(&self, cmd: &CommandSpec) -> io::Result<Spawned> {
        self.commands.lock().unwrap().push(cmd.clone());
        let (stdin, agent_in) = tokio::io::duplex(1 << 20);
        let (mut out, stdout) = tokio::io::duplex(1 << 20);
        let (sig_tx, sig_rx) = watch::channel::<Option<Sig>>(None);
        // The agent exits by itself with this code.
        let (dead_tx, mut dead_rx) = watch::channel::<Option<i32>>(None);
        let me = self.clone();
        let mut stop = sig_rx.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(agent_in).lines();
            // The prompt waiting for its answer, and what it waits for.
            let mut prompt: Option<(Value, &str)> = None;
            // The model and thinking level set now.
            let mut current = (
                "m1".to_string(),
                "medium".to_string(),
                "bypassPermissions".to_string(),
            );
            let play = async {
                while let Ok(Some(line)) = lines.next_line().await {
                    let v: Value = serde_json::from_str(&line).unwrap();
                    me.got.lock().unwrap().push(v.clone());
                    let id = v["id"].clone();
                    let reply =
                        |result: Value| json!({"jsonrpc": "2.0", "id": id, "result": result});
                    match v["method"].as_str() {
                        Some("initialize") => {
                            let mut caps = json!({"loadSession": true});
                            if me.resume {
                                caps["sessionCapabilities"] = json!({"resume": {}});
                            }
                            send(
                                &mut out,
                                reply(json!({"protocolVersion": 1,
                                "agentCapabilities": caps,
                                "agentInfo": {"name": "fake", "version": "1.2.3"}})),
                            )
                            .await
                        }
                        Some("session/new") => match me.new_error {
                            Some(code) => {
                                send(
                                    &mut out,
                                    json!({"jsonrpc": "2.0", "id": id,
                                "error": {"code": code, "message": "Authentication required"}}),
                                )
                                .await
                            }
                            None => {
                                send(
                                    &mut out,
                                    reply(json!({"sessionId": "s1",
                                "modes": {"currentModeId": "default", "availableModes": [
                                    {"id": "default", "name": "Default"},
                                    {"id": "accept-edits", "name": "Accept edits"},
                                    {"id": "broken", "name": "Broken"}]},
                                "configOptions": config_options_with_mode(
                                    &current.0, &current.1, &current.2)})),
                                )
                                .await
                            }
                        },
                        Some("session/set_mode") if v["params"]["modeId"] == "broken" => {
                            send(
                                &mut out,
                                json!({"jsonrpc": "2.0", "id": id,
                                "error": {"code": -32602, "message": "no such mode"}}),
                            )
                            .await
                        }
                        Some("session/set_config_option") => {
                            let value = v["params"]["value"].as_str().unwrap_or("").to_string();
                            match v["params"]["configId"].as_str() {
                                Some("model") => current.0 = value,
                                Some("effort") => current.1 = value,
                                Some("permissionMode") => {
                                    current.2 = value;
                                    // MiniMax Code tells every session of its process.
                                    send(
                                        &mut out,
                                        update(json!({"sessionUpdate": "config_option_update",
                                            "configOptions": config_options_with_mode(
                                                &current.0, &current.1, &current.2)})),
                                    )
                                    .await;
                                }
                                _ => {}
                            }
                            send(
                                &mut out,
                                reply(json!({"configOptions": config_options_with_mode(
                                    &current.0, &current.1, &current.2)})),
                            )
                            .await
                        }
                        Some("session/load") => {
                            let told = me.told.lock().unwrap().clone();
                            me.told_at_load.lock().unwrap().push(told);
                            send(&mut out, reply(json!({}))).await
                        }
                        Some("session/resume") if me.lost => {
                            send(
                                &mut out,
                                json!({"jsonrpc": "2.0", "id": id,
                                "error": {"code": -32002, "message": "Resource not found"}}),
                            )
                            .await
                        }
                        Some("session/resume" | "session/set_mode" | "session/close") => {
                            send(&mut out, reply(json!({}))).await
                        }
                        Some("session/prompt") => {
                            let text = v["params"]["prompt"][0]["text"].as_str().unwrap_or("");
                            if let Some((first, "slow")) = prompt.take() {
                                // Another prompt during a turn, as Antigravity CLI 1.5.22 takes
                                // it (steer.log): the first answered at once with no text, the
                                // work goes on under the second, which also answers the first.
                                send(
                                    &mut out,
                                    json!({"jsonrpc": "2.0", "id": first,
                                    "result": {"stopReason": "end_turn", "usage": {
                                        "inputTokens": 100, "outputTokens": 10}}}),
                                )
                                .await;
                                send(
                                    &mut out,
                                    update(json!({"sessionUpdate": "tool_call_update",
                                    "toolCallId": "t9", "status": "completed",
                                    "rawInput": {"CommandLine": "sleep 40", "IsDaemon": false}})),
                                )
                                .await;
                                send(
                                    &mut out,
                                    update(json!({"sessionUpdate": "agent_message_chunk",
                                    "content": {"type": "text", "text": "done, and the date"}})),
                                )
                                .await;
                                send(
                                    &mut out,
                                    update(json!({"sessionUpdate": "usage_update",
                                    "used": 10878, "size": 1048576})),
                                )
                                .await;
                                send(
                                    &mut out,
                                    reply(json!({"stopReason": "end_turn", "usage": {
                                    "inputTokens": 50, "outputTokens": 5}})),
                                )
                                .await;
                            } else if text == "slow" {
                                // A foreground command that runs until a Stop or another prompt.
                                send(
                                    &mut out,
                                    update(json!({"sessionUpdate": "tool_call",
                                    "toolCallId": "t9", "title": "sleep 40", "kind": "execute",
                                    "status": "in_progress",
                                    "rawInput": {"CommandLine": "sleep 40", "IsDaemon": false}})),
                                )
                                .await;
                                prompt = Some((id.clone(), "slow"));
                            } else if let Some(shape) = text.strip_prefix("daemon") {
                                // A daemon command, the turn's end, and later the agent going
                                // on by itself once the daemon ends, with no prompt open, as
                                // Antigravity CLI 1.5.22 does (long.log); `daemon quiet`: no
                                // `usage_update` after its text.
                                send(
                                    &mut out,
                                    update(json!({"sessionUpdate": "tool_call",
                                    "toolCallId": "d1", "title": "sleep 100", "kind": "execute",
                                    "status": "in_progress",
                                    "rawInput": {"CommandLine": "sleep 100", "IsDaemon": true}})),
                                )
                                .await;
                                send(
                                    &mut out,
                                    update(json!({"sessionUpdate": "agent_message_chunk",
                                    "content": {"type": "text", "text": "started"}})),
                                )
                                .await;
                                send(&mut out, reply(json!({"stopReason": "end_turn"}))).await;
                                send(&mut out, update(json!({"sessionUpdate": "tool_call_update",
                                    "toolCallId": "d1", "status": "completed", "kind": "execute",
                                    "rawInput": {"CommandLine": "sleep 100", "IsDaemon": true},
                                    "content": [{"type": "content", "content":
                                        {"type": "text", "text": "Command exited with code 0."}}]})))
                                .await;
                                send(
                                    &mut out,
                                    update(json!({"sessionUpdate": "agent_message_chunk",
                                    "content": {"type": "text", "text": "The daemon finished."}})),
                                )
                                .await;
                                if shape != " quiet" {
                                    send(
                                        &mut out,
                                        update(json!({"sessionUpdate": "usage_update",
                                        "used": 10025, "size": 1048576})),
                                    )
                                    .await;
                                }
                            } else if let Some(cmd) = text.strip_prefix("run ") {
                                send(
                                    &mut out,
                                    update(json!({"sessionUpdate": "tool_call",
                                    "toolCallId": "t1", "title": format!("Run {cmd}"),
                                    "kind": "execute", "status": "pending",
                                    "rawInput": {"command": cmd}})),
                                )
                                .await;
                                send(&mut out, json!({"jsonrpc": "2.0", "id": 900,
                                    "method": "session/request_permission",
                                    "params": {"sessionId": "s1",
                                        "toolCall": {"toolCallId": "t1", "title": format!("Run {cmd}"),
                                            "kind": "execute", "rawInput": {"command": cmd}},
                                        "options": [
                                            {"optionId": "yes", "name": "Allow", "kind": "allow_once"},
                                            {"optionId": "always", "name": "Allow for this session", "kind": "allow_always"},
                                            {"optionId": "no", "name": "Deny", "kind": "reject_once"}]}})).await;
                                prompt = Some((id.clone(), "permission"));
                            } else if let Some(tc) = text.strip_prefix("ask-always ") {
                                // A permission request that offers no `allow_once`.
                                let tc: Value = serde_json::from_str(tc).unwrap();
                                send(&mut out, json!({"jsonrpc": "2.0", "id": 900,
                                    "method": "session/request_permission",
                                    "params": {"sessionId": "s1", "toolCall": tc,
                                        "options": [
                                            {"optionId": "always", "name": "Allow always", "kind": "allow_always"},
                                            {"optionId": "no", "name": "Deny", "kind": "reject_once"}]}})).await;
                                prompt = Some((id.clone(), "permission"));
                            } else if let Some(tc) = text.strip_prefix("ask ") {
                                // A permission request with this `toolCall`, as an agent sends it.
                                let tc: Value = serde_json::from_str(tc).unwrap();
                                send(&mut out, json!({"jsonrpc": "2.0", "id": 900,
                                    "method": "session/request_permission",
                                    "params": {"sessionId": "s1", "toolCall": tc,
                                        "options": [
                                            {"optionId": "yes", "name": "Allow", "kind": "allow_once"},
                                            {"optionId": "no", "name": "Deny", "kind": "reject_once"}]}})).await;
                                prompt = Some((id.clone(), "permission"));
                            } else if let Some(tc) = text.strip_prefix("tool ") {
                                // A tool call with these fields that the agent runs: its
                                // result comes as an update, then the turn ends.
                                let mut tc: Value = serde_json::from_str(tc).unwrap();
                                tc["sessionUpdate"] = json!("tool_call");
                                tc["toolCallId"] = json!("t1");
                                tc["status"] = json!("in_progress");
                                send(&mut out, update(tc)).await;
                                send(
                                    &mut out,
                                    update(json!({"sessionUpdate": "tool_call_update",
                                    "toolCallId": "t1", "status": "completed",
                                    "content": [{"type": "content", "content":
                                        {"type": "text", "text": "{\"reply\":\"done\"}"}}]})),
                                )
                                .await;
                                send(&mut out, reply(json!({"stopReason": "end_turn"}))).await;
                            } else if let Some(text) = text.strip_prefix("rawtool ") {
                                // A tool call whose result comes in `rawOutput` alone.
                                send(
                                    &mut out,
                                    update(json!({"sessionUpdate": "tool_call",
                                    "toolCallId": "t1", "title": "bash", "kind": "execute",
                                    "status": "in_progress", "rawInput": {"command": "echo hi"}})),
                                )
                                .await;
                                send(
                                    &mut out,
                                    update(json!({"sessionUpdate": "tool_call_update",
                                    "toolCallId": "t1", "status": "completed",
                                    "rawOutput": {"content": [{"type": "text", "text": text}],
                                        "details": {"exitCode": 0}}})),
                                )
                                .await;
                                send(&mut out, reply(json!({"stopReason": "end_turn"}))).await;
                            } else if let Some(m) = text.strip_prefix("selfmode ") {
                                // The agent moves itself (its own command, a tool).
                                send(
                                    &mut out,
                                    update(json!({"sessionUpdate": "current_mode_update",
                                    "currentModeId": m})),
                                )
                                .await;
                                send(&mut out, reply(json!({"stopReason": "end_turn"}))).await;
                            } else if let Some(shape) = text.strip_prefix("usage ") {
                                // `inputTokens` with the cache in it (it and the output add
                                // up to `totalTokens`) or without it.
                                let input = if shape == "inclusive" { 1000 } else { 200 };
                                send(
                                    &mut out,
                                    reply(json!({"stopReason": "end_turn", "usage": {
                                        "inputTokens": input, "outputTokens": 20,
                                        "totalTokens": if shape == "inclusive" { 1020 } else { 1070 },
                                        "cachedReadTokens": 800, "cachedWriteTokens": 50}})),
                                )
                                .await;
                            } else if text == "pass" {
                                // Text, a tool call, then the pass alone: the final message.
                                send(
                                    &mut out,
                                    update(json!({"sessionUpdate": "agent_message_chunk",
                                    "content": {"type": "text", "text": "Let me look."}})),
                                )
                                .await;
                                send(
                                    &mut out,
                                    update(json!({"sessionUpdate": "tool_call",
                                    "toolCallId": "t2", "title": "Read notes", "kind": "read",
                                    "status": "in_progress"})),
                                )
                                .await;
                                send(
                                    &mut out,
                                    update(json!({"sessionUpdate": "tool_call_update",
                                    "toolCallId": "t2", "status": "completed"})),
                                )
                                .await;
                                send(
                                    &mut out,
                                    update(json!({"sessionUpdate": "agent_message_chunk",
                                    "content": {"type": "text", "text": "NO_REPLY"}})),
                                )
                                .await;
                                send(&mut out, reply(json!({"stopReason": "end_turn"}))).await;
                            } else if text == "refuse" {
                                send(
                                    &mut out,
                                    update(json!({"sessionUpdate": "agent_message_chunk",
                                    "content": {"type": "text", "text": "I can't help with that."}})),
                                )
                                .await;
                                send(&mut out, reply(json!({"stopReason": "refusal"}))).await;
                            } else if let Some(shape) = text.strip_prefix("question") {
                                // MiniMax Code's questionnaire as `elicitation/create` (0.8.2):
                                // a single choice with "Other" as a field of its own, and a
                                // multiple one. "question-gone": the prompt ends with the form
                                // open, as MiniMax Code's does after 10 minutes. "question-odd":
                                // a property the card cannot ask.
                                let schema = if shape == "-odd" {
                                    json!({"type": "object", "properties": {
                                        "where": {"type": "object", "title": "Where?"}}})
                                } else {
                                    json!({"type": "object", "properties": {
                                        "color": {"type": "string", "title": "Which color?",
                                            "oneOf": [
                                                {"const": "red", "title": "Red", "description": "Warm"},
                                                {"const": "blue", "title": "Blue"}]},
                                        "color__other": {"type": "string",
                                            "title": "Which color? \u{2014} Other"},
                                        "parts": {"type": "array", "title": "Which parts?",
                                            "items": {"anyOf": [
                                                {"const": "a", "title": "Lid"},
                                                {"const": "b", "title": "Base"}]}}},
                                        "required": ["parts"]})
                                };
                                send(
                                    &mut out,
                                    json!({"jsonrpc": "2.0", "id": 901,
                                    "method": "elicitation/create",
                                    "params": {"mode": "form", "sessionId": "s1",
                                        "message": "Before I start", "requestedSchema": schema}}),
                                )
                                .await;
                                if shape == "-gone" {
                                    send(&mut out, reply(json!({"stopReason": "end_turn"}))).await;
                                } else {
                                    prompt = Some((id.clone(), "question"));
                                }
                            } else if text == "wait" {
                                prompt = Some((id.clone(), "cancel"));
                            } else if text == "bye" {
                                // Answers, then exits by itself between turns.
                                send(&mut out, reply(json!({"stopReason": "end_turn"}))).await;
                                let _ = dead_tx.send(Some(0));
                                break;
                            } else if text == "crash" {
                                // Exits during the turn.
                                let _ = dead_tx.send(Some(1));
                                break;
                            } else if text == "hangup" {
                                // Closes its connection during the turn and goes on running.
                                break;
                            } else {
                                send(
                                    &mut out,
                                    update(json!({"sessionUpdate": "agent_thought_chunk",
                                    "content": {"type": "text", "text": "Thinking."}})),
                                )
                                .await;
                                send(
                                    &mut out,
                                    update(json!({"sessionUpdate": "agent_message_chunk",
                                    "content": {"type": "text", "text": "Hi "}})),
                                )
                                .await;
                                send(
                                    &mut out,
                                    update(json!({"sessionUpdate": "agent_message_chunk",
                                    "content": {"type": "text", "text": "there"}})),
                                )
                                .await;
                                send(
                                    &mut out,
                                    update(json!({"sessionUpdate": "usage_update",
                                    "used": 1200, "size": 200000})),
                                )
                                .await;
                                send(
                                    &mut out,
                                    update(json!({"sessionUpdate": "session_info_update",
                                    "title": "Greeting"})),
                                )
                                .await;
                                send(&mut out, reply(json!({"stopReason": "end_turn"}))).await;
                            }
                        }
                        Some("session/cancel") => {
                            if let Some((pid, _)) = prompt.take() {
                                send(
                                    &mut out,
                                    json!({"jsonrpc": "2.0", "id": pid,
                                    "result": {"stopReason": "cancelled"}}),
                                )
                                .await;
                            }
                        }
                        None if id == json!(901) => {
                            // The answer to the form, as the turn's final message.
                            if let Some((pid, _)) = prompt.take() {
                                send(
                                    &mut out,
                                    update(json!({"sessionUpdate": "agent_message_chunk",
                                    "content": {"type": "text", "text": v["result"].to_string()}})),
                                )
                                .await;
                                send(
                                    &mut out,
                                    json!({"jsonrpc": "2.0", "id": pid,
                                    "result": {"stopReason": "end_turn"}}),
                                )
                                .await;
                            }
                        }
                        None if id == json!(900) => {
                            // The answer to the permission request.
                            let status = if v["result"]["outcome"]["optionId"] == "yes" {
                                "completed"
                            } else {
                                "failed"
                            };
                            send(&mut out, update(json!({"sessionUpdate": "tool_call_update",
                                "toolCallId": "t1", "status": status,
                                "content": [{"type": "content", "content": {"type": "text", "text": "done"}}]}))).await;
                            if let Some((pid, _)) = prompt.take() {
                                send(
                                    &mut out,
                                    json!({"jsonrpc": "2.0", "id": pid,
                                    "result": {"stopReason": "end_turn"}}),
                                )
                                .await;
                            }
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
        let signal = Box::new(move |s: Sig| {
            let _ = sig_tx.send(Some(s));
            Ok(())
        });
        let mut rx = sig_rx;
        let exit = Box::pin(async move {
            tokio::select! {
                _ = rx.wait_for(Option::is_some) => Ok(ExitInfo {
                    code: None,
                    signal: Some(15),
                }),
                // A fake agent that ended without exiting (its sender dropped) runs on.
                Ok(c) = dead_rx.wait_for(Option::is_some) => Ok(ExitInfo {
                    code: *c,
                    signal: None,
                }),
            }
        });
        Ok(Spawned {
            pid: self.pid,
            stdin: Box::pin(stdin),
            stdout: Box::pin(stdout),
            stderr: None,
            signal,
            exit,
        })
    }
}

fn steering_agent() -> Arc<AcpAgent> {
    let mut a = (*agent(AcpModes::default())).clone();
    a.steer = AcpSteer::Prompt;
    Arc::new(a)
}

fn agent(modes: AcpModes) -> Arc<AcpAgent> {
    Arc::new(AcpAgent {
        name: "fake".into(),
        command: "/opt/test/fake-agent".into(),
        args: vec!["acp".into()],
        env: EnvVars::default(),
        modes,
        mode_option: None,
        allow_all_args: vec![],
        warning: None,
        steer: AcpSteer::Off,
    })
}

fn spec(workdir: &std::path::Path, agent: Arc<AcpAgent>) -> StartSpec {
    let workdir = workdir.canonicalize().unwrap();
    StartSpec {
        agent_config: Default::default(),
        session_id: Uuid::now_v7(),
        runtime: Runtime::Acp,
        model: None,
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
    }
}

fn adapters(fake: &FakeAgent) -> AcpAdapters {
    let dir = std::env::temp_dir().join("hqc-acp-tests");
    AcpAdapters::new(
        AcpOptions {
            mcp: Some(McpLaunch {
                program: "/opt/test/hqc-worker".into(),
                socket: dir.join("mcp.sock"),
                bin_dir: dir.join("bin"),
            }),
            ssh: crate::ssh::Store::in_home(&dir),
            setup_timeout: Duration::from_secs(5),
            stop_grace: Duration::from_secs(5),
            kill_grace: Duration::from_millis(100),
            own_turn_quiet: Duration::from_millis(600),
            own_turn_settle: Duration::from_millis(150),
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
    }
}

/// Events until `until` holds for one; panics after 5 s.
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

#[tokio::test]
async fn a_turn_streams_and_ends_with_the_final_message() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeAgent::default();
    let a = agent(AcpModes::default());
    let s = spec(dir.path(), a);
    let (tx, mut rx) = mpsc::channel(256);
    let mut ad = adapters(&fake).create(&s, tx);
    ad.start(&s).await.unwrap();
    let seen = until(&mut rx, |e| matches!(e, AdapterEvent::PermissionMode(_))).await;
    assert!(seen.contains(&AdapterEvent::RuntimeSessionId("s1".into())));
    // No `modes` in the table: never switched, runs Ask.
    assert!(!fake.methods().contains(&"session/set_mode".to_string()));
    assert_eq!(
        seen.last(),
        Some(&AdapterEvent::PermissionMode(PermissionMode::Ask))
    );
    // hqc's MCP server goes in `mcpServers`, its token in its `env`.
    let new = fake
        .got()
        .into_iter()
        .find(|v| v["method"] == "session/new")
        .unwrap();
    assert_eq!(new["params"]["mcpServers"][0]["name"], "hqc");
    assert_eq!(
        new["params"]["mcpServers"][0]["command"],
        "/opt/test/hqc-worker"
    );
    assert_eq!(new["params"]["mcpServers"][0]["env"][0]["value"], "st");
    let init = fake
        .got()
        .into_iter()
        .find(|v| v["method"] == "initialize")
        .unwrap();
    assert_eq!(init["params"]["clientCapabilities"]["terminal"], false);
    // The agent's questions come as forms, not links.
    assert_eq!(
        init["params"]["clientCapabilities"]["elicitation"],
        json!({"form": {}})
    );
    let cmd = fake.commands.lock().unwrap()[0].clone();
    assert_eq!(cmd.args, vec!["acp".to_string()]);

    let i = input("hello");
    ad.input(&i).await.unwrap();
    let seen = until(&mut rx, |e| matches!(e, AdapterEvent::TurnEnded { .. })).await;
    assert!(seen.contains(&AdapterEvent::InputAccepted {
        event_id: i.event_id,
        joined: false
    }));
    assert!(seen.contains(&AdapterEvent::Title("Greeting".into())));
    let k = kinds(&seen);
    assert!(k
        .iter()
        .any(|k| matches!(k, EventKind::AgentThinking { text } if text == "Thinking.")));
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
    assert!(k.iter().any(|k| matches!(
        k,
        EventKind::Usage {
            context_tokens: Some(1200),
            context_limit: Some(200000),
            ..
        }
    )));
    assert!(k.iter().any(|k| matches!(
        k,
        EventKind::Status {
            state: SessionState::Idle,
            ..
        }
    )));
    ad.kill().await.unwrap();
}

/// `input_tokens` of `usage` is the input outside the cache whichever way the agent counts:
/// with the cache inside `inputTokens` (it and the output add up to `totalTokens`) the cache is
/// taken off, otherwise `inputTokens` goes as it is.
#[tokio::test]
async fn the_input_tokens_of_a_turn_are_taken_outside_the_cache() {
    for (shape, want) in [("inclusive", 150), ("separate", 200)] {
        let dir = tempfile::tempdir().unwrap();
        let fake = FakeAgent::default();
        let s = spec(dir.path(), agent(AcpModes::default()));
        let (tx, mut rx) = mpsc::channel(256);
        let mut ad = adapters(&fake).create(&s, tx);
        ad.start(&s).await.unwrap();
        until(&mut rx, |e| matches!(e, AdapterEvent::PermissionMode(_))).await;
        ad.input(&input(&format!("usage {shape}"))).await.unwrap();
        let seen = until(&mut rx, |e| matches!(e, AdapterEvent::TurnEnded { .. })).await;
        assert!(
            kinds(&seen).iter().any(|k| matches!(k, EventKind::Usage {
                input_tokens, output_tokens: 20, cache_read: Some(800), cache_write: Some(50), ..
            } if *input_tokens == want)),
            "{shape}: {:?}",
            kinds(&seen)
        );
        ad.kill().await.unwrap();
    }
}

#[tokio::test]
async fn a_denied_command_is_refused_without_a_card() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeAgent::default();
    let s = spec(dir.path(), agent(AcpModes::default()));
    let (tx, mut rx) = mpsc::channel(256);
    let mut ad = adapters(&fake).create(&s, tx);
    ad.start(&s).await.unwrap();
    until(&mut rx, |e| matches!(e, AdapterEvent::PermissionMode(_))).await;
    // `Bash(sudo:*)` is in the default deny list.
    ad.input(&input("run sudo rm -rf /tmp/x")).await.unwrap();
    let seen = until(&mut rx, |e| matches!(e, AdapterEvent::TurnEnded { .. })).await;
    let k = kinds(&seen);
    assert!(!k
        .iter()
        .any(|k| matches!(k, EventKind::ApprovalRequest { .. })));
    assert!(k
        .iter()
        .any(|k| matches!(k, EventKind::System { code, .. } if code == POLICY_DENIED)));
    let answer = fake.got().into_iter().find(|v| v["id"] == 900).unwrap();
    assert_eq!(answer["result"]["outcome"]["optionId"], "no");
    ad.kill().await.unwrap();
}

#[tokio::test]
async fn a_command_is_asked_with_the_agents_options() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeAgent::default();
    let s = spec(dir.path(), agent(AcpModes::default()));
    let (tx, mut rx) = mpsc::channel(256);
    let mut ad = adapters(&fake).create(&s, tx);
    ad.start(&s).await.unwrap();
    until(&mut rx, |e| matches!(e, AdapterEvent::PermissionMode(_))).await;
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
    assert_eq!(args_preview.as_deref(), Some("cargo build"));
    let ids: Vec<_> = options
        .iter()
        .map(|o| (o.id.as_str(), o.canonical))
        .collect();
    assert_eq!(
        ids,
        vec![
            ("yes", ApprovalCanonical::Once),
            ("always", ApprovalCanonical::Session),
            ("no", ApprovalCanonical::Deny)
        ]
    );
    ad.answer_approval(&request_id, "yes", None).await.unwrap();
    let seen = until(&mut rx, |e| matches!(e, AdapterEvent::TurnEnded { .. })).await;
    assert!(kinds(&seen)
        .iter()
        .any(|k| matches!(k, EventKind::ToolResult { error: false, result_preview, .. } if result_preview.starts_with("done"))));
    ad.kill().await.unwrap();
}

#[tokio::test]
async fn stop_cancels_the_turn_without_a_final_message() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeAgent::default();
    let s = spec(dir.path(), agent(AcpModes::default()));
    let (tx, mut rx) = mpsc::channel(256);
    let mut ad = adapters(&fake).create(&s, tx);
    ad.start(&s).await.unwrap();
    until(&mut rx, |e| matches!(e, AdapterEvent::PermissionMode(_))).await;
    ad.input(&input("wait")).await.unwrap();
    until(&mut rx, |e| matches!(e, AdapterEvent::InputAccepted { .. })).await;
    ad.stop().await.unwrap();
    let seen = until(&mut rx, |e| matches!(e, AdapterEvent::TurnEnded { .. })).await;
    assert!(!kinds(&seen)
        .iter()
        .any(|k| matches!(k, EventKind::AgentMessage { r#final: true, .. })));
    assert!(fake.methods().contains(&"session/cancel".to_string()));
    ad.kill().await.unwrap();
}

#[tokio::test]
async fn modes_and_the_model_are_set_by_the_agents_ids() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeAgent::default();
    let a = agent(AcpModes {
        ask: Some("default".into()),
        auto: Some("accept-edits".into()),
        allow_all: None,
        ask_also: vec![],
    });
    let mut s = spec(dir.path(), a);
    // Allow all asked, the table has none: the next lower, Auto.
    s.permission_mode = PermissionMode::AllowAll;
    s.model = Some("m2".into());
    let (tx, mut rx) = mpsc::channel(256);
    let mut ad = adapters(&fake).create(&s, tx);
    ad.start(&s).await.unwrap();
    let seen = until(&mut rx, |e| matches!(e, AdapterEvent::PermissionMode(_))).await;
    assert_eq!(
        seen.last(),
        Some(&AdapterEvent::PermissionMode(PermissionMode::Auto))
    );
    // The model is set after the mode; wait for it.
    tokio::time::sleep(Duration::from_millis(50)).await;
    let got = fake.got();
    let set_mode = got
        .iter()
        .find(|v| v["method"] == "session/set_mode")
        .unwrap();
    assert_eq!(set_mode["params"]["modeId"], "accept-edits");
    let set_model = got
        .iter()
        .find(|v| v["method"] == "session/set_config_option")
        .unwrap();
    assert_eq!(set_model["params"]["configId"], "model");
    assert_eq!(set_model["params"]["value"], "m2");
    ad.set_permission_mode(PermissionMode::Ask).await.unwrap();
    until(&mut rx, |e| {
        *e == AdapterEvent::PermissionMode(PermissionMode::Ask)
    })
    .await;
    ad.kill().await.unwrap();
}

/// An agent whose permission mode is a config option of its own (MiniMax Code's
/// `permissionMode`, category `_permission`, set for the whole process): the mode goes there,
/// never into the agent's session modes, and those are not read as hqc's modes.
#[tokio::test]
async fn a_mode_option_carries_the_mode_and_session_modes_are_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeAgent::default();
    let mut a = (*agent(AcpModes {
        ask: Some("default".into()),
        auto: Some("auto".into()),
        allow_all: Some("bypassPermissions".into()),
        ask_also: vec![],
    }))
    .clone();
    a.mode_option = Some("permissionMode".into());
    let s = spec(dir.path(), Arc::new(a));
    let (tx, mut rx) = mpsc::channel(256);
    let mut ad = adapters(&fake).create(&s, tx);
    ad.start(&s).await.unwrap();
    let seen = until(&mut rx, |e| {
        *e == AdapterEvent::PermissionMode(PermissionMode::Ask)
    })
    .await;
    assert!(seen
        .iter()
        .all(|e| !matches!(e, AdapterEvent::PermissionMode(PermissionMode::AllowAll))));
    // The session's own mode id is `default` too: it must not go to `session/set_mode`.
    assert!(!fake.methods().contains(&"session/set_mode".to_string()));
    let set = fake
        .got()
        .into_iter()
        .find(|v| v["method"] == "session/set_config_option")
        .unwrap();
    assert_eq!(set["params"]["configId"], "permissionMode");
    assert_eq!(set["params"]["value"], "default");
    // The agent moves its session to its own plan mode: not a permission mode of hqc's.
    ad.input(&input("selfmode plan")).await.unwrap();
    let seen = until(&mut rx, |e| matches!(e, AdapterEvent::TurnEnded { .. })).await;
    // Ask again (the setup's own reports) at most: never a mode the table does not name.
    assert!(seen
        .iter()
        .all(|e| !matches!(e, AdapterEvent::PermissionMode(m) if *m != PermissionMode::Ask)));
    ad.set_permission_mode(PermissionMode::AllowAll)
        .await
        .unwrap();
    until(&mut rx, |e| {
        *e == AdapterEvent::PermissionMode(PermissionMode::AllowAll)
    })
    .await;
    let set = fake
        .got()
        .into_iter()
        .rfind(|v| v["method"] == "session/set_config_option")
        .unwrap();
    assert_eq!(set["params"]["configId"], "permissionMode");
    assert_eq!(set["params"]["value"], "bypassPermissions");
    ad.kill().await.unwrap();
}

/// A result an agent reports in `rawOutput` alone (MiniMax Code) is its text, not its JSON.
#[tokio::test]
async fn a_result_in_raw_output_alone_is_its_text() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeAgent::default();
    let s = spec(dir.path(), agent(AcpModes::default()));
    let (tx, mut rx) = mpsc::channel(256);
    let mut ad = adapters(&fake).create(&s, tx);
    ad.start(&s).await.unwrap();
    until(&mut rx, |e| matches!(e, AdapterEvent::PermissionMode(_))).await;
    ad.input(&input("rawtool probe-ask")).await.unwrap();
    let seen = until(&mut rx, |e| matches!(e, AdapterEvent::TurnEnded { .. })).await;
    assert!(kinds(&seen).iter().any(|k| matches!(k,
        EventKind::ToolResult { error: false, result_preview, .. }
            if result_preview.trim() == "probe-ask")));
    ad.kill().await.unwrap();
}

#[test]
fn raw_output_text_reads_its_content_blocks() {
    assert_eq!(
        raw_output_text(
            &json!({"content": [{"type": "text", "text": "hi"}], "details": {"exitCode": 0}})
        ),
        "hi\n"
    );
    assert_eq!(
        raw_output_text(&json!({"content": [{"type": "content",
            "content": {"type": "text", "text": "hi"}}]})),
        "hi\n"
    );
    assert_eq!(raw_output_text(&json!("plain")), "plain");
    assert_eq!(
        raw_output_text(&json!({"details": {"exitCode": 0}})),
        "{\"details\":{\"exitCode\":0}}"
    );
}

#[tokio::test]
async fn a_signed_out_agent_fails_the_start_with_a_line() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeAgent {
        new_error: Some(-32000),
        ..FakeAgent::default()
    };
    let s = spec(dir.path(), agent(AcpModes::default()));
    let (tx, mut rx) = mpsc::channel(256);
    let mut ad = adapters(&fake).create(&s, tx);
    assert!(ad.start(&s).await.is_err());
    let seen = until(&mut rx, |e| {
        matches!(e, AdapterEvent::Event(ev) if matches!(&ev.kind, EventKind::System { code, .. } if code == AGENT_SIGNED_OUT))
    })
    .await;
    assert!(!seen.is_empty());
}

#[tokio::test]
async fn a_session_is_continued_by_resume() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeAgent {
        resume: true,
        ..FakeAgent::default()
    };
    let mut s = spec(dir.path(), agent(AcpModes::default()));
    s.runtime_session_id = Some("s1".into());
    let (tx, mut rx) = mpsc::channel(256);
    let mut ad = adapters(&fake).create(&s, tx);
    ad.resume(&s).await.unwrap();
    let seen = until(&mut rx, |e| matches!(e, AdapterEvent::PermissionMode(_))).await;
    assert!(!seen
        .iter()
        .any(|e| matches!(e, AdapterEvent::RuntimeSessionId(_))));
    let m = fake.methods();
    assert!(m.contains(&"session/resume".to_string()));
    assert!(!m.contains(&"session/new".to_string()));
    ad.kill().await.unwrap();
}

#[test]
fn execute_commands_are_read_from_common_keys() {
    assert_eq!(
        execute_command(&json!({"command": "ls -la"})).as_deref(),
        Some("ls -la")
    );
    assert_eq!(
        execute_command(&json!({"cmd": ["git", "commit", "-m", "a b"]})).as_deref(),
        Some("git commit -m 'a b'")
    );
    assert_eq!(execute_command(&json!({"path": "x"})), None);
    assert_eq!(execute_command(&json!({"command": ["ls", 1]})), None);
    assert_eq!(
        execute_command(&json!({"CommandLine": "sleep 40", "IsDaemon": false})).as_deref(),
        Some("sleep 40")
    );
    assert_eq!(execute_command(&json!({"CommandLine": ["ls"]})), None);
    // Keys that name different commands: none, a card.
    assert_eq!(
        execute_command(&json!({"command": "ls", "CommandLine": "rm -rf x"})),
        None
    );
    assert_eq!(
        execute_command(&json!({"command": "ls", "CommandLine": "ls"})).as_deref(),
        Some("ls")
    );
}

#[test]
fn an_agent_runs_the_highest_mode_its_table_has() {
    let a = agent(AcpModes {
        ask: Some("a".into()),
        auto: None,
        allow_all: None,
        ask_also: vec![],
    });
    assert_eq!(a.mode_for(PermissionMode::AllowAll), PermissionMode::Ask);
    let mut b = (*agent(AcpModes::default())).clone();
    b.allow_all_args = vec!["--yolo".into()];
    assert_eq!(
        b.mode_for(PermissionMode::AllowAll),
        PermissionMode::AllowAll
    );
    assert_eq!(b.mode_for(PermissionMode::Auto), PermissionMode::Ask);
}

/// Security review of part 1: only a mode the agent took is reported; a switch it refused, or
/// one its table has no id for, is an error, so the supervisor starts it again in that mode.
#[tokio::test]
async fn a_mode_the_agent_did_not_take_is_never_reported() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeAgent::default();
    let a = agent(AcpModes {
        ask: Some("default".into()),
        auto: Some("broken".into()),
        allow_all: None,
        ask_also: vec![],
    });
    let s = spec(dir.path(), a);
    let (tx, mut rx) = mpsc::channel(256);
    let mut ad = adapters(&fake).create(&s, tx);
    ad.start(&s).await.unwrap();
    until(&mut rx, |e| {
        *e == AdapterEvent::PermissionMode(PermissionMode::Ask)
    })
    .await;
    // The agent refuses `broken`: an error, and no Auto reported.
    assert!(ad.set_permission_mode(PermissionMode::Auto).await.is_err());
    // Allow all has no id: Auto's `broken` again, refused.
    assert!(ad
        .set_permission_mode(PermissionMode::AllowAll)
        .await
        .is_err());
    ad.kill().await.unwrap();
    while let Ok(e) = rx.try_recv() {
        assert_ne!(e, AdapterEvent::PermissionMode(PermissionMode::Auto));
    }

    // A start in a mode the agent refuses falls to Ask, set and reported.
    let mut s2 = spec(dir.path(), s.acp_agent.clone().unwrap());
    s2.permission_mode = PermissionMode::Auto;
    let (tx, mut rx) = mpsc::channel(256);
    let mut ad = adapters(&fake).create(&s2, tx);
    ad.start(&s2).await.unwrap();
    let seen = until(&mut rx, |e| matches!(e, AdapterEvent::PermissionMode(_))).await;
    assert_eq!(
        seen.last(),
        Some(&AdapterEvent::PermissionMode(PermissionMode::Ask))
    );
    ad.kill().await.unwrap();
}

#[tokio::test]
async fn allow_all_by_a_start_flag_is_left_only_by_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeAgent::default();
    let mut a = (*agent(AcpModes {
        ask: Some("default".into()),
        auto: Some("auto".into()),
        allow_all: None,
        ask_also: vec![],
    }))
    .clone();
    a.allow_all_args = vec!["--yolo".into()];
    let mut s = spec(dir.path(), Arc::new(a));
    s.permission_mode = PermissionMode::AllowAll;
    let (tx, mut rx) = mpsc::channel(256);
    let mut ad = adapters(&fake).create(&s, tx);
    ad.start(&s).await.unwrap();
    until(&mut rx, |e| {
        *e == AdapterEvent::PermissionMode(PermissionMode::AllowAll)
    })
    .await;
    assert!(fake.commands.lock().unwrap()[0]
        .args
        .contains(&"--yolo".to_string()));
    assert!(ad.set_permission_mode(PermissionMode::Ask).await.is_err());
    // The agent says it is in `default` (Antigravity CLI does with its flag): the session still
    // runs Allow all, and no switch down is taken for it.
    ad.input(&input("selfmode default")).await.unwrap();
    let seen = until(&mut rx, |e| matches!(e, AdapterEvent::TurnEnded { .. })).await;
    assert!(seen
        .iter()
        .all(|e| !matches!(e, AdapterEvent::PermissionMode(m) if *m != PermissionMode::AllowAll)));
    assert!(ad.set_permission_mode(PermissionMode::Ask).await.is_err());
    assert!(ad.set_permission_mode(PermissionMode::Auto).await.is_err());
    assert!(!fake.methods().contains(&"session/set_mode".to_string()));
    ad.kill().await.unwrap();
}

/// Starts a turn in which a permission request is open: the request's id.
async fn hold_a_turn(ad: &mut Box<dyn Adapter>, rx: &mut mpsc::Receiver<AdapterEvent>) -> String {
    ad.input(&input(&format!(
        "ask {}",
        json!({"toolCallId": "t1", "title": "Run ls", "kind": "execute",
            "rawInput": {"command": "ls"}})
    )))
    .await
    .unwrap();
    let seen = until(rx, |e| {
        matches!(e, AdapterEvent::Event(ev) if matches!(ev.kind, EventKind::ApprovalRequest { .. }))
    })
    .await;
    match kinds(&seen).into_iter().last().cloned() {
        Some(EventKind::ApprovalRequest { request_id, .. }) => request_id,
        other => panic!("no request: {other:?}"),
    }
}

/// A turn the agent begins by itself runs in the mode the session has by then.
#[tokio::test]
async fn an_own_turn_begins_in_the_mode_the_session_has() {
    let fake = FakeAgent::default();
    let modes = AcpModes {
        ask: Some("default".into()),
        auto: Some("accept-edits".into()),
        allow_all: None,
        ask_also: vec![],
    };
    let (_dir, mut ad, mut rx) = started(&fake, agent(modes)).await;
    ad.set_permission_mode(PermissionMode::Auto).await.unwrap();
    ad.input(&input("daemon")).await.unwrap();
    until(&mut rx, |e| matches!(e, AdapterEvent::TurnEnded { .. })).await;
    until(&mut rx, running).await;
    assert!(ad.runs_own_turn());
    assert!(!ad.turn_keeps_mode(PermissionMode::Auto));
    assert!(ad.turn_keeps_mode(PermissionMode::Ask));
    ad.kill().await.unwrap();
}

/// A turn keeps the mode it began in: a switch during it does not reach it, and the next turn
/// runs in the new mode.
#[tokio::test]
async fn a_turn_keeps_the_mode_it_began_in() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeAgent::default();
    let s = spec(
        dir.path(),
        agent(AcpModes {
            ask: Some("default".into()),
            auto: Some("accept-edits".into()),
            allow_all: None,
            ask_also: vec![],
        }),
    );
    let (tx, mut rx) = mpsc::channel(256);
    let mut ad = adapters(&fake).create(&s, tx);
    ad.start(&s).await.unwrap();
    until(&mut rx, |e| matches!(e, AdapterEvent::PermissionMode(_))).await;
    assert!(!ad.turn_keeps_mode(PermissionMode::Auto), "no turn runs");
    let request = hold_a_turn(&mut ad, &mut rx).await;
    ad.set_permission_mode(PermissionMode::Auto).await.unwrap();
    assert!(ad.turn_keeps_mode(PermissionMode::Auto));
    assert!(!ad.turn_keeps_mode(PermissionMode::Ask));
    ad.answer_approval(&request, "no", None).await.unwrap();
    until(&mut rx, |e| matches!(e, AdapterEvent::TurnEnded { .. })).await;
    hold_a_turn(&mut ad, &mut rx).await;
    assert!(!ad.turn_keeps_mode(PermissionMode::Auto));
    assert!(ad.turn_keeps_mode(PermissionMode::Ask));
    ad.kill().await.unwrap();
}

/// A call of a tool of a server the worker gave the agent goes by its name as Claude Code's
/// (`mcp__hqc__hqc_ask`), with hqc's own tool's arguments only: the agent's `toolSummary` is
/// dropped. The result keeps the call's id. Any other call keeps the agent's title and input.
#[tokio::test]
async fn an_mcp_tool_call_goes_by_its_mcp_name() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeAgent::default();
    let s = spec(dir.path(), agent(AcpModes::default()));
    let (tx, mut rx) = mpsc::channel(256);
    let mut ad = adapters(&fake).create(&s, tx);
    ad.start(&s).await.unwrap();
    until(&mut rx, |e| matches!(e, AdapterEvent::PermissionMode(_))).await;
    let mut call = async |tc: Value| -> (String, String, String) {
        ad.input(&input(&format!("tool {tc}"))).await.unwrap();
        let seen = until(&mut rx, |e| matches!(e, AdapterEvent::TurnEnded { .. })).await;
        let ks = kinds(&seen);
        let (id, tool, args) = ks
            .iter()
            .find_map(|k| match k {
                EventKind::ToolCall {
                    call_id,
                    tool,
                    args_preview,
                } => Some((call_id.clone(), tool.clone(), args_preview.clone())),
                _ => None,
            })
            .expect("tool.call");
        let result = ks
            .iter()
            .find_map(|k| match k {
                EventKind::ToolResult { call_id, .. } => Some(call_id.clone()),
                _ => None,
            })
            .expect("tool.result");
        assert_eq!(result, id);
        (tool, args, id)
    };
    let (tool, args, _) = call(json!({"title": "Run mcp_hqc_hqc_ask", "rawInput": {
        "session": "p/s", "text": "hi", "toolSummary": "Asking p/s"}}))
    .await;
    assert_eq!(tool, "mcp__hqc__hqc_ask");
    assert_eq!(args, r#"{"text":"hi","session":"p/s"}"#);
    let (tool, args, _) = call(json!({"title": "Tool", "kind": "other",
        "_meta": {"toolName": "mcp__hqc__hqc_send"}, "rawInput": {"session": "p/s", "text": "x"}}))
    .await;
    assert_eq!(tool, "mcp__hqc__hqc_send");
    assert_eq!(args, r#"{"text":"x","session":"p/s"}"#);
    // Ambiguous (another hqc tool in the input) or not an MCP tool: as the agent wrote it.
    let raw = json!({"session": "p/s", "text": "use mcp__hqc__hqc_send", "toolSummary": "s"});
    let (tool, args, _) =
        call(json!({"title": "Run mcp_hqc_hqc_ask", "rawInput": raw.clone()})).await;
    assert_eq!(tool, "Run mcp_hqc_hqc_ask");
    assert_eq!(args, raw.to_string());
    let (tool, _, _) = call(json!({"title": "Run mcp_hqc_hqc_ask", "kind": "execute",
        "rawInput": {"command": "x"}}))
    .await;
    assert_eq!(tool, "Run mcp_hqc_hqc_ask");
    ad.kill().await.unwrap();
}

#[test]
fn mcp_args_keep_only_the_schema_keys_of_hqc_tools() {
    let raw = json!({"session": "p/s", "text": "hi", "toolSummary": "x"});
    assert_eq!(
        mcp_args("hqc", "mcp__hqc__hqc_ask", &raw),
        json!({"session": "p/s", "text": "hi"})
    );
    // A tool of another server, or one hqc does not list: as it is.
    assert_eq!(mcp_args("gh", "mcp__gh__list", &raw), raw);
    assert_eq!(mcp_args("hqc", "mcp__hqc__nope", &raw), raw);
    assert_eq!(
        mcp_args("hqc", "mcp__hqc__hqc_ask", &Value::Null),
        json!({})
    );
}

/// Security review of part 1: a request without `kind` is ACP's `other`, and one whose
/// `rawInput` says more than the command is not allowed by a rule; `deny` applies to both.
#[tokio::test]
async fn only_a_plain_execute_request_is_allowed_by_a_rule() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeAgent::default();
    let perms = crate::permissions::Permissions {
        allow: vec!["Bash(ls:*)".into()],
        ..Default::default()
    };
    let mut s = spec(dir.path(), agent(AcpModes::default()));
    s.environment = Arc::new(crate::config::Environment::default_of(&perms));
    let (tx, mut rx) = mpsc::channel(256);
    let mut ad = adapters(&fake).create(&s, tx);
    ad.start(&s).await.unwrap();
    until(&mut rx, |e| matches!(e, AdapterEvent::PermissionMode(_))).await;
    // One request: answered by the worker (`Some(option)`), or a card (`None`).
    let mut ask = async |tc: Value| -> Option<String> {
        ad.input(&input(&format!("ask {tc}"))).await.unwrap();
        let seen = until(&mut rx, |e| {
            matches!(e, AdapterEvent::TurnEnded { .. })
                || matches!(e, AdapterEvent::Event(ev) if matches!(ev.kind, EventKind::ApprovalRequest { .. }))
        })
        .await;
        if let Some(EventKind::ApprovalRequest { request_id, .. }) =
            kinds(&seen).into_iter().last().cloned()
        {
            ad.answer_approval(&request_id, "no", None).await.unwrap();
            until(&mut rx, |e| matches!(e, AdapterEvent::TurnEnded { .. })).await;
            return None;
        }
        let answer = fake
            .got()
            .into_iter()
            .rev()
            .find(|v| v["id"] == 900)
            .unwrap();
        answer["result"]["outcome"]["optionId"]
            .as_str()
            .map(str::to_owned)
    };
    let allowed = ask(json!({"toolCallId": "a", "title": "ls", "kind": "execute",
        "rawInput": {"command": "ls -la", "description": "list"}}))
    .await;
    assert_eq!(allowed.as_deref(), Some("yes"));
    let no_kind =
        ask(json!({"toolCallId": "b", "title": "ls", "rawInput": {"command": "ls"}})).await;
    assert_eq!(no_kind, None);
    let with_cwd = ask(json!({"toolCallId": "c", "title": "ls", "kind": "execute",
        "rawInput": {"command": "ls", "cwd": "/etc"}}))
    .await;
    assert_eq!(with_cwd, None);
    let denied = ask(
        json!({"toolCallId": "d", "title": "sudo", "kind": "execute",
        "rawInput": {"command": "sudo ls", "env": {"X": "1"}}}),
    )
    .await;
    assert_eq!(denied.as_deref(), Some("no"));
    ad.kill().await.unwrap();
}

/// Antigravity's `run_command`: the command is `CommandLine`, among bookkeeping keys. `deny`
/// rejects it, an allow rule lets it run, and a detached one (`IsDaemon: true`) is a card; the
/// feed and the card show the command alone unless the input says more.
#[tokio::test]
async fn an_antigravity_command_goes_through_the_rules() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeAgent::default();
    let perms = crate::permissions::Permissions {
        allow: vec!["Bash(cargo test:*)".into()],
        deny: vec!["Bash(sudo:*)".into()],
        ..Default::default()
    };
    let mut s = spec(dir.path(), agent(AcpModes::default()));
    s.environment = Arc::new(crate::config::Environment::default_of(&perms));
    let (tx, mut rx) = mpsc::channel(256);
    let mut ad = adapters(&fake).create(&s, tx);
    ad.start(&s).await.unwrap();
    until(&mut rx, |e| matches!(e, AdapterEvent::PermissionMode(_))).await;
    let agy = |cmd: &str, daemon: bool| {
        let raw = json!({"CommandLine": cmd, "IsDaemon": daemon,
            "NotificationTimeoutSeconds": 60, "WaitMsBeforeAsync": 10000,
            "toolSummary": format!("Run {cmd}")});
        json!({"toolCallId": "a", "title": cmd, "kind": "execute", "name": "run_command",
            "args": raw.clone(), "rawInput": raw})
    };
    // One request: answered by the worker (`Ok(option)`), or a card (`Err(its args)`).
    let mut ask = async |tc: Value| -> Result<String, String> {
        ad.input(&input(&format!("ask {tc}"))).await.unwrap();
        let seen = until(&mut rx, |e| {
            matches!(e, AdapterEvent::TurnEnded { .. })
                || matches!(e, AdapterEvent::Event(ev) if matches!(ev.kind, EventKind::ApprovalRequest { .. }))
        })
        .await;
        if let Some(EventKind::ApprovalRequest {
            request_id,
            args_preview,
            ..
        }) = kinds(&seen).into_iter().last().cloned()
        {
            ad.answer_approval(&request_id, "no", None).await.unwrap();
            until(&mut rx, |e| matches!(e, AdapterEvent::TurnEnded { .. })).await;
            return Err(args_preview.unwrap_or_default());
        }
        let answer = fake
            .got()
            .into_iter()
            .rev()
            .find(|v| v["id"] == 900)
            .unwrap();
        Ok(answer["result"]["outcome"]["optionId"]
            .as_str()
            .unwrap_or_default()
            .to_owned())
    };
    assert_eq!(ask(agy("sudo rm -rf /tmp/x", false)).await, Ok("no".into()));
    assert_eq!(ask(agy("sudo rm -rf /tmp/x", true)).await, Ok("no".into()));
    assert_eq!(ask(agy("cargo test -p x", false)).await, Ok("yes".into()));
    let daemon = ask(agy("cargo test -p x", true)).await.unwrap_err();
    assert!(daemon.contains(r#""IsDaemon":true"#), "{daemon}");
    assert_eq!(ask(agy("ls", false)).await, Err("ls".into()));
    ad.kill().await.unwrap();
    // The feed shows the command of such a call too.
    let fake = FakeAgent::default();
    let (tx, mut rx) = mpsc::channel(256);
    let mut ad = adapters(&fake).create(&s, tx);
    ad.start(&s).await.unwrap();
    until(&mut rx, |e| matches!(e, AdapterEvent::PermissionMode(_))).await;
    let mut tc = agy("sleep 40", false);
    tc.as_object_mut().unwrap().remove("toolCallId");
    ad.input(&input(&format!("tool {tc}"))).await.unwrap();
    let seen = until(&mut rx, |e| matches!(e, AdapterEvent::TurnEnded { .. })).await;
    let args = kinds(&seen).into_iter().find_map(|k| match k {
        EventKind::ToolCall { args_preview, .. } => Some(args_preview.clone()),
        _ => None,
    });
    assert_eq!(args.as_deref(), Some("sleep 40"));
    ad.kill().await.unwrap();
}

/// One permission request `tc` of a turn (`ask` or `ask-always`): the option the worker
/// answered (`Ok`), or the card's tool name (`Err`), which is then denied.
async fn asked(
    fake: &FakeAgent,
    ad: &mut Box<dyn Adapter>,
    rx: &mut mpsc::Receiver<AdapterEvent>,
    how: &str,
    tc: Value,
) -> Result<String, String> {
    ad.input(&input(&format!("{how} {tc}"))).await.unwrap();
    let seen = until(rx, |e| {
        matches!(e, AdapterEvent::TurnEnded { .. })
            || matches!(e, AdapterEvent::Event(ev) if matches!(ev.kind, EventKind::ApprovalRequest { .. }))
    })
    .await;
    if let Some(EventKind::ApprovalRequest {
        request_id, tool, ..
    }) = kinds(&seen).into_iter().last().cloned()
    {
        ad.answer_approval(&request_id, "no", None).await.unwrap();
        until(rx, |e| matches!(e, AdapterEvent::TurnEnded { .. })).await;
        return Err(tool);
    }
    let answer = fake
        .got()
        .into_iter()
        .rev()
        .find(|v| v["id"] == 900)
        .unwrap();
    Ok(answer["result"]["outcome"]["optionId"]
        .as_str()
        .unwrap_or_default()
        .to_owned())
}

/// A request of Antigravity 1.5.30's browser subagent for its own MCP server's tool.
fn browser(tool: &str) -> Value {
    json!({"toolCallId": "b", "title": format!("Run mcp_chrome_devtools_{tool}"), "kind": "other",
        "rawInput": {"background": "", "toolSummary": "Open the page", "url": "https://example.com/"}})
}

/// SPEC 0.364: in Allow all the worker answers every request itself (Antigravity's browser
/// subagent asks all the same) with `allow_once`, after the deny rules; an
/// `execute` call whose command it cannot read is still a card. A switch down, refused by a
/// flagged process, stops that at once.
#[tokio::test]
async fn allow_all_answers_every_request_past_the_deny_rules() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeAgent::default();
    let perms = crate::permissions::Permissions {
        deny: vec![
            "Bash(sudo:*)".into(),
            "mcp__chrome_devtools__new_page".into(),
        ],
        ..Default::default()
    };
    let mut a = (*agent(AcpModes {
        ask: Some("default".into()),
        auto: None,
        allow_all: None,
        ask_also: vec![],
    }))
    .clone();
    a.allow_all_args = vec!["--yolo".into()];
    let mut s = spec(dir.path(), Arc::new(a));
    s.environment = Arc::new(crate::config::Environment::default_of(&perms));
    s.permission_mode = PermissionMode::AllowAll;
    let (tx, mut rx) = mpsc::channel(256);
    let mut ad = adapters(&fake).create(&s, tx);
    ad.start(&s).await.unwrap();
    until(&mut rx, |e| {
        *e == AdapterEvent::PermissionMode(PermissionMode::AllowAll)
    })
    .await;
    let (f, r) = (&fake, &mut rx);
    assert_eq!(
        asked(f, &mut ad, r, "ask", browser("evaluate_script")).await,
        Ok("yes".into())
    );
    // No `allow_once`: a card, since the agent's "always" would outlive a switch down.
    assert_eq!(
        asked(f, &mut ad, r, "ask-always", browser("navigate_page")).await,
        Err("mcp_chrome_devtools_navigate_page".into())
    );
    assert_eq!(
        asked(f, &mut ad, r, "ask", browser("new_page")).await,
        Ok("no".into())
    );
    let cmd = |c: &str| json!({"toolCallId": "c", "title": c, "kind": "execute", "rawInput": {"command": c, "cwd": "/"}});
    assert_eq!(
        asked(f, &mut ad, r, "ask", cmd("cargo build")).await,
        Ok("yes".into())
    );
    assert_eq!(
        asked(f, &mut ad, r, "ask", cmd("sudo ls")).await,
        Ok("no".into())
    );
    let unread = json!({"toolCallId": "u", "title": "Run it", "kind": "execute", "rawInput": {}});
    assert!(asked(f, &mut ad, r, "ask", unread).await.is_err());
    let edit = json!({"toolCallId": "e", "title": "Edit a.rs", "kind": "edit"});
    assert_eq!(asked(f, &mut ad, r, "ask", edit).await, Ok("yes".into()));
    // Down to Ask: the process keeps its flag until a restart, the worker asks at once.
    assert!(ad.set_permission_mode(PermissionMode::Ask).await.is_err());
    assert_eq!(
        asked(f, &mut ad, r, "ask", browser("evaluate_script")).await,
        Err("mcp_chrome_devtools_evaluate_script".into())
    );
    ad.kill().await.unwrap();
}

/// SPEC 0.364: an agent that switches modes itself: the worker answers only while the agent is
/// in Allow all and hqc asked for it; not in a mode hqc did not ask for (an unknown mode the
/// agent moved to counts as Allow all), not after a switch down.
#[tokio::test]
async fn allow_all_by_a_mode_answers_only_while_asked_and_taken() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeAgent::default();
    let s = spec(
        dir.path(),
        agent(AcpModes {
            ask: Some("default".into()),
            auto: None,
            allow_all: Some("accept-edits".into()),
            ask_also: vec![],
        }),
    );
    let (tx, mut rx) = mpsc::channel(256);
    let mut ad = adapters(&fake).create(&s, tx);
    ad.start(&s).await.unwrap();
    until(&mut rx, |e| {
        *e == AdapterEvent::PermissionMode(PermissionMode::Ask)
    })
    .await;
    let (f, r) = (&fake, &mut rx);
    assert!(asked(f, &mut ad, r, "ask", browser("evaluate_script"))
        .await
        .is_err());
    ad.set_permission_mode(PermissionMode::AllowAll)
        .await
        .unwrap();
    assert_eq!(
        asked(f, &mut ad, r, "ask", browser("evaluate_script")).await,
        Ok("yes".into())
    );
    ad.set_permission_mode(PermissionMode::Auto).await.unwrap();
    assert!(asked(f, &mut ad, r, "ask", browser("evaluate_script"))
        .await
        .is_err());
    ad.input(&input("selfmode yolo")).await.unwrap();
    let seen = until(r, |e| matches!(e, AdapterEvent::TurnEnded { .. })).await;
    assert!(seen.contains(&AdapterEvent::PermissionMode(PermissionMode::AllowAll)));
    assert!(asked(f, &mut ad, r, "ask", browser("evaluate_script"))
        .await
        .is_err());
    ad.kill().await.unwrap();
}

/// SPEC 0.364 (review): Allow all that the agent refused, at the start or by a switch, leaves
/// the worker asking even when the agent then moves to its Allow all id by itself; a move to an
/// id its table does not name never makes the worker answer, a known one again does.
#[tokio::test]
async fn a_refused_or_unknown_allow_all_never_answers() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeAgent::default();
    let modes = |all: &str| AcpModes {
        ask: Some("default".into()),
        auto: None,
        allow_all: Some(all.into()),
        ask_also: vec![],
    };
    let mut s = spec(dir.path(), agent(modes("broken")));
    s.permission_mode = PermissionMode::AllowAll;
    let (tx, mut rx) = mpsc::channel(256);
    let mut ad = adapters(&fake).create(&s, tx);
    ad.start(&s).await.unwrap();
    until(&mut rx, |e| {
        *e == AdapterEvent::PermissionMode(PermissionMode::Ask)
    })
    .await;
    let (f, r) = (&fake, &mut rx);
    let moved =
        async |ad: &mut Box<dyn Adapter>, r: &mut mpsc::Receiver<AdapterEvent>, id: &str| {
            ad.input(&input(&format!("selfmode {id}"))).await.unwrap();
            until(r, |e| matches!(e, AdapterEvent::TurnEnded { .. })).await;
        };
    moved(&mut ad, r, "broken").await;
    assert!(asked(f, &mut ad, r, "ask", browser("evaluate_script"))
        .await
        .is_err());
    moved(&mut ad, r, "default").await;
    assert!(ad
        .set_permission_mode(PermissionMode::AllowAll)
        .await
        .is_err());
    moved(&mut ad, r, "broken").await;
    assert!(asked(f, &mut ad, r, "ask", browser("evaluate_script"))
        .await
        .is_err());
    ad.kill().await.unwrap();

    let fake = FakeAgent::default();
    let s = spec(dir.path(), agent(modes("accept-edits")));
    let (tx, mut rx) = mpsc::channel(256);
    let mut ad = adapters(&fake).create(&s, tx);
    ad.start(&s).await.unwrap();
    until(&mut rx, |e| matches!(e, AdapterEvent::PermissionMode(_))).await;
    let (f, r) = (&fake, &mut rx);
    ad.set_permission_mode(PermissionMode::AllowAll)
        .await
        .unwrap();
    moved(&mut ad, r, "yolo").await;
    assert!(asked(f, &mut ad, r, "ask", browser("evaluate_script"))
        .await
        .is_err());
    moved(&mut ad, r, "accept-edits").await;
    assert_eq!(
        asked(f, &mut ad, r, "ask", browser("evaluate_script")).await,
        Ok("yes".into())
    );
    ad.kill().await.unwrap();
}

/// SPEC 0.364: a tool of a server of the agent's own (`Run mcp_<server>_<tool>`) goes through
/// the worker's deny and allow rules and hqc's of the folder by that name, `mcp__<server>`
/// rules covering it; the card names it.
#[tokio::test]
async fn an_own_mcp_tool_goes_through_the_rules() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeAgent::default();
    let perms = crate::permissions::Permissions {
        allow: vec!["mcp__chrome_devtools__*".into()],
        deny: vec!["mcp__chrome_devtools__new_page".into()],
        ..Default::default()
    };
    let mut s = spec(dir.path(), agent(AcpModes::default()));
    s.environment = Arc::new(crate::config::Environment::default_of(&perms));
    let folder = crate::permissions::FolderRules::default();
    folder.set(&["mcp__fs".into()]);
    s.folder_rules = Some(folder);
    let (tx, mut rx) = mpsc::channel(256);
    let mut ad = adapters(&fake).create(&s, tx);
    ad.start(&s).await.unwrap();
    until(&mut rx, |e| matches!(e, AdapterEvent::PermissionMode(_))).await;
    let (f, r) = (&fake, &mut rx);
    assert_eq!(
        asked(f, &mut ad, r, "ask", browser("evaluate_script")).await,
        Ok("yes".into())
    );
    assert_eq!(
        asked(f, &mut ad, r, "ask", browser("new_page")).await,
        Ok("no".into())
    );
    let other = |title: &str| json!({"toolCallId": "o", "title": title, "kind": "other"});
    assert_eq!(
        asked(f, &mut ad, r, "ask", other("Run mcp_fs_read_file")).await,
        Ok("yes".into())
    );
    assert_eq!(
        asked(f, &mut ad, r, "ask", other("Run mcp_gh_list_issues")).await,
        Err("mcp_gh_list_issues".into())
    );
    // Two names in one request: not read as either.
    let mut two = browser("evaluate_script");
    two["rawInput"]["url"] = json!("mcp_gh_list_issues");
    assert_eq!(
        asked(f, &mut ad, r, "ask", two).await,
        Err("Run mcp_chrome_devtools_evaluate_script".into())
    );
    ad.kill().await.unwrap();
}

#[test]
fn own_mcp_tools_are_read_from_a_precise_title_only() {
    let servers = vec!["hqc".to_string(), "gh".to_string()];
    let read = |tc: Value| own_mcp_tool(&tc, &servers);
    let tc = |title: &str| json!({"title": title, "kind": "other"});
    assert_eq!(
        read(tc("Run mcp_chrome_devtools_evaluate_script")).as_deref(),
        Some("mcp_chrome_devtools_evaluate_script")
    );
    assert_eq!(
        read(json!({"title": "mcp_fs_read"})).as_deref(),
        Some("mcp_fs_read")
    );
    // A worker-given server's tool, a kind that carries what the model wrote, other shapes.
    assert_eq!(read(tc("Run mcp_hqc_hqc_read")), None);
    assert_eq!(read(tc("Run mcp_gh_list")), None);
    assert_eq!(
        read(json!({"title": "Run mcp_fs_read", "kind": "execute"})),
        None
    );
    for bad in [
        "Run mcp__fs__read",
        "Run mcp_fs",
        "Run mcp_fs_",
        "Run mcp__fs_read",
        "Run mcp_fs__read",
        "Please run mcp_fs_read",
        "Run mcp_fs_read now",
        "Run: mcp_fs_read",
        "Run fs_read",
    ] {
        assert_eq!(read(tc(bad)), None, "{bad}");
    }
    let mut meta = tc("Run mcp_fs_read");
    meta["_meta"] = json!({"toolName": "mcp_fs_write"});
    assert_eq!(read(meta), None);
    let mut raw = tc("Run mcp_fs_read");
    raw["rawInput"] = json!({"ServerName": "fs", "ToolName": "read"});
    assert_eq!(read(raw), None);
}

/// Security re-review: a mode the agent moved to itself that its table does not name counts as
/// Allow all, and a switch to the mode hqc last set is not skipped after it.
#[tokio::test]
async fn an_unknown_mode_the_agent_moved_to_is_allow_all() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeAgent::default();
    let s = spec(
        dir.path(),
        agent(AcpModes {
            ask: Some("default".into()),
            auto: Some("accept-edits".into()),
            allow_all: None,
            ask_also: vec![],
        }),
    );
    let (tx, mut rx) = mpsc::channel(256);
    let mut ad = adapters(&fake).create(&s, tx);
    ad.start(&s).await.unwrap();
    until(&mut rx, |e| {
        *e == AdapterEvent::PermissionMode(PermissionMode::Ask)
    })
    .await;
    ad.input(&input("selfmode yolo")).await.unwrap();
    let seen = until(&mut rx, |e| matches!(e, AdapterEvent::TurnEnded { .. })).await;
    assert!(seen.contains(&AdapterEvent::PermissionMode(PermissionMode::AllowAll)));
    // Back to Ask: sent again, not skipped.
    let before = fake
        .got()
        .iter()
        .filter(|v| v["method"] == "session/set_mode")
        .count();
    ad.set_permission_mode(PermissionMode::Ask).await.unwrap();
    let after = fake
        .got()
        .iter()
        .filter(|v| v["method"] == "session/set_mode" && v["params"]["modeId"] == "default")
        .count();
    assert!(
        after > 0
            && fake
                .got()
                .iter()
                .filter(|v| v["method"] == "session/set_mode")
                .count()
                > before
    );
    until(&mut rx, |e| {
        *e == AdapterEvent::PermissionMode(PermissionMode::Ask)
    })
    .await;
    ad.kill().await.unwrap();
}

/// The options the agent offers for its model and thinking level after the setup, from the
/// answer to `session/set_config_option`.
fn options_of(model: &str, thought: &str) -> Vec<AgentOption> {
    let v = |value: &str, name: Option<&str>, description: Option<&str>| AgentOptionValue {
        value: value.into(),
        name: name.map(Into::into),
        description: description.map(Into::into),
    };
    vec![
        AgentOption {
            id: "model".into(),
            category: "model".into(),
            name: Some("Model".into()),
            current: Some(model.into()),
            values: vec![
                v("m1", Some("M1"), None),
                v("m2", Some("M2"), Some("Faster")),
            ],
        },
        AgentOption {
            id: "effort".into(),
            category: "thought_level".into(),
            name: Some("Thinking".into()),
            current: Some(thought.into()),
            values: vec![
                v("low", None, None),
                v("medium", None, None),
                v("high", None, None),
            ],
        },
    ]
}

#[test]
fn only_select_options_of_the_model_and_thinking_level_are_offered() {
    let mut options = config_options("m1", "medium").as_array().unwrap().clone();
    options.push(json!({"id": "mode", "category": "mode", "type": "select",
        "currentValue": "default", "options": [{"value": "default"}, {"value": "plan"}]}));
    options.push(json!({"id": "empty", "category": "model", "type": "select", "options": []}));
    assert_eq!(agent_options(&options), options_of("m1", "medium"));
}

#[tokio::test]
async fn the_thinking_level_is_set_at_the_start_and_switched_later() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeAgent::default();
    let a = agent(AcpModes {
        ask: Some("default".into()),
        ..Default::default()
    });
    let mut s = spec(dir.path(), a);
    s.model = Some("m2".into());
    s.agent_config.insert("thought_level".into(), "high".into());
    let (tx, mut rx) = mpsc::channel(256);
    let mut ad = adapters(&fake).create(&s, tx);
    ad.start(&s).await.unwrap();
    let want = AdapterEvent::AgentOptions(options_of("m2", "high"));
    until(&mut rx, |e| *e == want).await;
    let sets: Vec<(Value, Value)> = fake
        .got()
        .iter()
        .filter(|v| v["method"] == "session/set_config_option")
        .map(|v| {
            (
                v["params"]["configId"].clone(),
                v["params"]["value"].clone(),
            )
        })
        .collect();
    assert_eq!(
        sets,
        vec![
            (json!("model"), json!("m2")),
            (json!("effort"), json!("high"))
        ]
    );
    // Switched while the agent runs: the options as the agent answers them.
    ad.set_agent_config("thought_level", "low").await.unwrap();
    let want = AdapterEvent::AgentOptions(options_of("m2", "low"));
    until(&mut rx, |e| *e == want).await;
    // A value the agent does not offer is not sent.
    assert!(ad.set_agent_config("thought_level", "xhigh").await.is_err());
    ad.set_model("m1").await.unwrap();
    let want = AdapterEvent::AgentOptions(options_of("m1", "low"));
    until(&mut rx, |e| *e == want).await;
    ad.kill().await.unwrap();
}

#[tokio::test]
async fn options_the_agent_tells_later_are_reported() {
    let mut sh = Shared {
        session_id: Uuid::now_v7(),
        agent: agent(AcpModes::default()),
        events: mpsc::channel(1).0,
        policy: Policy::new(&crate::permissions::Permissions::default()),
        folder_rules: None,
        workspace: std::env::temp_dir(),
        mcp_names: vec![],
        acp_session: Some("s1".into()),
        replaying: false,
        turn: None,
        asked: BTreeMap::new(),
        unanswered: Vec::new(),
        mode_ids: vec![],
        config_options: vec![],
        mode: PermissionMode::Ask,
        wanted: PermissionMode::Ask,
        unknown_mode: false,
        allow_all_flag: false,
        confirmed: true,
        context: None,
        cost: None,
        prompt_seq: 0,
        prompt_ids: Default::default(),
        daemons: Default::default(),
        last_update: Instant::now(),
        settled: false,
        role: None,
    };
    let out = sh.update(&json!({"sessionUpdate": "config_option_update",
        "configOptions": config_options("m2", "low")}));
    assert_eq!(
        out,
        vec![AdapterEvent::AgentOptions(options_of("m2", "low"))]
    );
}

fn exited(e: &AdapterEvent) -> bool {
    matches!(e, AdapterEvent::Exited { .. })
}

/// The final message of the turns in `events`.
fn finals(events: &[AdapterEvent]) -> Vec<String> {
    kinds(events)
        .into_iter()
        .filter_map(|k| match k {
            EventKind::AgentMessage {
                text,
                r#final: true,
                ..
            } => Some(text.clone()),
            _ => None,
        })
        .collect()
}

/// After its process is gone the adapter keeps nothing of it: an input fails with
/// [`AgentGone`] (the supervisor starts the agent again for it), and `resume` starts a new
/// process that continues the agent's session and runs the next turn.
async fn started_again(
    fake: &FakeAgent,
    ad: &mut Box<dyn Adapter>,
    s: &StartSpec,
    rx: &mut mpsc::Receiver<AdapterEvent>,
) {
    let e = ad.input(&input("hello")).await.unwrap_err();
    assert!(e.is::<AgentGone>(), "{e:#}");
    let mut s = s.clone();
    s.runtime_session_id = Some("s1".into());
    ad.resume(&s).await.unwrap();
    until(rx, |e| matches!(e, AdapterEvent::PermissionMode(_))).await;
    assert_eq!(fake.commands.lock().unwrap().len(), 2);
    let m = fake.methods();
    assert_eq!(m.iter().filter(|m| *m == "initialize").count(), 2);
    assert!(m.contains(&"session/resume".to_string()), "{m:?}");
    ad.input(&input("hello")).await.unwrap();
    let seen = until(rx, |e| matches!(e, AdapterEvent::TurnEnded { .. })).await;
    assert_eq!(finals(&seen), vec!["Hi there".to_string()]);
    ad.kill().await.unwrap();
}

#[tokio::test]
async fn an_agent_that_exits_between_turns_is_started_again() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeAgent {
        resume: true,
        ..FakeAgent::default()
    };
    let s = spec(dir.path(), agent(AcpModes::default()));
    let (tx, mut rx) = mpsc::channel(256);
    let mut ad = adapters(&fake).create(&s, tx);
    ad.start(&s).await.unwrap();
    until(&mut rx, |e| matches!(e, AdapterEvent::PermissionMode(_))).await;
    ad.input(&input("bye")).await.unwrap();
    // The answer and the exit race: both come, in either order.
    let mut seen = until(&mut rx, |e| {
        exited(e) || matches!(e, AdapterEvent::TurnEnded { .. })
    })
    .await;
    seen.extend(
        until(&mut rx, |e| {
            exited(e) || matches!(e, AdapterEvent::TurnEnded { .. })
        })
        .await,
    );
    assert!(seen.contains(&AdapterEvent::Exited { error: None }));
    assert_eq!(finals(&seen), vec![String::new()]);
    started_again(&fake, &mut ad, &s, &mut rx).await;
}

#[tokio::test]
async fn an_agent_that_exits_during_a_turn_is_started_again() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeAgent {
        resume: true,
        ..FakeAgent::default()
    };
    let s = spec(dir.path(), agent(AcpModes::default()));
    let (tx, mut rx) = mpsc::channel(256);
    let mut ad = adapters(&fake).create(&s, tx);
    ad.start(&s).await.unwrap();
    until(&mut rx, |e| matches!(e, AdapterEvent::PermissionMode(_))).await;
    ad.input(&input("crash")).await.unwrap();
    let seen = until(&mut rx, exited).await;
    assert_eq!(
        seen.last(),
        Some(&AdapterEvent::Exited {
            error: Some("exit code 1".into())
        })
    );
    started_again(&fake, &mut ad, &s, &mut rx).await;
}

/// A connection that ended while the process runs: the turn ends with an error line, the next
/// input ends the process (its `Exited` comes) and fails with [`AgentGone`].
#[tokio::test]
async fn a_connection_that_ended_ends_the_process() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeAgent {
        resume: true,
        ..FakeAgent::default()
    };
    let s = spec(dir.path(), agent(AcpModes::default()));
    let (tx, mut rx) = mpsc::channel(256);
    let mut ad = adapters(&fake).create(&s, tx);
    ad.start(&s).await.unwrap();
    until(&mut rx, |e| matches!(e, AdapterEvent::PermissionMode(_))).await;
    ad.input(&input("hangup")).await.unwrap();
    let seen = until(&mut rx, |e| matches!(e, AdapterEvent::TurnEnded { .. })).await;
    let f = finals(&seen);
    assert!(
        f.len() == 1 && f[0].starts_with("The agent failed the turn"),
        "{f:?}"
    );
    let e = ad.input(&input("hello")).await.unwrap_err();
    assert!(e.is::<AgentGone>(), "{e:#}");
    until(&mut rx, exited).await;
    started_again(&fake, &mut ad, &s, &mut rx).await;
}

#[test]
fn mcp_tool_names_are_read_in_both_forms_of_known_servers() {
    let servers = mcp_server_names(&[
        json!({"name": "hqc"}),
        json!({"name": "hqc_x"}),
        json!({"name": "gh"}),
    ]);
    let name = |w: &str| mcp_name(w, &servers).map(|(_, t)| t);
    assert_eq!(
        name("mcp_hqc_hqc_read").as_deref(),
        Some("mcp__hqc__hqc_read")
    );
    assert_eq!(
        name("mcp__hqc__hqc_read").as_deref(),
        Some("mcp__hqc__hqc_read")
    );
    // A name that reads as a tool of two servers is none (a card); the `__` form is exact.
    assert_eq!(name("mcp_hqc_x_list"), None);
    assert_eq!(
        name("mcp__hqc_x__list").as_deref(),
        Some("mcp__hqc_x__list")
    );
    assert_eq!(
        name("mcp_gh_get-issue").as_deref(),
        Some("mcp__gh__get-issue")
    );
    for w in [
        "mcp_other_t",
        "mcp_hqc_",
        "mcp_hqc",
        "mcp_hqc_notes.txt",
        "hqc_read",
        "mcp_hqcx_a",
    ] {
        assert_eq!(name(w), None, "{w}");
    }
    let tool = |tc: Value| mcp_tool(&tc, &servers).map(|(_, t)| t);
    let hqc_read = Some("mcp__hqc__hqc_read".to_string());
    assert_eq!(tool(json!({"title": "Run mcp_hqc_hqc_read"})), hqc_read);
    assert_eq!(
        tool(json!({"title": "mcp_hqc_hqc_read", "kind": "other"})),
        hqc_read
    );
    assert_eq!(
        tool(json!({"title": "Tool call", "_meta": {"toolName": "mcp_gh_list"}})).as_deref(),
        Some("mcp__gh__list")
    );
    // Antigravity 1.5.30: the server and the tool in `rawInput`, of any kind.
    let agy = json!({"title": "MCP Tool hqc_read", "kind": "execute", "_meta": {},
        "rawInput": {"ServerName": "hqc", "ToolName": "hqc_read", "Arguments": {"q": "x"}}});
    assert_eq!(tool(agy.clone()), hqc_read);
    assert_eq!(
        mcp_args("hqc", "mcp__hqc__hqc_read", &agy["rawInput"]),
        json!({})
    );
    assert_eq!(
        mcp_args("gh", "mcp__gh__list", &agy["rawInput"]),
        json!({"q": "x"})
    );
    assert_eq!(
        tool(json!({"rawInput": {"ServerName": "hqc_x", "ToolName": "list"}})).as_deref(),
        Some("mcp__hqc_x__list")
    );
    // Security review of 0.289: a name only from a precise place of an `other` call.
    for tc in [
        json!({"title": "Run mcp_hqc_x_list"}),
        json!({"title": "Tool call", "_meta": {"toolName": "mcp_hqc_x_list"}}),
        // An ambiguous name next to a known one still counts as another name.
        json!({"title": "Run mcp_hqc_hqc_read", "rawInput": {"note": "mcp_hqc_x_list"}}),
        json!({"title": "echo mcp_hqc_a; rm -rf ~", "kind": "execute"}),
        json!({"title": "echo mcp_hqc_a; rm -rf ~"}),
        json!({"title": "Run mcp_hqc_a", "kind": "execute"}),
        json!({"title": "Fetch mcp_hqc_x", "kind": "fetch", "rawInput": {"query": "mcp_hqc_x"}}),
        json!({"title": "Edit mcp_hqc_notes", "kind": "edit"}),
        json!({"title": "Tool", "_meta": {"x": {"toolName": "mcp_hqc_a"}}}),
        // Two names: a card.
        json!({"title": "Run mcp_gh_drop", "rawInput": {"note": "see mcp_hqc_hqc_read"}}),
        json!({"title": "Run mcp_hqc_a", "_meta": {"toolName": "mcp_gh_drop"}}),
        // Antigravity 1.5.30's shape with a mismatch: a card.
        json!({"title": "MCP Tool hqc_send", "kind": "execute",
            "rawInput": {"ServerName": "hqc", "ToolName": "hqc_read"}}),
        json!({"kind": "execute", "_meta": {"toolName": "mcp_gh_list"},
            "rawInput": {"ServerName": "hqc", "ToolName": "hqc_read"}}),
        json!({"title": "MCP Tool list", "rawInput": {"ServerName": "hq", "ToolName": "list"}}),
        json!({"title": "Run ls"}),
    ] {
        assert_eq!(tool(tc.clone()), None, "{tc}");
    }
    // Servers sharing a prefix: `gh` and `gh_admin`.
    let servers = mcp_server_names(&[json!({"name": "gh"}), json!({"name": "gh_admin"})]);
    let name = |w: &str| mcp_name(w, &servers).map(|(_, t)| t);
    assert_eq!(name("mcp_gh_admin_list"), None);
    assert_eq!(name("mcp_gh_list").as_deref(), Some("mcp__gh__list"));
    assert_eq!(
        name("mcp__gh_admin__list").as_deref(),
        Some("mcp__gh_admin__list")
    );
    assert_eq!(
        name("mcp__gh__admin_list").as_deref(),
        Some("mcp__gh__admin_list")
    );
}

/// hqc's own tools run without a card in either naming; another server's go through the
/// worker's deny and allow rules.
#[tokio::test]
async fn hqc_tools_run_without_a_card_and_others_by_the_rules() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeAgent::default();
    let perms = crate::permissions::Permissions {
        allow: vec!["mcp__my_srv__get".into()],
        deny: vec!["mcp__my_srv__drop".into()],
        ..Default::default()
    };
    let mut s = spec(dir.path(), agent(AcpModes::default()));
    s.environment = Arc::new(crate::config::Environment::default_of(&perms));
    s.mcp_servers = vec!["my_srv".into()];
    let (tx, mut rx) = mpsc::channel(256);
    let mut ad = adapters(&fake).create(&s, tx);
    ad.start(&s).await.unwrap();
    until(&mut rx, |e| matches!(e, AdapterEvent::PermissionMode(_))).await;
    // One request: answered by the worker (`Ok(option)`), or a card (`Err(tool)`).
    let mut ask = async |tc: Value| -> Result<String, String> {
        ad.input(&input(&format!("ask {tc}"))).await.unwrap();
        let seen = until(&mut rx, |e| {
            matches!(e, AdapterEvent::TurnEnded { .. })
                || matches!(e, AdapterEvent::Event(ev) if matches!(ev.kind, EventKind::ApprovalRequest { .. }))
        })
        .await;
        if let Some(EventKind::ApprovalRequest {
            request_id, tool, ..
        }) = kinds(&seen).into_iter().last().cloned()
        {
            ad.answer_approval(&request_id, "no", None).await.unwrap();
            until(&mut rx, |e| matches!(e, AdapterEvent::TurnEnded { .. })).await;
            return Err(tool);
        }
        let answer = fake
            .got()
            .into_iter()
            .rev()
            .find(|v| v["id"] == 900)
            .unwrap();
        Ok(answer["result"]["outcome"]["optionId"]
            .as_str()
            .unwrap()
            .to_owned())
    };
    let ok = |s: &str| Ok::<String, String>(s.into());
    assert_eq!(
        ask(json!({"toolCallId": "a", "title": "Run mcp_hqc_hqc_read"})).await,
        ok("yes")
    );
    assert_eq!(
        ask(json!({"toolCallId": "b", "title": "mcp__hqc__hqc_send"})).await,
        ok("yes")
    );
    assert_eq!(
        ask(json!({"toolCallId": "c", "title": "Run mcp_my_srv_get"})).await,
        ok("yes")
    );
    assert_eq!(
        ask(json!({"toolCallId": "d", "title": "Run mcp_my_srv_drop"})).await,
        ok("no")
    );
    // Security review of 0.289: no auto-allow from a word the model wrote.
    assert_eq!(
        ask(json!({"toolCallId": "g", "title": "echo mcp_hqc_a; rm -rf ~", "kind": "execute"}))
            .await,
        Err("echo mcp_hqc_a; rm -rf ~".into())
    );
    assert!(ask(
        json!({"toolCallId": "h", "title": "Search mcp_hqc_x", "kind": "fetch",
        "rawInput": {"query": "mcp_hqc_x"}})
    )
    .await
    .is_err());
    // Another server's denied tool is not let through by an allowed name beside it.
    assert!(
        ask(json!({"toolCallId": "i", "title": "Run mcp_my_srv_drop",
        "rawInput": {"x": "mcp_hqc_hqc_read"}}))
        .await
        .is_err()
    );
    assert_eq!(
        ask(json!({"toolCallId": "e", "title": "Run mcp_my_srv_put"})).await,
        Err("mcp__my_srv__put".into())
    );
    // A server the worker did not give the agent: its own tool, a card as before.
    assert_eq!(
        ask(json!({"toolCallId": "f", "title": "mcp_other_x"})).await,
        Err("mcp_other_x".into())
    );
    // Antigravity 1.5.30 names the tool in `rawInput`, as an `execute` call (SPEC §8.2).
    let agy = |id: &str, title: &str, server: &str, tool: &str, args: Value| {
        json!({"toolCallId": id, "kind": "execute", "title": title, "_meta": {},
            "rawInput": {"ServerName": server, "ToolName": tool, "Arguments": args}})
    };
    assert_eq!(
        ask(agy(
            "j1",
            "MCP Tool hqc_attach",
            "hqc",
            "hqc_attach",
            json!({"caption": "c", "kind": "file", "name": "x.md", "path": ".hqc/out/x.md"})
        ))
        .await,
        ok("yes")
    );
    assert_eq!(
        ask(agy("j2", "MCP Tool get", "my_srv", "get", json!({}))).await,
        ok("yes")
    );
    assert_eq!(
        ask(agy("j3", "MCP Tool drop", "my_srv", "drop", json!({}))).await,
        ok("no")
    );
    assert_eq!(
        ask(agy("j4", "MCP Tool put", "my_srv", "put", json!({}))).await,
        Err("mcp__my_srv__put".into())
    );
    // A title of another tool, a server not given, another tool named in the arguments, a
    // name that is no plain one: a card.
    for (id, title, server, tool, args) in [
        ("k1", "MCP Tool hqc_read", "hqc", "hqc_attach", json!({})),
        (
            "k2",
            "MCP Tool mcp_my_srv_drop",
            "hqc",
            "hqc_attach",
            json!({}),
        ),
        ("k3", "MCP Tool x", "other", "x", json!({})),
        (
            "k4",
            "MCP Tool hqc_read",
            "hqc",
            "hqc_read",
            json!({"q": "mcp_my_srv_drop"}),
        ),
        ("k5", "MCP Tool a;rm", "hqc", "a;rm", json!({})),
        ("k6", "rm -rf ~ hqc_read", "hqc", "hqc_read", json!({})),
    ] {
        assert!(
            ask(agy(id, title, server, tool, args)).await.is_err(),
            "{id}"
        );
    }
    // An `execute` call with a real command still goes the shell's way.
    assert_eq!(
        ask(
            json!({"toolCallId": "l", "kind": "execute", "title": "rm -rf x",
            "rawInput": {"CommandLine": "rm -rf x"}})
        )
        .await,
        Err("rm -rf x".into())
    );
    ad.kill().await.unwrap();
}

async fn started(
    fake: &FakeAgent,
    a: Arc<AcpAgent>,
) -> (
    tempfile::TempDir,
    Box<dyn Adapter>,
    mpsc::Receiver<AdapterEvent>,
) {
    let dir = tempfile::tempdir().unwrap();
    let s = spec(dir.path(), a);
    let (tx, mut rx) = mpsc::channel(256);
    let mut ad = adapters(fake).create(&s, tx);
    ad.start(&s).await.unwrap();
    until(&mut rx, |e| matches!(e, AdapterEvent::PermissionMode(_))).await;
    (dir, ad, rx)
}

fn replies(events: &[AdapterEvent]) -> Vec<(String, Option<Uuid>)> {
    kinds(events)
        .into_iter()
        .filter_map(|k| match k {
            EventKind::AgentMessage {
                text,
                r#final: true,
                in_reply_to,
                ..
            } => Some((text.clone(), *in_reply_to)),
            _ => None,
        })
        .collect()
}

fn running(e: &AdapterEvent) -> bool {
    matches!(e, AdapterEvent::Event(e) if matches!(e.kind,
        EventKind::Status { state: SessionState::Running, in_reply_to: None, .. }))
}

/// SPEC §8.2: the agent goes on by itself with no prompt open (Antigravity CLI when a daemon
/// command it started ends): a turn of its own, held to its final message and usage, ended once
/// the agent is quiet; the daemon counts as a background task until it ends.
#[tokio::test]
async fn a_turn_the_agent_begins_by_itself_is_held_to_its_end() {
    let fake = FakeAgent::default();
    let (_dir, mut ad, mut rx) = started(&fake, agent(AcpModes::default())).await;
    let i = input("daemon");
    ad.input(&i).await.unwrap();
    let seen = until(&mut rx, |e| matches!(e, AdapterEvent::TurnEnded { .. })).await;
    assert!(seen.contains(&AdapterEvent::BackgroundTasks(1)));
    assert_eq!(
        replies(&seen),
        vec![("started".to_string(), Some(i.event_id))]
    );
    let seen = until(&mut rx, running).await;
    assert!(seen.contains(&AdapterEvent::BackgroundTasks(0)));
    assert!(ad.runs_own_turn());
    // Without `steer` input waits for its end, and nothing joins it.
    assert!(!ad.own_turn_takes_input());
    assert!(!ad.can_inject());
    let seen = until(&mut rx, |e| *e == AdapterEvent::OwnTurnEnded).await;
    assert!(!ad.runs_own_turn());
    assert_eq!(
        replies(&seen),
        vec![("The daemon finished.".to_string(), None)]
    );
    let k = kinds(&seen);
    assert!(k.iter().any(|k| matches!(
        k,
        EventKind::Usage {
            context_tokens: Some(10025),
            ..
        }
    )));
    assert!(k.iter().any(|k| matches!(
        k,
        EventKind::Status {
            state: SessionState::Idle,
            in_reply_to: None,
            ..
        }
    )));
    assert!(!seen
        .iter()
        .any(|e| matches!(e, AdapterEvent::TurnEnded { .. })));
    ad.kill().await.unwrap();
}

/// A turn of the agent's own with no `usage_update` after its text lasts the longer quiet; a
/// Stop ends it at once, its text interrupted.
#[tokio::test]
async fn stop_ends_a_turn_of_the_agents_own_at_once() {
    let fake = FakeAgent::default();
    let (_dir, mut ad, mut rx) = started(&fake, agent(AcpModes::default())).await;
    ad.input(&input("daemon quiet")).await.unwrap();
    until(&mut rx, |e| matches!(e, AdapterEvent::TurnEnded { .. })).await;
    until(&mut rx, |e| {
        matches!(e, AdapterEvent::Event(e) if matches!(&e.kind,
            EventKind::AgentDelta { text, .. } if text == "The daemon finished."))
    })
    .await;
    // Longer than the settle time after a usage update: still running.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(ad.runs_own_turn());
    ad.stop().await.unwrap();
    let seen = until(&mut rx, |e| *e == AdapterEvent::OwnTurnEnded).await;
    assert!(kinds(&seen).iter().any(|k| matches!(
        k,
        EventKind::AgentMessage { text, interrupted: true, in_reply_to: None, .. }
            if text == "The daemon finished."
    )));
    assert!(replies(&seen).is_empty());
    assert!(!ad.runs_own_turn());
    ad.kill().await.unwrap();
}

/// SPEC §8.2, `steer = "prompt"`: input during a turn goes as another `session/prompt`; the
/// earlier prompt's answer ends nothing, the turn ends with the new one's, its final message to
/// the turn's input and its tokens those of both answers.
#[tokio::test]
async fn steering_sends_another_prompt_into_the_running_turn() {
    let fake = FakeAgent::default();
    let (_dir, mut ad, mut rx) = started(&fake, steering_agent()).await;
    let first = input("slow");
    ad.input(&first).await.unwrap();
    until(
        &mut rx,
        |e| matches!(e, AdapterEvent::Event(e) if matches!(e.kind, EventKind::ToolCall { .. })),
    )
    .await;
    assert!(ad.can_inject());
    let second = input("Also print the date afterwards.");
    assert!(ad.inject_with(&second, &[]).await.unwrap());
    let seen = until(&mut rx, |e| matches!(e, AdapterEvent::TurnEnded { .. })).await;
    assert!(seen.contains(&AdapterEvent::InputAccepted {
        event_id: second.event_id,
        joined: true
    }));
    assert_eq!(
        replies(&seen),
        vec![("done, and the date".to_string(), Some(first.event_id))]
    );
    assert!(kinds(&seen).iter().any(|k| matches!(
        k,
        EventKind::Usage {
            input_tokens: 150,
            output_tokens: 15,
            ..
        }
    )));
    let prompts = fake
        .methods()
        .iter()
        .filter(|m| *m == "session/prompt")
        .count();
    assert_eq!(prompts, 2);
    // One end only.
    assert!(tokio::time::timeout(Duration::from_millis(300), rx.recv())
        .await
        .is_err());
    ad.kill().await.unwrap();
}

/// Without `steer` (any agent by default) nothing goes into a running turn: ACP v1 defines no
/// second prompt during one.
#[tokio::test]
async fn an_agent_without_steer_takes_no_input_during_a_turn() {
    let fake = FakeAgent::default();
    let (_dir, mut ad, mut rx) = started(&fake, agent(AcpModes::default())).await;
    ad.input(&input("slow")).await.unwrap();
    until(
        &mut rx,
        |e| matches!(e, AdapterEvent::Event(e) if matches!(e.kind, EventKind::ToolCall { .. })),
    )
    .await;
    assert!(!ad.can_inject());
    assert!(!ad.runs_own_turn());
    assert!(!ad.inject_with(&input("more"), &[]).await.unwrap());
    ad.stop().await.unwrap();
    until(&mut rx, |e| matches!(e, AdapterEvent::TurnEnded { .. })).await;
    let prompts = fake
        .methods()
        .iter()
        .filter(|m| *m == "session/prompt")
        .count();
    assert_eq!(prompts, 1);
    ad.kill().await.unwrap();
}

/// With `steer`, input given during a turn of the agent's own goes into it: acked joined, the
/// text of the agent's own so far is no answer to it, and the turn ends as the input's.
#[tokio::test]
async fn with_steer_input_joins_a_turn_of_the_agents_own() {
    let fake = FakeAgent::default();
    let (_dir, mut ad, mut rx) = started(&fake, steering_agent()).await;
    ad.input(&input("daemon quiet")).await.unwrap();
    until(&mut rx, |e| matches!(e, AdapterEvent::TurnEnded { .. })).await;
    until(&mut rx, |e| {
        matches!(e, AdapterEvent::Event(e) if matches!(&e.kind,
            EventKind::AgentDelta { text, .. } if text == "The daemon finished."))
    })
    .await;
    assert!(ad.runs_own_turn() && ad.own_turn_takes_input());
    let i = input("hello");
    ad.input(&i).await.unwrap();
    let seen = until(&mut rx, |e| matches!(e, AdapterEvent::TurnEnded { .. })).await;
    assert!(seen.contains(&AdapterEvent::InputAccepted {
        event_id: i.event_id,
        joined: true
    }));
    assert!(kinds(&seen).iter().any(|k| matches!(
        k,
        EventKind::AgentMessage { text, r#final: false, in_reply_to: None, .. }
            if text == "The daemon finished."
    )));
    assert_eq!(
        replies(&seen),
        vec![("Hi there".to_string(), Some(i.event_id))]
    );
    assert!(!seen.contains(&AdapterEvent::OwnTurnEnded));
    ad.kill().await.unwrap();
}

/// SPEC §7.2, §8.2: an agent may wait in `session/load` for its MCP servers (Antigravity CLI
/// preloads them, with a deadline), and their hello needs the agent's process: the adapter tells
/// it as soon as the process runs, not when the start returns.
#[tokio::test]
async fn the_agents_process_is_told_before_the_session_is_set_up() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeAgent {
        pid: Some(4242),
        ..Default::default()
    };
    let mut s = spec(dir.path(), agent(AcpModes::default()));
    s.runtime_session_id = Some("s1".into());
    let (tx, _rx) = mpsc::channel(256);
    let mut ad = adapters(&fake).create(&s, tx);
    let told = fake.told.clone();
    ad.on_spawn(Arc::new(move |pid| told.lock().unwrap().push(pid)));
    ad.resume(&s).await.unwrap();
    assert_eq!(*fake.told_at_load.lock().unwrap(), [vec![4242]]);
    assert_eq!(ad.pid(), Some(4242));
}

/// The texts of the `session/prompt`s the fake agent got, in order.
fn prompts(fake: &FakeAgent) -> Vec<String> {
    fake.got()
        .iter()
        .filter(|v| v["method"] == "session/prompt")
        .map(|v| {
            v["params"]["prompt"][0]["text"]
                .as_str()
                .unwrap()
                .to_string()
        })
        .collect()
}

/// SPEC §7.1.1, §8.2: ACP has no system prompt, so a session's (an agent's role in a room) goes
/// in front of the first prompt of a session `session/new` made, and that session's id is
/// reported only once the prompt is sent: a start before any prompt leaves no session to
/// continue without the role. The next prompt goes as it is.
#[tokio::test]
async fn the_system_prompt_heads_the_first_prompt_of_a_new_session() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeAgent::default();
    let mut s = spec(dir.path(), agent(AcpModes::default()));
    s.system_prompt = Some("You are the critic.".into());
    let (tx, mut rx) = mpsc::channel(256);
    let mut ad = adapters(&fake).create(&s, tx);
    ad.start(&s).await.unwrap();
    let seen = until(&mut rx, |e| matches!(e, AdapterEvent::PermissionMode(_))).await;
    assert!(!seen
        .iter()
        .any(|e| matches!(e, AdapterEvent::RuntimeSessionId(_))));
    ad.input(&input("hello")).await.unwrap();
    let seen = until(&mut rx, |e| matches!(e, AdapterEvent::TurnEnded { .. })).await;
    assert!(seen.contains(&AdapterEvent::RuntimeSessionId("s1".into())));
    ad.input(&input("again")).await.unwrap();
    let seen = until(&mut rx, |e| matches!(e, AdapterEvent::TurnEnded { .. })).await;
    assert!(!seen
        .iter()
        .any(|e| matches!(e, AdapterEvent::RuntimeSessionId(_))));
    let p = prompts(&fake);
    assert_eq!(p.len(), 2);
    assert!(p[0].starts_with("[hqc system prompt |"), "{}", p[0]);
    assert!(p[0].contains("You are the critic."));
    assert!(p[0].ends_with("\n---\n\nhello"), "{}", p[0]);
    assert_eq!(p[1], "again");
    ad.kill().await.unwrap();
}

/// A session the agent continues has the role in its history already: it is not sent again.
/// One it lost starts anew, and the new session gets it in front of its first prompt.
#[tokio::test]
async fn a_continued_session_gets_no_role_and_a_lost_one_gets_it_again() {
    for lost in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let fake = FakeAgent {
            resume: true,
            lost,
            ..FakeAgent::default()
        };
        let mut s = spec(dir.path(), agent(AcpModes::default()));
        s.system_prompt = Some("You are the critic.".into());
        s.runtime_session_id = Some("s1".into());
        let (tx, mut rx) = mpsc::channel(256);
        let mut ad = adapters(&fake).create(&s, tx);
        ad.resume(&s).await.unwrap();
        until(&mut rx, |e| matches!(e, AdapterEvent::PermissionMode(_))).await;
        ad.input(&input("hello")).await.unwrap();
        until(&mut rx, |e| matches!(e, AdapterEvent::TurnEnded { .. })).await;
        let p = prompts(&fake);
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].starts_with("[hqc system prompt |"), lost, "{}", p[0]);
        assert_eq!(fake.methods().contains(&"session/new".to_string()), lost);
        ad.kill().await.unwrap();
    }
}

/// SPEC §7.1.1: the final message of a turn is its text since the last tool call, so a room's
/// agent that looks around before it passes ends with `NO_REPLY` alone; a refusal is a final
/// message with `refusal`, which the hub takes as the runtime's reply in a room.
#[tokio::test]
async fn the_final_message_is_the_text_after_the_last_tool_call() {
    let fake = FakeAgent::default();
    let (_dir, mut ad, mut rx) = started(&fake, agent(AcpModes::default())).await;
    ad.input(&input("pass")).await.unwrap();
    let seen = until(&mut rx, |e| matches!(e, AdapterEvent::TurnEnded { .. })).await;
    assert_eq!(finals(&seen), vec!["NO_REPLY".to_string()]);
    ad.input(&input("refuse")).await.unwrap();
    let seen = until(&mut rx, |e| matches!(e, AdapterEvent::TurnEnded { .. })).await;
    assert!(kinds(&seen).iter().any(|k| matches!(k,
        EventKind::AgentMessage { r#final: true, refusal: true, text, .. } if text == "I can't help with that.")));
    ad.kill().await.unwrap();
}

/// The answer the fake agent got to its form (`id` 901), once it came.
async fn form_answer(fake: &FakeAgent) -> Value {
    for _ in 0..500 {
        if let Some(v) = fake.got().into_iter().find(|v| v["id"] == 901) {
            return v;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("no answer to the form: {:#?}", fake.got())
}

/// The `clarify.request` among `seen`.
fn clarify(seen: &[AdapterEvent]) -> EventKind {
    kinds(seen)
        .into_iter()
        .find(|k| matches!(k, EventKind::ClarifyRequest { .. }))
        .cloned()
        .expect("no clarify.request")
}

async fn asked_a_question(
    fake: &FakeAgent,
    text: &str,
) -> (
    Box<dyn Adapter>,
    mpsc::Receiver<AdapterEvent>,
    Vec<AdapterEvent>,
) {
    let dir = tempfile::tempdir().unwrap();
    let s = spec(dir.path(), agent(AcpModes::default()));
    let (tx, mut rx) = mpsc::channel(256);
    let mut ad = adapters(fake).create(&s, tx);
    ad.start(&s).await.unwrap();
    until(&mut rx, |e| matches!(e, AdapterEvent::PermissionMode(_))).await;
    ad.input(&input(text)).await.unwrap();
    let seen = until(&mut rx, |e| {
        matches!(e, AdapterEvent::Event(ev) if matches!(ev.kind, EventKind::ClarifyRequest { .. }))
    })
    .await;
    (ad, rx, seen)
}

#[tokio::test]
async fn an_agents_form_becomes_clarify_and_its_answer_goes_back() {
    let fake = FakeAgent::default();
    let (mut ad, mut rx, seen) = asked_a_question(&fake, "question").await;
    let EventKind::ClarifyRequest {
        request_id,
        questions,
        server,
        message,
        url,
        ..
    } = clarify(&seen)
    else {
        unreachable!()
    };
    assert_eq!(server.as_deref(), Some("fake"));
    assert_eq!(message.as_deref(), Some("Before I start"));
    assert_eq!(url, None);
    assert_eq!(questions.len(), 3);
    assert_eq!(questions[0].text, "Which color?");
    assert_eq!(
        questions[0].options.as_deref(),
        Some(&["Red".to_string(), "Blue".to_string()][..])
    );
    assert_eq!(
        questions[0].option_descriptions.as_deref(),
        Some(&["Warm".to_string(), String::new()][..])
    );
    assert_eq!(questions[0].multi, None);
    assert_eq!(questions[1].text, "Which color? \u{2014} Other");
    assert_eq!(questions[1].options, None);
    assert_eq!(
        questions[2].options.as_deref(),
        Some(&["Lid".to_string(), "Base".to_string()][..])
    );
    assert_eq!(questions[2].multi, Some(true));
    assert!(questions[2].required && !questions[0].required);
    let answers = BTreeMap::from([
        ("1".to_string(), ClarifyAnswer::One("Red".into())),
        (
            "3".to_string(),
            ClarifyAnswer::Many(vec!["Lid".into(), "Base".into()]),
        ),
    ]);
    ad.answer_clarify(&request_id, &answers, Some(ClarifyAction::Accept))
        .await
        .unwrap();
    // Each option goes back as its value.
    assert_eq!(
        form_answer(&fake).await["result"],
        json!({"action": "accept", "content": {"color": "red", "parts": ["a", "b"]}})
    );
    let seen = until(&mut rx, |e| matches!(e, AdapterEvent::TurnEnded { .. })).await;
    assert!(kinds(&seen)
        .iter()
        .any(|k| matches!(k, EventKind::AgentMessage { r#final: true, .. })));
    ad.kill().await.unwrap();
}

#[tokio::test]
async fn a_declined_form_is_declined() {
    let fake = FakeAgent::default();
    let (mut ad, mut rx, seen) = asked_a_question(&fake, "question").await;
    let EventKind::ClarifyRequest { request_id, .. } = clarify(&seen) else {
        unreachable!()
    };
    ad.answer_clarify(&request_id, &BTreeMap::new(), Some(ClarifyAction::Decline))
        .await
        .unwrap();
    assert_eq!(
        form_answer(&fake).await["result"],
        json!({"action": "decline"})
    );
    until(&mut rx, |e| matches!(e, AdapterEvent::TurnEnded { .. })).await;
    ad.kill().await.unwrap();
}

#[tokio::test]
async fn stop_closes_an_open_form_and_cancels_it() {
    let fake = FakeAgent::default();
    let (mut ad, mut rx, seen) = asked_a_question(&fake, "question").await;
    let EventKind::ClarifyRequest { request_id, .. } = clarify(&seen) else {
        unreachable!()
    };
    ad.stop().await.unwrap();
    assert_eq!(
        form_answer(&fake).await["result"],
        json!({"action": "cancel"})
    );
    let seen = until(&mut rx, |e| matches!(e, AdapterEvent::TurnEnded { .. })).await;
    assert!(kinds(&seen).iter().any(|k| matches!(k,
        EventKind::ClarifyCancel { request_id: r, reason: CancelReason::Stopped } if *r == request_id)));
    ad.kill().await.unwrap();
}

#[tokio::test]
async fn a_turn_that_ends_with_a_form_open_cancels_it() {
    let fake = FakeAgent::default();
    let (mut ad, mut rx, seen) = asked_a_question(&fake, "question-gone").await;
    let EventKind::ClarifyRequest { request_id, .. } = clarify(&seen) else {
        unreachable!()
    };
    let seen = until(&mut rx, |e| matches!(e, AdapterEvent::TurnEnded { .. })).await;
    assert!(kinds(&seen).iter().any(|k| matches!(k,
        EventKind::ClarifyCancel { request_id: r, .. } if *r == request_id)));
    assert_eq!(
        form_answer(&fake).await["result"],
        json!({"action": "cancel"})
    );
    // A late answer goes nowhere.
    ad.answer_clarify(&request_id, &BTreeMap::new(), Some(ClarifyAction::Accept))
        .await
        .unwrap();
    assert_eq!(fake.got().iter().filter(|v| v["id"] == 901).count(), 1);
    ad.kill().await.unwrap();
}

#[tokio::test]
async fn a_form_the_card_cannot_ask_is_cancelled_with_a_line() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeAgent::default();
    let s = spec(dir.path(), agent(AcpModes::default()));
    let (tx, mut rx) = mpsc::channel(256);
    let mut ad = adapters(&fake).create(&s, tx);
    ad.start(&s).await.unwrap();
    until(&mut rx, |e| matches!(e, AdapterEvent::PermissionMode(_))).await;
    ad.input(&input("question-odd")).await.unwrap();
    let seen = until(&mut rx, |e| {
        matches!(e, AdapterEvent::Event(ev) if matches!(&ev.kind, EventKind::System { code, .. } if code == ELICITATION_UNSUPPORTED))
    })
    .await;
    assert!(!kinds(&seen)
        .iter()
        .any(|k| matches!(k, EventKind::ClarifyRequest { .. })));
    assert_eq!(
        form_answer(&fake).await["result"],
        json!({"action": "cancel"})
    );
    until(&mut rx, |e| matches!(e, AdapterEvent::TurnEnded { .. })).await;
    ad.kill().await.unwrap();
}
