//! Hub -> worker delivery of input (SPEC §5.2).
//!
//! `user.message` / `peer.message` are stored with `delivery: pending`. While the session's
//! worker is connected, the hub sends `session.start` (once per connection; `mode: new` the
//! very first time for the session, `resume` after that), and after its `ack` the answers the
//! worker has not acknowledged, then every pending input as `session.input` in `seq` order.
//! The worker's `ack {event_id}`
//! makes the input `delivered`. A retryable `error` on start is retried; after
//! `max_start_failures` in a row the pending input becomes `failed`, a `system` event is
//! written and the session shows `error` until `POST /retry`.

use std::sync::Arc;

use hqc_proto::{
    client_frame::ServerFrame,
    event::PeerMode,
    frame::{
        error_code, is_slash_command, HubFrame, InputApproval, PeerHeader, PermissionMode, Runtime,
        SessionInput, SessionStart, StartMode, WireError,
    },
    skills::SkillKind,
};
use serde_json::Value;
use uuid::Uuid;

use crate::{
    app::{AppState, Notice},
    auth::{hash_secret, new_secret},
    db::{self, EventRow, SessionRow},
    events, requests,
    worker_ws::{ConnState, Reply, StartState, WorkerConn},
};

/// Move the session's delivery forward on its worker's live connection, if any.
/// `force_start` sends `session.start` even without pending input (new session).
pub async fn kick(app: &AppState, session_id: Uuid, force_start: bool) {
    if let Err(e) = kick_inner(app, session_id, force_start, false).await {
        tracing::error!(%session_id, error = %e, "delivery failed");
    }
}

/// [`kick`] with `force_start`, for a start nothing waits on (a side question, SPEC 0.232; a
/// prepared session, §6): the `session.start` it sends carries `no_wait`, so a worker with no
/// free slot does not queue the session.
pub async fn kick_no_wait(app: &AppState, session_id: Uuid) {
    if let Err(e) = kick_inner(app, session_id, true, true).await {
        tracing::error!(%session_id, error = %e, "delivery failed");
    }
}

/// A `session.start` the worker took without starting the agent (`no_wait` with no free slot:
/// it reports no process) is forgotten, so that the next [`kick`] with `force_start` starts it.
pub async fn forget_untaken_start(app: &AppState, session_id: Uuid) -> anyhow::Result<()> {
    let Some(conn) = db::session(&app.db, session_id)
        .await?
        .and_then(|s| s.worker_id)
        .and_then(|w| app.workers.get(w))
    else {
        return Ok(());
    };
    let mut guard = conn.st.lock().await;
    let Some(sc) = guard.sessions.get_mut(&session_id) else {
        return Ok(());
    };
    // Read under the lock: the `session.state` of a process comes before the `ack` of its start.
    let stopped = db::session(&app.db, session_id)
        .await?
        .is_some_and(|s| s.process_state == "stopped");
    if sc.start == StartState::Started && stopped {
        sc.start = StartState::NotStarted;
    }
    Ok(())
}

