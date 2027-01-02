//! A stand-in for `claude` in tests: plays a captured stream-json stdout over in-memory
//! pipes. It waits for the first stdin line (the prompt) before playing, and after each
//! `control_request` waits for one more stdin line (the answer), like the real CLI. After
//! the script it stays "running" until signalled (a signal it [`ScriptedClaude::ignoring`]
//! is recorded and survived). Every stdin line, command and signal is recorded; a
//! `control_request` `initialize` is no prompt or answer, like the real CLI's handshake, and is
//! recorded apart ([`ScriptedClaude::initialize`]). It answers no `interrupt` unless
//! [`ScriptedClaude::answering_interrupts`], no `cancel_async_message` unless
//! [`ScriptedClaude::answering_cancels`], no `mcp_reconnect` unless
//! [`ScriptedClaude::answering_mcp_reconnects`], and exits at the end of its stdin only if
//! [`ScriptedClaude::exiting_on_eof`].

use std::io;
use std::sync::{Arc, Mutex};

use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::watch;

use super::process::{CommandSpec, ExitInfo, Sig, Spawned, Spawner};

#[derive(Default)]
struct State {
    stdin: Vec<Value>,
    /// Each `initialize` request with the number of [`State::stdin`] lines before it.
    initialize: Vec<(usize, Value)>,
    commands: Vec<CommandSpec>,
    signals: Vec<Sig>,
}

/// What the scripted CLI answers on its own: an `interrupt` (`interrupts`), a
/// `cancel_async_message` with `cancelled` set to the value (`cancels`), an `mcp_reconnect`
/// (`mcp_reconnects`).
#[derive(Clone, Copy, Default)]
struct Answers {
    interrupts: bool,
    cancels: Option<bool>,
    mcp_reconnects: bool,
}

/// Reads stdin up to the next line that is not an `initialize` request and records what it
/// read, answering a control request on `out` as `answer` says; `None`
/// at EOF.
async fn next_line(
    rd: &mut BufReader<tokio::io::DuplexStream>,
    out: &mut tokio::io::DuplexStream,
    answer: Answers,
    state: &Mutex<State>,
) -> Option<()> {
    loop {
        let mut line = String::new();
        if rd.read_line(&mut line).await.ok()? == 0 {
            return None;
        }
        let Ok(v) = serde_json::from_str::<Value>(&line) else {
            return Some(());
        };
        {
            let mut s = state.lock().unwrap_or_else(|e| e.into_inner());
            if v["type"] == "control_request" && v["request"]["subtype"] == "initialize" {
                let before = s.stdin.len();
                s.initialize.push((before, v));
                continue;
            }
            s.stdin.push(v.clone());
        }
        if v["type"] == "control_request" {
            let reply = match (v["request"]["subtype"].as_str(), answer.cancels) {
                (Some("interrupt"), _) if answer.interrupts => Some(serde_json::json!({
                    "type": "control_response",
                    "response": {"subtype": "success", "request_id": v["request_id"]},
                })),
                (Some("cancel_async_message"), Some(cancelled)) => Some(serde_json::json!({
                    "type": "control_response",
                    "response": {"subtype": "success", "request_id": v["request_id"],
                        "response": {"cancelled": cancelled}},
                })),
                (Some("mcp_reconnect"), _) if answer.mcp_reconnects => {
                    let server = v["request"]["serverName"].as_str().unwrap_or("");
                    let mut response = serde_json::json!(
                        {"subtype": "success", "request_id": v["request_id"]});
                    if server == "nope" {
                        response["subtype"] = "error".into();
                        response["error"] = format!("Server not found: {server}").into();
                    }
                    Some(serde_json::json!({"type": "control_response", "response": response}))
                }
                _ => None,
            };
            if let Some(reply) = reply {
                out.write_all(format!("{reply}\n").as_bytes()).await.ok()?;
            }
        }
        return Some(());
    }
}

#[derive(Clone)]
pub struct ScriptedClaude {
    script: Arc<Vec<String>>,
    state: Arc<Mutex<State>>,
    /// Signals the process survives, like a CLI stuck in a tool call that ignores SIGINT.
    ignored: Arc<Vec<Sig>>,
    /// Answers each `interrupt` with a `control_response`, as the real CLI does, and each
    /// `cancel_async_message` as [`ScriptedClaude::answering_cancels`] says.
    answers: Answers,
    /// At the end of its stdin: these lines, then exit with status 0, as the real CLI does
    /// when it is idle (`None`: it stays until signalled).
    exits_on_eof: Option<Arc<Vec<String>>>,
}