async fn kick_inner(
    app: &AppState,
    session_id: Uuid,
    force_start: bool,
    no_wait: bool,
) -> anyhow::Result<()> {
    let Some(s) = db::session(&app.db, session_id).await? else {
        return Ok(());
    };
    // The service session has no agent to start (SPEC §10.2).
    if s.archived || s.system || s.locked_by == "vscode" {
        return Ok(());
    }
    if s.paused_at.is_some() {
        // A paused session gets no start and no input until it is resumed (§17.3). A turn that
        // still runs gets the answers its worker has not acknowledged: after a reconnect only
        // the `ack` of a start would send them.
        if let Some(w) = s.worker_id.filter(|_| s.turn_open) {
            for p in db::undelivered_results(&app.db, w).await? {
                if p.session_id == session_id {
                    requests::deliver_result(app, &p).await;
                }
            }
        }
        return Ok(());
    }
    // The row is the new worker's as soon as the switch of a move commits, and the move starts the
    // agent there once it is done with the old one; it looks for the answer only from then on. What
    // this delivery would have sent goes with that start.
    if crate::transfers::switching(app, session_id) {
        return Ok(());
    }
    let Some(conn) = s.worker_id.and_then(|w| app.workers.get(w)) else {
        return Ok(());
    };
    let mut guard = conn.st.lock().await;
    let ConnState { replies, sessions } = &mut *guard;
    let sc = sessions.entry(session_id).or_default();
    let mut pending = db::pending_inputs(&app.db, session_id).await?;
    match sc.start {
        StartState::NotStarted => {
            if force_start || !pending.is_empty() {
                // A folder the worker reported gone: the start fails on the hub, with why
                // (SPEC 0.282), instead of the worker's refusal.
                if let Some(ws) = match s.workspace_id {
                    Some(id) => db::workspace(&app.db, id).await?.filter(|w| w.missing),
                    None => None,
                } {
                    drop(guard);
                    let why = crate::rules::missing_message(app, &ws).await?;
                    tracing::info!(%session_id, workspace_id = %ws.id, "start refused: the folder is missing");
                    // Boxed: failing an input can kick another session (a room, an ask).
                    Box::pin(fail_pending(app, session_id, &why)).await?;
                    app.session_changed(session_id);
                    return Ok(());
                }
                let mut frame = build_start(app, &s).await?;
                frame.no_wait = no_wait;
                let id = conn.send(HubFrame::SessionStart(frame));
                sc.start = StartState::Starting;
                replies.insert(id, Reply::Start { session_id });
            }
        }
        StartState::Starting => {}
        StartState::Started => {
            // The note of a move to another worker goes first, then the note of a resume, ahead of
            // the inputs typed during the pause or the move (SPEC §17.3).
            pending.sort_by_key(|p| {
                (
                    p.payload.get("moved").is_none(),
                    p.payload.get("resume") != Some(&Value::Bool(true)),
                )
            });
            // Requests whose input was taken back because their approver's worker cannot take
            // them: handed to the owner once the connection's lock is let go.
            let mut unavailable = Vec::new();
            for p in pending {
                if sc.inflight.contains(&p.event_id) || sc.withdrawing.contains(&p.event_id) {
                    continue;
                }
                // The hub's request to an approver (SPEC 0.300) goes only while its worker takes
                // it, and while its request is open and this session's, unless it was handed to
                // the worker before (below).
                if let Some((asker, request_id)) = approval_of(&p.payload) {
                    let fate = approval_fate(app, &s, conn.worker_id, asker, &request_id).await?;
                    if fate != Fate::Go {
                        // Rolled: a worker that does not take it is another binary, a process that
                        // holds nothing, so it is taken back even if it was handed. Stale: taken
                        // back if no worker got it yet; one handed before may be held by the
                        // worker, and the hub alone never takes back what a worker may hold (SPEC
                        // 0.219), so it goes again and the approver learns from `hqc_decide` that
                        // it is closed.
                        let rolled = fate == Fate::Rolled;
                        let withdrawn =
                            db::mark_input_withdrawn(&app.db, p.event_id, !rolled).await?;
                        if let Some(row) = &withdrawn {
                            notify_delivery(app, row);
                            app.session_changed(session_id);
                        }
                        if rolled {
                            // Its request, while open and this session's, is the owner's now.
                            unavailable.extend(
                                db::request_by_id(&app.db, asker, "approval", &request_id)
                                    .await?
                                    .filter(|r| {
                                        r.closed_at.is_none() && r.approver_id == Some(session_id)
                                    }),
                            );
                            continue;
                        }
                        if withdrawn.is_some() {
                            continue;
                        }
                    }
                }
                // Marked as handed before anything else of it is done, and not sent if it is no
                // longer pending: the owner took it back since `pending_inputs` read it. From
                // here a withdrawal on the hub alone is refused (SPEC 0.219).
                if !db::mark_input_handed(&app.db, p.event_id).await? {
                    continue;
                }
                let mut frame = input_frame(session_id, p.event_id, &p.payload);
                // An input from the agent's room goes with the hub's lines in front of its text
                // instead of a peer header (SPEC §7.1.1); the feed keeps the text as sent.
                if let Some(text) = crate::rooms::input_text(app, &s, &p).await? {
                    frame.text = text;
                    frame.peer = None;
                    frame.human = false;
                }
                // An owner's reaction set to go without a turn goes into the history of a Claude
                // Code agent quietly (SPEC 0.303, 0.306); other runtimes cannot write quietly, so
                // for them it is a message. Another session's reaction (SPEC 0.311) is never
                // queued: it waits in the send buffer.
                frame.quiet = s.runtime == "claude_code"
                    && (is_quiet_reaction(&p.payload) || is_quiet_move_note(&p.payload));
                // The buffer of messages of other sessions goes with the next other input, not over
                // the hub's request to an approver, which no text of theirs may stand in front of,
                // and not over a quiet one, which starts no turn to read them in. Nor over a slash
                // command, which text in front of it would turn into a plain message (no
                // compaction, the whole context written to the cache): the buffer waits for the
                // next input. Nor over the note of a move, which goes first.
                if frame.approval.is_none()
                    && !frame.quiet
                    && p.payload.get("moved").is_none()
                    && !is_slash_command(&frame.text)
                {
                    let prefix = crate::peers::take_prefix(app, session_id, p.event_id).await?;
                    // Messages of other sessions in front of the owner's text: the line is no
                    // longer what the owner typed.
                    if !prefix.is_empty() {
                        frame.human = false;
                    }
                    frame.peer_prefix = prefix;
                }
                // A fork's agent learns it is a copy with its first input (SPEC §6), unless it is
                // a slash command, which text in front of it would turn into a plain message; the
                // feed keeps the text as typed.
                if !is_slash_command(&frame.text) {
                    if let Some(note) = crate::fork::note(app, &s, p.seq).await? {
                        frame.text = format!("{note}\n\n{}", frame.text);
                    }
                }
                // The hub's notes that the user stopped a live card (SPEC 0.313) go in front of the
                // agent's next input, not as inputs of their own, so ■ starts no agent and no turn;
                // the feed keeps the text as typed. Not in front of the hub's request to an
                // approver, a message of another session or a slash command. Like a fork's note it
                // leaves an owner's line human (`session.input.human`, SPEC 0.219).
                if frame.approval.is_none()
                    && frame.peer.is_none()
                    && !is_slash_command(&frame.text)
                {
                    let first = p.handed_at.is_none();
                    let notes =
                        db::take_card_stop_notes(&app.db, session_id, p.event_id, first).await?;
                    if !notes.is_empty() {
                        frame.text = format!("{}\n\n{}", notes.join("\n"), frame.text);
                    }
                }
                sc.inflight.insert(p.event_id);
                let id = conn.send(HubFrame::SessionInput(frame));
                replies.insert(
                    id,
                    Reply::Input {
                        session_id,
                        event_id: p.event_id,
                    },
                );
            }
            drop(guard);
            for p in unavailable {
                // Boxed: handing over stores an event, which comes back to the delivery.
                Box::pin(requests::hand_over(
                    app,
                    &p,
                    hqc_proto::event::HandoverWhy::Unavailable,
                    None,
                ))
                .await?;
            }
        }
    }
    Ok(())
}

/// The input is a reaction of the owner's that goes without a turn (SPEC 0.303), as the hub set
/// it from the owner's list when it stored the input (SPEC 0.306).
fn is_quiet_reaction(payload: &Value) -> bool {
    payload.pointer("/reaction/quiet") == Some(&Value::Bool(true))
}

/// The input is the note of a move to another worker that does not wake the agent: it goes into
/// the history of a Claude Code agent quietly, without a turn ([`crate::transfers`]).
fn is_quiet_move_note(payload: &Value) -> bool {
    payload.pointer("/moved/wake") == Some(&Value::Bool(false))
}

/// The message is another session's reaction (`peer.message` of mode `reaction`, SPEC 0.311),
/// which waits in the send buffer and is marked so in `peer_prefix`.
pub(crate) fn is_peer_reaction(payload: &Value) -> bool {
    payload.get("mode").and_then(Value::as_str) == Some("reaction")
}

/// What becomes of the hub's request to an approver that is about to be handed to its worker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fate {
    /// It goes.
    Go,
    /// Its request is closed, or with the owner or another session: not asked any more, unless
    /// it was handed to the worker before, which may hold it.
    Stale,
    /// The worker was rolled back to one that does not take it, whatever became of its request:
    /// an old worker would give it as a message of another session to be done as the owner asks.
    Rolled,
}