impl ScriptedClaude {
    /// `stream`: stream-json stdout, one JSON object per line.
    pub fn new(stream: &str) -> Self {
        Self {
            script: Arc::new(
                stream
                    .lines()
                    .filter(|l| !l.trim().is_empty())
                    .map(str::to_owned)
                    .collect(),
            ),
            state: Arc::default(),
            ignored: Arc::default(),
            answers: Answers::default(),
            exits_on_eof: None,
        }
    }

    /// The same, answering each `interrupt`.
    pub fn answering_interrupts(mut self) -> Self {
        self.answers.interrupts = true;
        self
    }

    /// The same, answering each `cancel_async_message` with `cancelled`.
    pub fn answering_cancels(mut self, cancelled: bool) -> Self {
        self.answers.cancels = Some(cancelled);
        self
    }

    /// The same, answering each `mcp_reconnect`: `success`, and for the server `nope` the
    /// error of the real CLI for a server it does not have.
    pub fn answering_mcp_reconnects(mut self) -> Self {
        self.answers.mcp_reconnects = true;
        self
    }

    /// The same, writing `trailer` (stream-json lines) and exiting with status 0 when its
    /// stdin is closed.
    pub fn exiting_on_eof(mut self, trailer: &str) -> Self {
        self.exits_on_eof = Some(Arc::new(
            trailer
                .lines()
                .filter(|l| !l.trim().is_empty())
                .map(str::to_owned)
                .collect(),
        ));
        self
    }

    /// The same, surviving `signals`.
    pub fn ignoring(mut self, signals: &[Sig]) -> Self {
        self.ignored = Arc::new(signals.to_vec());
        self
    }

    pub fn stdin(&self) -> Vec<Value> {
        self.lock().stdin.clone()
    }

    /// The `initialize` requests read, each with the number of [`ScriptedClaude::stdin`] lines
    /// read before it.
    pub fn initialize(&self) -> Vec<(usize, Value)> {
        self.lock().initialize.clone()
    }

    pub fn commands(&self) -> Vec<CommandSpec> {
        self.lock().commands.clone()
    }

    pub fn signals(&self) -> Vec<Sig> {
        self.lock().signals.clone()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl Spawner for ScriptedClaude {
    fn spawn(&self, cmd: &CommandSpec) -> io::Result<Spawned> {
        self.lock().commands.push(cmd.clone());
        let (stdin, script_in) = tokio::io::duplex(1 << 20);
        let (mut script_out, stdout) = tokio::io::duplex(1 << 20);
        let (sig_tx, sig_rx) = watch::channel::<Option<Sig>>(None);
        let script = self.script.clone();
        let state = self.state.clone();
        let mut stop = sig_rx.clone();
        let (eof_tx, eof_rx) = watch::channel(false);
        let answer = self.answers;
        let trailer = self.exits_on_eof.clone();
        tokio::spawn(async move {
            let mut rd = BufReader::new(script_in);
            let play = async {
                next_line(&mut rd, &mut script_out, answer, &state).await?;
                for out in script.iter() {
                    script_out.write_all(out.as_bytes()).await.ok()?;
                    script_out.write_all(b"\n").await.ok()?;
                    if out.contains("\"control_request\"") {
                        next_line(&mut rd, &mut script_out, answer, &state).await?;
                    }
                }
                // Idle: keep recording stdin (e.g. an interrupt) until EOF.
                while next_line(&mut rd, &mut script_out, answer, &state)
                    .await
                    .is_some()
                {}
                None::<()>
            };
            tokio::select! {
                _ = play => {}
                _ = stop.wait_for(Option::is_some) => return,
            }
            // The end of stdin: a CLI that exits on it says its last words first.
            if let Some(trailer) = trailer {
                for line in trailer.iter() {
                    if script_out
                        .write_all(format!("{line}\n").as_bytes())
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                let _ = eof_tx.send(true);
            }
            // Dropping `script_out` closes stdout.
        });
        let state = self.state.clone();
        let ignored = self.ignored.clone();
        let signal = Box::new(move |s: Sig| {
            state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .signals
                .push(s);
            if !ignored.contains(&s) {
                let _ = sig_tx.send(Some(s));
            }
            Ok(())
        });
        let mut rx = sig_rx;
        let mut eof = eof_rx;
        let exit = Box::pin(async move {
            let s = tokio::select! {
                s = rx.wait_for(Option::is_some) => s.map(|s| *s).unwrap_or(Some(Sig::Kill)),
                Ok(_) = eof.wait_for(|e| *e) => {
                    return Ok(ExitInfo { code: Some(0), signal: None });
                }
            };
            Ok(ExitInfo {
                code: None,
                signal: Some(match s {
                    Some(Sig::Interrupt) => 2,
                    Some(Sig::Terminate) => 15,
                    _ => 9,
                }),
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