/// The session and request of an input that is the hub's request to an approver
/// (`payload.approval`).
fn approval_of(payload: &Value) -> Option<(Uuid, String)> {
    let a = payload.get("approval")?;
    Some((
        a.get("session_id")?.as_str()?.parse().ok()?,
        a.get("request_id")?.as_str()?.to_string(),
    ))
}

async fn approval_fate(
    app: &AppState,
    approver: &SessionRow,
    worker_id: Uuid,
    asker: Uuid,
    request_id: &str,
) -> anyhow::Result<Fate> {
    // Asked first, whatever became of the request: such a worker would read the input as a
    // message of another session to be done as the owner asks.
    // Since SPEC 0.336 also its approver's tools alone: a worker that reconnected as an older
    // binary would run the request with all of them.
    let takes = db::worker(&app.db, worker_id)
        .await?
        .is_some_and(|w| w.capabilities["approver"] == true && w.capabilities["decider"] == true);
    if !takes {
        return Ok(Fate::Rolled);
    }
    let open = db::request_by_id(&app.db, asker, "approval", request_id)
        .await?
        .is_some_and(|p| p.closed_at.is_none() && p.approver_id == Some(approver.id));
    Ok(if open { Fate::Go } else { Fate::Stale })
}

/// The input without `peer_prefix`; `approval` for the hub's request to an approver (SPEC 0.300);
/// `peer` for a `peer.message` (SPEC §7.1); `schedule_id` of a run of a schedule and `trigger_id`
/// of a message of the session's trigger (§16, §17.2); `human` only for what the owner typed in
/// the input route (`payload.human`, SPEC 0.219) and no message of another session or run of the
/// hub's. The hub's own notes, which are `user.message`
/// too, have no such mark; the caller takes it off an input with text of a room or of other
/// sessions put in front of it or in its place. Notes of hqc's own stand in front of a human
/// input and leave its mark: a fork's first-input note and (SPEC 0.313) the hub's notes that the
/// user stopped a live card, both put in front by the caller, and the worker's note of the
/// background tasks a move stopped.
fn input_frame(session_id: Uuid, event_id: Uuid, payload: &Value) -> SessionInput {
    let peer = match (
        payload.get("from").and_then(Value::as_str),
        payload.get("mode"),
    ) {
        (Some(from), Some(mode)) => Some(PeerHeader {
            from: from.to_string(),
            mode: serde_json::from_value(mode.clone()).unwrap_or(PeerMode::Unknown),
            request_id: payload
                .get("request_id")
                .and_then(Value::as_str)
                .map(str::to_string),
        }),
        _ => None,
    };
    let id = |k: &str| {
        payload
            .get(k)
            .and_then(|v| serde_json::from_value(v.clone()).ok())
    };
    let mut frame = SessionInput {
        session_id,
        event_id,
        text: payload
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        artifact_ids: payload
            .get("artifact_ids")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default(),
        peer_prefix: Vec::new(),
        schedule_id: id("schedule_id"),
        trigger_id: id("trigger_id"),
        human: false,
        approval: payload
            .get("approval")
            .and_then(|a| a.get("request_id"))
            .and_then(Value::as_str)
            .map(|r| InputApproval {
                request_id: r.to_string(),
            }),
        quiet: false,
        moved: payload.get("moved").is_some(),
        answers_question: false,
        after_turn: payload.get("after_turn") == Some(&Value::Bool(true)),
        peer,
    };
    frame.human = payload.get("human") == Some(&Value::Bool(true))
        && frame.peer.is_none()
        && !frame.is_hub_run();
    frame.answers_question = frame.human && payload.get("reaction").is_none();
    frame
}

async fn build_start(app: &AppState, s: &SessionRow) -> anyhow::Result<SessionStart> {
    let mut start = start_settings(app, s).await?;
    // A fresh token per start: the agent's process and the worker's scripts of this session
    // (SPEC 0.321) hold the latest one; the previous one is accepted until the next start.
    start.session_token = new_secret("hqcs_");
    db::set_session_token_hash(&app.db, s.id, &hash_secret(&start.session_token)).await?;
    start.mode = if db::mark_start_sent(&app.db, s.id).await? {
        StartMode::Resume
    } else {
        StartMode::New
    };
    Ok(start)
}

/// What the next `session.start` of `s` says, but for its mode and its token ([`build_start`]);
/// read only.
pub(crate) async fn start_settings(app: &AppState, s: &SessionRow) -> anyhow::Result<SessionStart> {
    let ws = match s.workspace_id {
        Some(id) => db::workspace(&app.db, id).await?,
        None => None,
    };
    // The folder's hqc rules (T48); later changes go as `workspace.rules`.
    let allow_rules = match &ws {
        Some(w) => db::workspace_rule_texts(&app.db, w.id).await?,
        None => vec![],
    };
    let hub_skills_go = s.runtime == "claude_code";
    let files = app.config.artifacts.file_limits();
    Ok(SessionStart {
        session_id: s.id,
        mode: StartMode::New,
        runtime: serde_json::from_value(Value::String(s.runtime.clone()))
            .unwrap_or(Runtime::ClaudeCode),
        acp_agent: s.acp_agent.clone(),
        model: s.model.clone(),
        agent_config: serde_json::from_value(s.agent_config.clone()).unwrap_or_default(),
        workspace_path: ws.as_ref().map(|w| w.path.clone()),
        cwd: s.cwd.clone(),
        runtime_session_id: s.runtime_session_id.clone(),
        system_prompt: s.system_prompt.clone(),
        disallowed_tools: serde_json::from_value(s.disallowed_tools.clone()).unwrap_or_default(),
        // For workers before SPEC 0.337, which require both (§5.1).
        legacy_restricted: false,
        auto_approve: s.auto_approve,
        session_token: String::new(),
        legacy_owner_is_worker_owner: true,
        ask_timeout_s: app.config.timing.ask_timeout_s,
        max_artifact_bytes: Some(files.max_artifact_bytes),
        max_input_bytes: Some(files.max_input_bytes),
        publish_max_files: Some(files.publish_max_files as u64),
        publish_max_unpacked_bytes: Some(files.publish_max_unpacked_bytes),
        permission_mode: s.permission_mode.as_deref().and_then(PermissionMode::parse),
        allow_rules,
        // Every start sends it; the worker forks only while the session has no transcript.
        fork: db::session_fork(&app.db, s.id)
            .await?
            .and_then(|v| serde_json::from_value(v).ok()),
        has_history: db::session_has_history(&app.db, s.id).await?,
        // Its description; the worker adds the key its worker.toml has for it (SPEC §14).
        provider: match s.provider_id {
            Some(id) => db::provider(&app.db, id).await?.map(|p| p.spec()),
            None => None,
        },
        // The worker runs it only if its worker.toml has `browser = true` (SPEC 0.148).
        browser: s.browser,
        no_wait: false,
        // SPEC 0.235: the names only; the worker takes them where its environment has `hub_mcp`.
        mcp_servers: if !matches!(s.runtime.as_str(), "claude_code" | "acp" | "codex") {
            vec![]
        } else {
            crate::mcp_servers::names_for(&app.db, s.owner_id, s.project_id).await?
        },
        // SPEC 0.245: names and hashes; the worker takes them where its environment has
        // `hub_skills`. Agents (SPEC 0.315) go on the same terms.
        skills: if hub_skills_go {
            crate::skills::refs_for(&app.db, s.owner_id, s.project_id, SkillKind::Skill).await?
        } else {
            vec![]
        },
        agents: if hub_skills_go {
            crate::skills::refs_for(&app.db, s.owner_id, s.project_id, SkillKind::Agent).await?
        } else {
            vec![]
        },
        approver: s.approver_id.is_some(),
        // SPEC 0.336: an approver runs with the decider's tools alone.
        decider: db::is_approver(&app.db, s.id).await?,
        // SPEC 0.311: while the owner lets agents react; later changes go as
        // `session.agent_reactions`.
        agent_reactions: crate::agent_reactions::for_start(app, s).await?,
        // SPEC 0.314: the worker lists `hqc_api` for it; the hub decides each call itself.
        agent_api: crate::agent_api::offered(app, s).is_ok(),
        // SPEC 0.354: the worker lists `hqc_trigger_memory` for it.
        trigger: crate::triggers::armed(&app.db, s.id).await?,
        // SPEC 0.329: the owner's setting, taken by a Claude Code agent as it starts.
        task_tools: db::user_by_id(&app.db, s.owner_id)
            .await?
            .is_some_and(|u| u.task_tools),
    })
}

pub async fn on_start_ok(
    app: &AppState,
    conn: &Arc<WorkerConn>,
    session_id: Uuid,
) -> anyhow::Result<()> {
    {
        let mut st = conn.st.lock().await;
        st.sessions.entry(session_id).or_default().start = StartState::Started;
    }
    db::reset_start_failures(&app.db, session_id).await?;
    crate::transfers::started(app, conn.worker_id, session_id);
    // Answers the worker has not acknowledged go first, then pending input (SPEC §5.2).
    for p in db::undelivered_results(&app.db, conn.worker_id).await? {
        if p.session_id == session_id {
            requests::deliver_result(app, &p).await;
        }
    }
    kick(app, session_id, false).await;
    app.session_changed(session_id);
    Ok(())
}

pub async fn on_start_failed(
    app: &AppState,
    conn: &Arc<WorkerConn>,
    session_id: Uuid,
    err: &WireError,
) -> anyhow::Result<()> {
    {
        let mut st = conn.st.lock().await;
        let sc = st.sessions.entry(session_id).or_default();
        sc.start = StartState::NotStarted;
        sc.inflight.clear();
    }
    if Box::pin(crate::prepared::start_failed(app, session_id)).await? {
        tracing::warn!(%session_id, code = %err.code, "prepared agent start failed");
        return Ok(());
    }
    let n = db::bump_start_failures(&app.db, session_id).await?;
    tracing::warn!(%session_id, failures = n, code = %err.code, retryable = err.retryable, "agent start failed");
    if !err.retryable || n >= app.config.timing.max_start_failures {
        fail_pending(app, session_id, &err.message).await?;
    } else {
        let app = app.clone();
        let delay = app.config.timing.start_retry_delay;
        tokio::spawn(async move {
            tokio::time::sleep(delay).await;
            kick(&app, session_id, false).await;
        });
    }
    app.session_changed(session_id);
    Ok(())
}

/// `joined`: the runtime took the input into the turn already running (SPEC §17.2). `quiet`:
/// the runtime wrote the input into the agent's history without a turn: it waited when the owner
/// pressed Stop (SPEC 0.231), or the hub sent it `quiet`, an owner's reaction without a turn (SPEC 0.303).
pub async fn on_input_ack(
    app: &AppState,
    conn: &Arc<WorkerConn>,
    session_id: Uuid,
    event_id: Uuid,
    joined: bool,
    quiet: bool,
) -> anyhow::Result<()> {
    {
        let mut st = conn.st.lock().await;
        if let Some(sc) = st.sessions.get_mut(&session_id) {
            sc.inflight.remove(&event_id);
        }
    }
    if let Some(row) = db::mark_delivered(&app.db, event_id, joined, quiet).await? {
        notify_delivery(app, &row);
        // The send buffer it carried reached the agent (SPEC §7.1).
        crate::peers::delivered(app, event_id).await?;
        // A delivered input starts its turn (SPEC §17.2), unless it went into the turn
        // already running (`joined`, kept on the message). The ack bypasses the worker's
        // outbox and may come after the turn's own events (SPEC §5.2): a turn that already
        // has its final answer stays closed, and a joined input's ack after that answer must
        // not open it again. A person's message, a room's input (which the worker gets
        // without a peer header, §7.1.1) and a `send` or an `hqc_ask` of another session join
        // (§17.2, SPEC 0.302): a `joined` on another input (a run of a schedule) is the worker's
        // mistake, it is not kept, and its turn opens. The ask that joined is marked: its reply is the
        // target's first `hqc_send` to the asker ([`crate::peers::question_joined`]).
        let kept = is_joined(&row);
        if joined && !kept {
            tracing::warn!(%session_id, %event_id, kind = %row.kind, "a worker joined an input that cannot join a turn; its turn opens");
        }
        if kept {
            crate::peers::question_joined(app, &row).await?;
        }
        // A quiet input has no turn at all: an `hqc_ask` it carried gets no answer, and fails
        // with its own words (SPEC §7.1); a room's input goes on as for one that joined (SPEC
        // §7.1.1).
        if quiet {
            if let Some(s) = db::session(&app.db, session_id).await? {
                crate::peers::quiet_stopped(app, &s, event_id).await?;
            }
        }
        if quiet || kept || db::turn_answered(&app.db, session_id, event_id).await? {
            // No turn opens: a room's input acked after its turn already ended goes on from
            // that turn's end (SPEC §7.1.1).
            crate::rooms::acked(app, session_id, &row).await?;
        } else {
            db::set_turn(&app.db, session_id, true, false).await?;
        }
    }
    db::reset_start_failures(&app.db, session_id).await?;
    app.session_changed(session_id);
    Ok(())
}

pub async fn on_input_failed(
    app: &AppState,
    conn: &Arc<WorkerConn>,
    session_id: Uuid,
    event_id: Uuid,
    err: &WireError,
) -> anyhow::Result<()> {
    if err.retryable || err.code == error_code::AGENT_START_FAILED {
        return on_start_failed(app, conn, session_id, err).await;
    }
    {
        let mut st = conn.st.lock().await;
        if let Some(sc) = st.sessions.get_mut(&session_id) {
            sc.inflight.remove(&event_id);
        }
    }
    if let Some(row) = db::mark_input_failed(&app.db, event_id).await? {
        notify_delivery(app, &row);
        if let Some(s) = db::session(&app.db, session_id).await? {
            events::system(
                app,
                &s,
                "input_rejected",
                &format!("Input was not delivered: {}", err.message),
            )
            .await?;
            // An ask it carried is answered at once, not at its timeout.
            crate::peers::input_failed(app, &s, &row, &err.message).await?;
            // The hub's request to an approver the worker refused (SPEC 0.336: a runtime that
            // cannot run with the decider's tools): the owner's now, not in 5 minutes.
            if let Some((asker, request_id)) = approval_of(&row.payload) {
                if let Some(p) = db::request_by_id(&app.db, asker, "approval", &request_id)
                    .await?
                    .filter(|r| r.closed_at.is_none() && r.approver_id == Some(session_id))
                {
                    Box::pin(requests::hand_over(
                        app,
                        &p,
                        hqc_proto::event::HandoverWhy::Unavailable,
                        None,
                    ))
                    .await?;
                }
            }
            // An input from a room: the room says so (SPEC §7.1.1).
            crate::rooms::input_failed(app, &s, &row, &err.message).await?;
        }
    }
    app.session_changed(session_id);
    Ok(())
}

/// All pending input of the session becomes `failed` (SPEC §5.2).
async fn fail_pending(app: &AppState, session_id: Uuid, reason: &str) -> anyhow::Result<()> {
    let rows = db::move_inputs(&app.db, session_id, "pending", "failed").await?;
    for row in &rows {
        notify_delivery(app, row);
    }
    crate::transfers::start_failed(app, session_id, reason);
    if let Some(s) = db::session(&app.db, session_id).await? {
        events::system(
            app,
            &s,
            "agent_start_failed",
            &format!("The agent did not start, input was not delivered: {reason}"),
        )
        .await?;
        // Each input from a room: the room says so (SPEC §7.1.1).
        // An ask an input carried is answered at once, not at its timeout.
        for row in &rows {
            crate::peers::input_failed(app, &s, row, reason).await?;
            crate::rooms::input_failed(app, &s, row, reason).await?;
        }
    }
    Ok(())
}

/// `POST /retry`: reset the counter, failed input back to pending, try again (SPEC §5.2).
pub async fn retry(app: &AppState, session_id: Uuid) -> anyhow::Result<usize> {
    sqlx::query(
        "UPDATE sessions SET start_failures = 0, last_turn_error = false, updated_at = now() WHERE id = $1",
    )
    .bind(session_id)
    .execute(&app.db)
    .await?;
    let rows = db::move_inputs(&app.db, session_id, "failed", "pending").await?;
    for row in &rows {
        notify_delivery(app, row);
    }
    kick(app, session_id, false).await;
    app.session_changed(session_id);
    Ok(rows.len())
}

pub fn notify_delivery(app: &AppState, row: &EventRow) {
    app.notify(Notice::Delivery {
        session_id: row.session_id,
        event_id: row.event_id,
        seq: row.seq,
        delivery: row.delivery.clone().unwrap_or_default(),
        delivered_at: row.delivered_at,
        joined: is_joined(row),
        joined_after: row.payload.get("joined_after").and_then(Value::as_i64),
        quiet: is_quiet(row),
    });
}

/// `payload.joined` of a stored input: [`db::mark_delivered`] sets it (SPEC §17.2).
fn is_joined(row: &EventRow) -> bool {
    row.payload.get("joined") == Some(&Value::Bool(true))
}

/// `payload.quiet` of a stored input: [`db::mark_delivered`] sets it (SPEC 0.231).
fn is_quiet(row: &EventRow) -> bool {
    row.payload.get("quiet") == Some(&Value::Bool(true))
}

/// Client frame for a delivery change (SPEC §6).
pub fn delivery_frame(n: &Notice) -> Option<ServerFrame> {
    match n {
        Notice::Delivery {
            session_id,
            event_id,
            seq,
            delivery,
            delivered_at,
            joined,
            joined_after,
            quiet,
        } => Some(ServerFrame::Delivery {
            session_id: *session_id,
            event_id: *event_id,
            seq: (*seq).max(0) as u64,
            delivery: serde_json::from_value(Value::String(delivery.clone())).ok()?,
            delivered_at: *delivered_at,
            joined: *joined,
            joined_after: *joined_after,
            quiet: *quiet,
        }),
        _ => None,
    }
}
