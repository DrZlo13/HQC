//! `/worker/ws` (SPEC §5): one WebSocket per worker, authenticated by its bearer token.
//!
//! Frames are strict (SPEC §5.2): the first frame must be `hello`; a frame that does not
//! parse gets `error {code: invalid_frame}`. Events inside `event` frames are tolerant and
//! stored as received, except U+0000, which becomes U+FFFD in every incoming frame.

use std::{
    collections::{HashMap, HashSet},
    ops::ControlFlow,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    time::Instant,
};

use axum::{
    extract::{
        ws::{Message, WebSocket},
        State, WebSocketUpgrade,
    },
    http::HeaderMap,
    response::Response,
};
use futures_util::{SinkExt, StreamExt};
use hqc_proto::{
    event::CancelReason,
    frame::{
        error_code, Ack, Envelope, Hello, HubFrame, ProcessState, ResultBody, SlashCommand,
        WireError, WorkerFrame,
    },
    PROTOCOL_VERSION,
};
use serde_json::{json, Value};
use tokio::sync::{mpsc, oneshot, Notify};
use uuid::Uuid;

use crate::{
    app::AppState,
    auth::{bearer, hash_secret},
    db, delivery,
    error::ApiError,
    events, requests,
    security::{ClientIp, MAX_WS_MESSAGE},
};

/// What a hub -> worker request frame was, so its `ack` / `error` can be routed.
#[derive(Debug, Clone)]
pub enum Reply {
    Start {
        session_id: Uuid,
    },
    Input {
        session_id: Uuid,
        event_id: Uuid,
    },
    /// An answer or hub cancellation stored in `pending_requests.result`.
    Result {
        pending_id: Uuid,
    },
    /// `workspace.create` (T45): an `error` to it fails the workspace.
    WorkspaceCreate {
        workspace_id: Uuid,
    },
    /// `session.side_question` (SPEC §17.5): an `error` to it is the question's answer.
    SideQuestion {
        session_id: Uuid,
        event_id: Uuid,
    },
    /// `workspace.rules` (SPEC 0.282): an `ack` says the folder is there, `error`
    /// `workspace_missing` that it is gone.
    Rules {
        workspace_id: Uuid,
    },
    /// The `session.kill` of a move to another worker ([`crate::transfers`]): its `ack` (or
    /// `error`) wakes the move, which waits for the agent to be gone.
    Kill {
        done: Arc<Notify>,
    },
    /// `session.permission_mode` with `restart_turn` (SPEC 0.363): an `ack {turn_cut}` says the
    /// worker stopped the running turn for the switch the user `user_id` made, and the hub
    /// then stores the note that starts the next turn ([`crate::api::mode_cut`]).
    ModeCut {
        session_id: Uuid,
        user_id: Uuid,
    },
    Other,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum StartState {
    #[default]
    NotStarted,
    /// `session.start` sent, no reply yet; input waits.
    Starting,
    /// The worker acknowledged `session.start` on this connection.
    Started,
}

/// Per-connection view of a session: inputs are only sent after `session.start` is
/// acknowledged, and each pending input at most once per connection.
#[derive(Debug, Default)]
pub struct SessConn {
    pub start: StartState,
    pub inflight: HashSet<Uuid>,
    /// Inputs the owner is taking back, or a Stop takes back (a note of a permission mode
    /// switch): a `session.withdraw` of each is outstanding. Handed again by nobody meanwhile
    /// (`delivery::kick` skips them like `inflight`), and a second take-back of one is refused
    /// (SPEC 0.219).
    pub withdrawing: HashSet<Uuid>,
    /// The session's newest record time the mirror last read from the database
    /// (`mirror::follow`).
    pub newest: Option<chrono::DateTime<chrono::Utc>>,
}

#[derive(Debug, Default)]
pub struct ConnState {
    pub replies: HashMap<String, Reply>,
    pub sessions: HashMap<Uuid, SessConn>,
}

/// Frames queued for one worker's socket. A worker that does not read them in time is
/// disconnected ([`WorkerConn::overflow`]).
const SEND_QUEUE: usize = 4096;

pub struct WorkerConn {
    pub worker_id: Uuid,
    pub owner_id: Uuid,
    pub conn_id: Uuid,
    /// When the worker connected, by the hub cron's clock: until it has resent what its agents
    /// run, a trigger does not take its sessions for quiet ([`crate::triggers`]).
    pub connected_at: chrono::DateTime<chrono::Utc>,
    tx: mpsc::Sender<Message>,
    /// The send queue overflowed: the connection loop drops the worker.
    overflow: Notify,
    next_id: AtomicU64,
    pub st: tokio::sync::Mutex<ConnState>,
    /// Requests waiting for their `result` / `error` ([`WorkerConn::request`]), by frame id.
    /// Dropped with the connection, so a waiting request learns that the worker is gone.
    requests: std::sync::Mutex<HashMap<String, oneshot::Sender<Result<ResultBody, WireError>>>>,
    /// The side questions sent through this connection that have no answer yet, as (session,
    /// question event); each gets an error when the connection closes (SPEC §17.5). `None` once
    /// the connection's close has taken them: a question that comes later is not sent here.
    open_side: std::sync::Mutex<Option<HashSet<(Uuid, Uuid)>>>,
    /// `fs.*` requests of the API in flight (SPEC §20: `worker_fs_concurrency`).
    pub fs_slots: Arc<tokio::sync::Semaphore>,
}

/// A request frame queued on a connection whose answer is not awaited yet
/// ([`WorkerConn::send_request`]).
pub struct SentRequest {
    id: String,
    rx: oneshot::Receiver<Result<ResultBody, WireError>>,
}

/// Why [`WorkerConn::request`] has no result.
#[derive(Debug)]
pub enum RequestError {
    /// The connection closed before the answer.
    Offline,
    Timeout,
    /// The worker answered `error`.
    Worker(WireError),
}

impl WorkerConn {
    /// Notes that side question `question` of `session_id` goes through this connection;
    /// `false` when the connection's close has taken its open questions already, and this one
    /// must not be sent here: that close does not answer it (SPEC §17.5).
    pub fn side_opened(&self, session_id: Uuid, question: Uuid) -> bool {
        match self.open_side.lock().unwrap().as_mut() {
            Some(open) => {
                open.insert((session_id, question));
                true
            }
            None => false,
        }
    }

    /// The worker answered side question `question` (its `side.answer` is stored, or its
    /// `error` to the frame came): the connection's close leaves it alone.
    pub fn side_closed(&self, session_id: Uuid, question: Uuid) {
        if let Some(open) = self.open_side.lock().unwrap().as_mut() {
            open.remove(&(session_id, question));
        }
    }

    /// Send a request frame whose `request_id` is its frame id (`fs.stat`, `fs.list_dirs`,
    /// SPEC §5.3) and wait for the worker's `result`.
    pub async fn request(
        &self,
        build: impl FnOnce(String) -> HubFrame,
        timeout: std::time::Duration,
    ) -> Result<ResultBody, RequestError> {
        let sent = self.send_request(build);
        self.answer_to(sent, timeout).await
    }

    /// The first half of [`WorkerConn::request`]: the frame is queued on the connection when
    /// this returns, ahead of every frame sent after it.
    pub fn send_request(&self, build: impl FnOnce(String) -> HubFrame) -> SentRequest {
        let id = self.next_frame_id();
        let (tx, rx) = oneshot::channel();
        self.requests.lock().unwrap().insert(id.clone(), tx);
        self.reply(&id, build(id.clone()));
        SentRequest { id, rx }
    }

    /// The second half of [`WorkerConn::request`]: wait up to `timeout` for the worker's answer
    /// to a request [`WorkerConn::send_request`] sent.
    pub async fn answer_to(
        &self,
        sent: SentRequest,
        timeout: std::time::Duration,
    ) -> Result<ResultBody, RequestError> {
        let r = tokio::time::timeout(timeout, sent.rx).await;
        self.requests.lock().unwrap().remove(&sent.id);
        match r {
            Ok(Ok(Ok(body))) => Ok(body),
            Ok(Ok(Err(e))) => Err(RequestError::Worker(e)),
            Ok(Err(_)) => Err(RequestError::Offline),
            Err(_) => Err(RequestError::Timeout),
        }
    }

    /// Hand a `result` / `error` to the waiting request; `false` if none waits for `id`.
    fn answer(&self, id: &str, r: Result<ResultBody, WireError>) -> bool {
        match self.requests.lock().unwrap().remove(id) {
            Some(tx) => {
                let _ = tx.send(r);
                true
            }
            None => false,
        }
    }

    /// `h-<connection>-<n>` (SPEC §5): the ids of one connection are not those of another. A
    /// worker answers a frame of an earlier connection after reconnecting under that frame's id
    /// (an input it held until the agent took it); with `h-<n>` counted from 1 on each
    /// connection the answer matched another frame of the new one, and the hub credited that
    /// frame's input or start with it. `<connection>` — the random low bits of `conn_id`.
    fn next_frame_id(&self) -> String {
        format!(
            "h-{:08x}-{}",
            self.conn_id.as_u128() as u32,
            self.next_id.fetch_add(1, Ordering::Relaxed)
        )
    }

    /// A closed channel means the connection is going away; a full one drops the
    /// connection. Either way the frame is re-sent from the database state after the next
    /// `hello`.
    fn push(&self, m: Message) {
        if let Err(mpsc::error::TrySendError::Full(_)) = self.tx.try_send(m) {
            self.overflow.notify_one();
        }
    }

    fn send_text(&self, s: String) {
        self.push(Message::Text(s.into()));
    }

    /// Send a hub -> worker request frame, returning its `id`.
    pub fn send(&self, body: HubFrame) -> String {
        let id = self.next_frame_id();
        self.reply(&id, body);
        id
    }

    /// Ends the session's agent process (`session.kill`) and takes this connection's view of the
    /// session back to "not started", both under the connection's lock: no input goes to the
    /// agent before it is gone, and the next delivery starts it again with a new
    /// `session.start`. The kill finds `Started` in its `stopped` only if the process it ends had
    /// its start still unanswered; that `stopped` then brings one more `session.start`, which the
    /// worker acks without touching a new process. Inputs sent to the old process go again after
    /// the next start's `ack`.
    pub async fn kill(&self, session_id: Uuid) {
        let mut st = self.st.lock().await;
        self.send(HubFrame::SessionKill {
            session_id,
            forget: false,
        });
        if let Some(sc) = st.sessions.get_mut(&session_id) {
            sc.start = StartState::NotStarted;
            sc.inflight.clear();
        }
    }

    /// Send `{id, type, payload}` built from stored JSON (`pending_requests.result`).
    pub fn send_raw(&self, frame_type: &str, payload: &Value) -> String {
        let id = self.next_frame_id();
        self.send_text(json!({"id": id, "type": frame_type, "payload": payload}).to_string());
        id
    }

    fn reply(&self, id: &str, body: HubFrame) {
        let env = Envelope::new(id, body);
        match serde_json::to_string(&env) {
            Ok(s) => self.send_text(s),
            Err(e) => tracing::error!(error = %e, "serialize hub frame"),
        }
    }

    fn error(&self, id: &str, code: &str, message: impl Into<String>, retryable: bool) {
        self.reply(
            id,
            HubFrame::Error(WireError {
                code: code.into(),
                message: message.into(),
                retryable,
                details: None,
            }),
        );
    }

    pub fn close(&self) {
        self.push(Message::Close(None));
    }
}

pub(crate) const AUTH_FAILURES: &str = "worker_ws_auth_failures";

/// Before the upgrade: the bearer token (SPEC §5.1). Unauthenticated attempts are limited
/// (SPEC §20): an address with too many bad tokens in the last minute gets 429 without a
/// database lookup, a malformed token never reaches the database, and at most
/// `ws_auth_concurrency` lookups run at once (503 above that).
pub async fn handler(
    State(app): State<AppState>,
    ClientIp(ip): ClientIp,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Result<Response, ApiError> {
    let max_failures = app.config.limits.ws_auth_failures_per_min;
    if app.limiter.exhausted(AUTH_FAILURES, &ip, max_failures) {
        return Err(ApiError::TooManyRequests);
    }
    let refuse = |why: &str| {
        app.limiter.allow(AUTH_FAILURES, &ip, max_failures);
        ApiError::Unauthorized(why.into())
    };
    let token = bearer(&headers).ok_or_else(|| refuse("missing worker token"))?;
    if !is_worker_token(token) {
        return Err(refuse("unknown worker token"));
    }
    let w = {
        let _permit = app.ws_auth.try_acquire().map_err(|_| ApiError::Busy)?;
        db::worker_by_token_hash(&app.db, &hash_secret(token)).await?
    };
    let w = w.ok_or_else(|| refuse("unknown worker token"))?;
    Ok(ws
        .max_message_size(MAX_WS_MESSAGE)
        .max_frame_size(MAX_WS_MESSAGE)
        .on_upgrade(move |socket| run(app, w.id, w.owner_id, socket)))
}

/// The shape [`crate::auth::new_secret`] gives worker tokens: `hqcw_` + 43 base64url chars.
pub(crate) fn is_worker_token(t: &str) -> bool {
    crate::auth::is_secret(t, "hqcw_")
}

async fn run(app: AppState, worker_id: Uuid, owner_id: Uuid, socket: WebSocket) {
    let (mut sink, mut stream) = socket.split();
    let (tx, mut rx) = mpsc::channel::<Message>(SEND_QUEUE);
    let writer = tokio::spawn(async move {
        while let Some(m) = rx.recv().await {
            let close = matches!(m, Message::Close(_));
            if sink.send(m).await.is_err() || close {
                break;
            }
        }
    });
    let conn = Arc::new(WorkerConn {
        worker_id,
        owner_id,
        conn_id: Uuid::now_v7(),
        connected_at: app.clock.now(),
        tx,
        overflow: Notify::new(),
        next_id: AtomicU64::new(1),
        st: Default::default(),
        requests: Default::default(),
        open_side: std::sync::Mutex::new(Some(HashSet::new())),
        fs_slots: Arc::new(tokio::sync::Semaphore::new(
            app.config.limits.worker_fs_concurrency,
        )),
    });
    tracing::info!(%worker_id, "worker connected");

    let mut registered = false;
    let mut last_rx = Instant::now();
    let mut ping = tokio::time::interval(app.config.timing.heartbeat);
    ping.tick().await;
    loop {
        tokio::select! {
            _ = ping.tick() => {
                if last_rx.elapsed() > app.config.timing.worker_idle_timeout {
                    tracing::warn!(%worker_id, "worker connection idle, dropping");
                    break;
                }
                conn.push(Message::Ping(Default::default()));
            }
            _ = conn.overflow.notified() => {
                tracing::warn!(%worker_id, "worker does not read its frames, dropping");
                break;
            }
            m = stream.next() => {
                let Some(Ok(m)) = m else { break };
                last_rx = Instant::now();
                match m {
                    Message::Text(t) => {
                        if handle_text(&app, &conn, &mut registered, t.as_str()).await.is_break() {
                            break;
                        }
                    }
                    Message::Binary(_) => conn.error("", error_code::INVALID_FRAME, "binary frames are not supported", false),
                    Message::Close(_) => break,
                    Message::Ping(_) | Message::Pong(_) => {}
                }
            }
        }
    }

    // Waiting requests learn the worker is gone instead of running into their timeout.
    conn.requests.lock().unwrap().clear();
    if registered && app.workers.remove(worker_id, conn.conn_id) {
        let _ = db::worker_seen(&app.db, worker_id).await;
        if let Ok(ids) = db::sessions_of_worker(&app.db, worker_id).await {
            for id in ids {
                // Its deltas stopped with it, and its rate: a 0 sent while it was going is lost,
                // a rate above 0 it sends again on connect. So does its activity.
                app.end_live_text(id);
                app.token_rate_changed(id, 0);
                app.drop_activity(id);
                app.set_agent_cwd(id, None);
                app.set_agent_options(id, vec![]);
                app.session_changed(id);
            }
        }
    }
    // This connection answers none of its open side questions now, however it closes (also when
    // a new `hello` of the worker replaced it): each gets the error, and an answer the worker
    // sends later from its outbox is dropped (SPEC §17.5).
    let open = conn.open_side.lock().unwrap().take().unwrap_or_default();
    for (session_id, question) in open {
        if let Err(e) =
            crate::side::answer_error(&app, session_id, question, crate::side::WORKER_OFFLINE).await
        {
            tracing::error!(%session_id, %question, error = %e, "side question not answered");
        }
    }
    conn.close();
    let _ = writer.await;
    tracing::info!(%worker_id, "worker disconnected");
}

async fn handle_text(
    app: &AppState,
    conn: &Arc<WorkerConn>,
    registered: &mut bool,
    text: &str,
) -> ControlFlow<()> {
    let mut raw: Value = match serde_json::from_str(text) {
        Ok(v) => v,
        Err(e) => {
            conn.error(
                "",
                error_code::INVALID_FRAME,
                format!("not JSON: {e}"),
                false,
            );
            return ControlFlow::Continue(());
        }
    };
    // Before anything is parsed or stored: Postgres takes no U+0000 (SPEC §5.2).
    hqc_proto::replace_nul_json(&mut raw);
    let id = raw
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    // The version is checked before the strict parse: a `hello` of another protocol version
    // may have another shape, and must still learn which version the hub needs (SPEC §5.1).
    if !*registered && raw.get("type").and_then(Value::as_str) == Some("hello") {
        if let Some(v) = raw["payload"]["protocol_version"].as_u64() {
            if v != u64::from(PROTOCOL_VERSION) {
                conn.reply(
                    &id,
                    HubFrame::Error(WireError {
                        code: error_code::PROTOCOL_VERSION_UNSUPPORTED.into(),
                        message: format!(
                            "worker protocol {v} is not supported, hub speaks {PROTOCOL_VERSION}"
                        ),
                        retryable: false,
                        details: Some(json!({"min_version": PROTOCOL_VERSION})),
                    }),
                );
                return ControlFlow::Break(());
            }
        }
    }
    let frame: Envelope<WorkerFrame> = match serde_json::from_value(raw.clone()) {
        Ok(f) => f,
        Err(e) => {
            conn.error(&id, error_code::INVALID_FRAME, e.to_string(), false);
            return ControlFlow::Continue(());
        }
    };

    if !*registered {
        return match frame.body {
            WorkerFrame::Hello(h) => match on_hello(app, conn, &id, h).await {
                Ok(Some(restarted)) => {
                    *registered = true;
                    after_hello(app, conn, restarted).await;
                    ControlFlow::Continue(())
                }
                Ok(None) => ControlFlow::Break(()),
                Err(e) => {
                    tracing::error!(error = %e, "hello failed");
                    conn.error(&id, error_code::INTERNAL, "internal error", true);
                    ControlFlow::Break(())
                }
            },
            _ => {
                conn.error(&id, error_code::INVALID_FRAME, "hello expected", false);
                ControlFlow::Continue(())
            }
        };
    }

    let result = match frame.body {
        WorkerFrame::Hello(_) => {
            conn.error(&id, error_code::INVALID_FRAME, "duplicate hello", false);
            Ok(())
        }
        WorkerFrame::Event { event } => {
            let raw_event = raw["payload"]["event"].clone();
            match events::ingest_worker_event(app, conn, raw_event, &event).await {
                Ok(events::Ingested::Ack(ack)) => {
                    conn.reply(&id, HubFrame::Ack(ack));
                    Ok(())
                }
                Ok(events::Ingested::Refused(why)) => {
                    conn.error(&id, error_code::INVALID_FRAME, why, false);
                    Ok(())
                }
                // Data the database refuses would be refused on every resend: the worker
                // drops it. A database that is down is worth a retry (SPEC §5.2).
                Err(e) if db::is_data_error(&e) => {
                    tracing::error!(worker_id = %conn.worker_id, event_id = %event.event_id, error = %e, "event refused by the database, rejected");
                    conn.error(
                        &id,
                        error_code::INVALID_FRAME,
                        "event refused by the database",
                        false,
                    );
                    Ok(())
                }
                Err(e) => {
                    conn.error(&id, error_code::INTERNAL, "event not stored", true);
                    Err(e)
                }
            }
        }
        WorkerFrame::SessionState {
            session_id,
            process_state,
            runtime_session_id,
            locked_by,
            title,
            held_by,
            commands,
            command_info,
            permission_mode,
            subagents,
            background_tasks,
            background_quiet,
            foreground_calls,
            activity,
            agent_cwd,
            agent_options,
        } => {
            let st = StateFrame {
                session_id,
                process_state,
                runtime_session_id,
                locked_by,
                title,
                held_by,
                commands,
                command_info,
                permission_mode,
                subagents,
                background_tasks,
                background_quiet,
                foreground_calls,
                activity,
                agent_cwd,
                agent_options,
            };
            on_session_state(app, conn, &id, st).await
        }
        WorkerFrame::Result(r) => {
            if !conn.answer(&id, Ok(r.body.clone())) && !conn.answer(&r.request_id, Ok(r.body)) {
                tracing::debug!(worker_id = %conn.worker_id, request_id = %r.request_id, "result for no waiting request");
            }
            Ok(())
        }
        WorkerFrame::WorkerApprovalRequest(r) => {
            match requests::worker_approval(app, conn.worker_id, &r).await {
                Ok(requests::WorkerApproval::Refused(why)) => {
                    conn.error(&id, error_code::INVALID_FRAME, why, false);
                    Ok(())
                }
                Ok(answered) => {
                    conn.reply(&id, HubFrame::Ack(Ack::default()));
                    if let requests::WorkerApproval::Answered(p) = answered {
                        requests::deliver_result(app, &p).await;
                    }
                    Ok(())
                }
                Err(e) => {
                    conn.error(&id, error_code::INTERNAL, "request not stored", true);
                    Err(e)
                }
            }
        }
        WorkerFrame::MirrorEvent(m) => {
            let raw_event = raw["payload"]["event"].clone();
            match crate::mirror::ingest(app, conn, &raw_event, &m).await {
                Ok(crate::mirror::Ingested::Ack(ack)) => {
                    conn.reply(&id, HubFrame::Ack(ack));
                    Ok(())
                }
                Ok(crate::mirror::Ingested::Quota) => {
                    conn.error(
                        &id,
                        error_code::MIRROR_QUOTA,
                        "daily limit of imported sessions reached",
                        true,
                    );
                    Ok(())
                }
                // As for `event` (SPEC §5.2).
                Err(e) if db::is_data_error(&e) => {
                    tracing::error!(worker_id = %conn.worker_id, event_id = %m.event.event_id, error = %e, "mirrored event refused by the database, rejected");
                    conn.error(
                        &id,
                        error_code::INVALID_FRAME,
                        "event refused by the database",
                        false,
                    );
                    Ok(())
                }
                Err(e) => {
                    conn.error(&id, error_code::INTERNAL, "event not stored", true);
                    Err(e)
                }
            }
        }
        // A fast tool is answered under the call's frame id, a deferred one (`hqc_ask`) is
        // acked and answered later by a frame of its own (SPEC §5.2). One that waits for a
        // worker (`hqc_spawn` with a worktree, T47) is answered under the frame id from a task,
        // so this loop reads the worker's answer meanwhile, or acked from it when it turns out
        // deferred (`hqc_move` asking the owner); a closed connection drops it, and the worker
        // sends the call again.
        WorkerFrame::McpCall(c) => {
            match crate::mcp::call(app, conn.worker_id, &c).await {
                crate::mcp::Called::Now(r) => conn.reply(&id, HubFrame::McpResult(r)),
                crate::mcp::Called::Later => conn.reply(&id, HubFrame::Ack(Ack::default())),
                crate::mcp::Called::Wait(f) => {
                    let conn = conn.clone();
                    tokio::spawn(async move {
                        tokio::select! {
                            r = f => match r {
                                Some(r) => conn.reply(&id, HubFrame::McpResult(r)),
                                None => conn.reply(&id, HubFrame::Ack(Ack::default())),
                            },
                            _ = conn.tx.closed() => {}
                        }
                    });
                }
            }
            Ok(())
        }
        WorkerFrame::McpUpstream(u) => {
            // SPEC 0.235: off the connection's loop; the answer may take the server's timeout.
            let (app2, conn2) = (app.clone(), conn.clone());
            let rid = u.request_id.clone();
            let task = tokio::spawn(async move {
                let r = crate::mcp_servers::relay(&app2, conn2.worker_id, u).await;
                conn2.reply(&id, HubFrame::McpResult(r));
            });
            app.mcp_upstream.track(rid, task.abort_handle());
            Ok(())
        }
        WorkerFrame::McpCancel(c) if app.mcp_upstream.cancel(&c.request_id) => {
            tracing::info!(worker_id = %conn.worker_id, request_id = %c.request_id, reason = %c.reason, "mcp upstream call cancelled by the worker");
            conn.reply(&id, HubFrame::Ack(Ack::default()));
            Ok(())
        }
        WorkerFrame::McpCancel(c) => {
            // Only a deferred call (`hqc_ask`, an `hqc_move` waiting for the owner) has
            // anything on the hub to close; a fast one was answered already.
            tracing::info!(worker_id = %conn.worker_id, request_id = %c.request_id, reason = %c.reason, "mcp call cancelled by the worker");
            let r = crate::peers::cancelled(app, conn.worker_id, &c).await;
            conn.reply(&id, HubFrame::Ack(Ack::default()));
            r
        }
        WorkerFrame::WorkerLimits(l) => {
            let now = app.clock.now();
            // Without a runtime: Claude Code's, as from a worker before SPEC 0.345.
            let runtime = l.runtime.unwrap_or(hqc_proto::frame::Runtime::ClaudeCode);
            app.limits
                .lock()
                .unwrap()
                .insert((conn.worker_id, runtime), (l, now));
            conn.reply(&id, HubFrame::Ack(Ack::default()));
            Ok(())
        }
        // Acked also when nothing is stored for it: the worker sends it once and never again.
        WorkerFrame::SubagentLeftovers(f) => {
            let r = crate::leftovers::notice(app, conn.worker_id, &f).await;
            conn.reply(&id, HubFrame::Ack(Ack::default()));
            r
        }
        // As the leftovers.
        WorkerFrame::LongRuns(f) => {
            let r = crate::leftovers::long_runs(app, conn.worker_id, &f).await;
            conn.reply(&id, HubFrame::Ack(Ack::default()));
            r
        }
        WorkerFrame::WorkspaceCreated(c) => {
            match crate::workspaces::created(app, conn, &c).await {
                Ok(()) => {
                    conn.reply(&id, HubFrame::Ack(Ack::default()));
                    Ok(())
                }
                // Not acked: the worker answers again when the request comes after `hello`.
                Err(e) => {
                    conn.error(&id, error_code::INTERNAL, "outcome not stored", true);
                    Err(e)
                }
            }
        }
        WorkerFrame::Ack(a) => on_ack(app, conn, &id, a).await,
        WorkerFrame::Error(e) => on_error(app, conn, &id, e).await,
    };
    if let Err(e) = result {
        tracing::error!(worker_id = %conn.worker_id, error = %e, "worker frame failed");
    }
    ControlFlow::Continue(())
}

/// `Ok(None)`: rejected, close the connection. `Ok(Some(restarted))`: accepted;
/// `restarted` when `boot_id` differs from the previous `hello` (SPEC §5.2, §17.3).
async fn on_hello(
    app: &AppState,
    conn: &Arc<WorkerConn>,
    id: &str,
    h: Hello,
) -> anyhow::Result<Option<bool>> {
    // Only the exact version is accepted until there is a second one to negotiate with;
    // other versions are refused in `handle_text` before parsing.
    debug_assert_eq!(h.protocol_version, PROTOCOL_VERSION);
    // What an ACP agent offered in its last session here stays until one tells it again
    // (SPEC 0.281): `initialize` does not tell it.
    let mut h = h;
    if let Some(old) = db::worker(&app.db, conn.worker_id).await? {
        keep_acp_config(&old.capabilities, &mut h.capabilities);
    }
    // A worktree the hub asked for that the worker has not recorded yet (it reconnected before
    // `workspace.create` came; the hub sends it again after this `hello`) counts as recorded, as
    // it will be (SPEC §5.4, 0.323). After a restart the hub fails such worktrees instead.
    if db::worktree_origins(&h.capabilities)
        && db::worker_boot_id(&app.db, conn.worker_id).await? == Some(h.boot_id)
    {
        for w in db::creating_worktrees(&app.db, conn.worker_id).await? {
            if !h.worktrees.iter().any(|k| k.path == w.path) {
                h.worktrees.push(w);
            }
        }
    }
    let Some(previous_boot) = db::worker_hello(&app.db, conn.worker_id, &h).await? else {
        // Revoked between the token check and `hello` (SPEC §5.1).
        tracing::info!(worker_id = %conn.worker_id, "hello from a revoked worker refused");
        conn.error(id, error_code::UNAUTHORIZED, "worker token revoked", false);
        return Ok(None);
    };
    let restarted = previous_boot != Some(h.boot_id);
    // The environment each workspace shows follows the worker's bindings (T43).
    let worktrees = db::worktree_origins(&h.capabilities).then_some(h.worktrees.as_slice());
    let changed =
        db::set_workspace_environments(&app.db, conn.worker_id, &h.env_bindings, worktrees).await?;
    if changed > 0 {
        tracing::info!(worker_id = %conn.worker_id, changed, "workspace environments from hello");
    }
    // The worker reports its holders again after `hello.ack` (SPEC §9.3).
    for sid in db::forget_holders(&app.db, conn.worker_id).await? {
        app.session_changed(sid);
    }
    // Its rates go with the connection this one replaces, which the hub may still hold: a 0
    // sent meanwhile is lost; a rate above 0 the worker sends again after `hello.ack`, and an
    // activity in the `session.state` it sends then.
    for sid in db::sessions_of_worker(&app.db, conn.worker_id).await? {
        let rate = app.token_rate_changed(sid, 0);
        let activity = app.drop_activity(sid);
        let cwd = app.set_agent_cwd(sid, None);
        let options = app.set_agent_options(sid, vec![]);
        if rate || activity || cwd || options {
            app.session_changed(sid);
        }
    }
    // Its log lines and requests go there (SPEC §10.2).
    let system_session_id = db::ensure_system_session(&app.db, conn.worker_id).await?;

    if let Some(old) = app.workers.insert(conn.clone()) {
        tracing::info!(worker_id = %conn.worker_id, "replacing previous worker connection");
        old.close();
    }
    conn.reply(
        id,
        HubFrame::HelloAck {
            protocol_version: PROTOCOL_VERSION,
            worker_id: conn.worker_id,
            server_time: chrono::Utc::now(),
            system_session_id,
        },
    );
    tracing::info!(worker_id = %conn.worker_id, boot_id = %h.boot_id, restarted, "worker hello");
    Ok(Some(restarted))
}

/// After `hello` (SPEC §5.2, §17.3).
///
/// A new `boot_id` means the worker restarted: its agents are gone, so open approval /
/// clarify requests are cancelled with `worker_restart` (event only: no process holds them),
/// unacknowledged answers are dropped and an open turn gets `system turn_lost`.
/// The same `boot_id` is a reconnect: nothing is cancelled.
///
/// Then every session with pending input, an open request or an unacknowledged answer gets
/// `session.start` (`mode: resume`); its answers and inputs follow the `ack` on it
/// ([`delivery::on_start_ok`]).
async fn after_hello(app: &AppState, conn: &Arc<WorkerConn>, restarted: bool) {
    let r: anyhow::Result<()> = async {
        if restarted {
            let dropped = db::drop_undelivered_results(&app.db, conn.worker_id).await?;
            if dropped > 0 {
                tracing::info!(worker_id = %conn.worker_id, dropped, "worker restarted: unacknowledged answers dropped");
            }
            for p in db::open_requests_of_worker(&app.db, conn.worker_id).await? {
                requests::cancel_without_frame(app, &p, CancelReason::WorkerRestart).await?;
            }
            // The scripts of its live cards died with it (SPEC 0.313).
            crate::cards::worker_gone(app, conn.worker_id).await?;
            // Its `hqc_ask` calls died with it (SPEC §7.1).
            crate::peers::worker_restarted(app, conn.worker_id).await?;
            // What the restart took from each agent, read before it is forgotten (#220).
            let lost = crate::leftovers::lost_on_restart(app, conn.worker_id).await?;
            db::worker_restarted(&app.db, conn.worker_id).await?;
            for sid in db::sessions_of_worker(&app.db, conn.worker_id).await? {
                // Their subagents and foreground calls too; the new process has no list to send
                // (SPEC §4).
                app.drop_live_agents(sid);
                app.drop_foreground_calls(sid);
                app.drop_background_quiet(sid);
                events::turn_lost(app, sid).await?;
                app.session_changed(sid);
            }
            // The agents are told with an input of their own, which the starts below deliver.
            crate::leftovers::tell_restart(app, &lost, chrono::Utc::now()).await?;
        }
        // A pause's kill lost with the previous connection, or never sent while the worker was
        // away or the hub down, is sent now (SPEC §17.3).
        for sid in db::paused_sessions_to_stop(&app.db, conn.worker_id).await? {
            crate::pause::stop_if_paused(app, sid).await?;
        }
        // So is the stop of a turn a pause cut: the turn's end then brings the kill.
        for session_id in db::paused_turns_to_stop(&app.db, conn.worker_id).await? {
            conn.send(HubFrame::SessionStop {
                session_id,
                quiet: false,
            });
        }
        for sid in db::sessions_to_restart(&app.db, conn.worker_id).await? {
            delivery::kick(app, sid, true).await;
        }
        // Answers to the worker's own requests have no `session.start` to follow (SPEC §10.2).
        for p in db::undelivered_worker_results(&app.db, conn.worker_id).await? {
            requests::deliver_result(app, &p).await;
        }
        // Nor do the answers to its asks that came while it was away (SPEC §5.2).
        crate::peers::after_hello(app, conn.worker_id).await?;
        // The moves the previous hub process left half done for it (SPEC §3 PendingRequest).
        crate::moves::after_hello(app, conn.worker_id);
        crate::mirror::after_hello(app, conn).await?;
        crate::rules::after_hello(app, conn).await?;
        crate::workspaces::after_hello(app, conn, restarted).await?;
        Ok(())
    }
    .await;
    if let Err(e) = r {
        tracing::error!(worker_id = %conn.worker_id, error = %e, "after hello");
    }
}

/// The fields of `session.state` (SPEC §5.4).
struct StateFrame {
    session_id: Uuid,
    process_state: ProcessState,
    runtime_session_id: Option<String>,
    locked_by: hqc_proto::frame::LockedBy,
    title: Option<String>,
    held_by: Option<Option<hqc_proto::frame::HeldBy>>,
    commands: Option<Vec<String>>,
    command_info: Option<Vec<SlashCommand>>,
    permission_mode: Option<hqc_proto::frame::PermissionMode>,
    subagents: u32,
    background_tasks: u32,
    background_quiet: bool,
    foreground_calls: Vec<String>,
    activity: Option<hqc_proto::frame::Activity>,
    agent_cwd: Option<String>,
    agent_options: Vec<hqc_proto::frame::AgentOption>,
}

async fn on_session_state(
    app: &AppState,
    conn: &Arc<WorkerConn>,
    id: &str,
    st: StateFrame,
) -> anyhow::Result<()> {
    let StateFrame {
        session_id,
        process_state,
        runtime_session_id,
        locked_by,
        title,
        held_by,
        commands,
        command_info,
        permission_mode,
        subagents,
        background_tasks,
        background_quiet,
        foreground_calls,
        activity,
        agent_cwd,
        agent_options,
    } = st;
    if session_id.is_nil() {
        // A holder report (SPEC §5.4, §9.3): only `held_by` counts.
        let s = match (&runtime_session_id, held_by) {
            (Some(r), Some(h)) => db::session_by_runtime(&app.db, conn.worker_id, r)
                .await?
                .map(|s| (s, h)),
            _ => None,
        };
        if let Some((s, h)) = s {
            crate::mirror::holder(app, &s, h).await?;
        }
        conn.reply(id, HubFrame::Ack(Ack::default()));
        return Ok(());
    }
    let Some(s) = db::session(&app.db, session_id).await? else {
        conn.error(id, error_code::UNKNOWN_SESSION, "unknown session", false);
        // A session the hub no longer has (deleted while its worker was offline, a prepared one
        // whose window was left): its process has no owner, and the worker forgets it.
        conn.send(HubFrame::SessionKill {
            session_id,
            forget: true,
        });
        return Ok(());
    };
    if s.worker_id != Some(conn.worker_id) {
        conn.error(id, error_code::UNKNOWN_SESSION, "unknown session", false);
        return Ok(());
    }
    let name = |v: Value| v.as_str().unwrap_or_default().to_string();
    let ps = name(serde_json::to_value(process_state)?);
    let reported = name(serde_json::to_value(locked_by)?);
    let lb = crate::mirror::next_lock(&s.locked_by, &reported).to_string();
    db::set_process_state(&app.db, session_id, &ps, runtime_session_id.as_deref(), &lb).await?;
    if s.locked_by == "hqc" && lb == "vscode" {
        // The worker stopped its agent for another writer or holder (SPEC §9.3).
        crate::mirror::released(app, session_id, crate::mirror::release_reason(&s)).await?;
    }
    if let Some(h) = held_by {
        if let Some(s) = db::session(&app.db, session_id).await? {
            crate::mirror::holder(app, &s, h).await?;
        }
    }
    // Unless the user renamed the session (SPEC §3 Session).
    if let Some(t) = title.as_deref().and_then(runtime_title) {
        if db::set_runtime_title(&app.db, session_id, &t).await? {
            crate::approver::related_changed(app, session_id).await;
        }
    }
    // With what the runtime says of each since SPEC 0.162; an older worker sends the names.
    let commands = command_info.or_else(|| {
        commands.map(|c| {
            c.into_iter()
                .map(|name| SlashCommand {
                    name,
                    description: None,
                    argument_hint: None,
                })
                .collect()
        })
    });
    if let Some(c) = commands {
        db::set_commands(&app.db, session_id, &runtime_commands(c)).await?;
    }
    // What the agent runs in, which the client shows (T38).
    if let Some(m) = permission_mode {
        db::set_effective_permission_mode(&app.db, session_id, m).await?;
    }
    // Every report carries the count; absent is 0.
    db::set_subagents(&app.db, session_id, subagents).await?;
    // The worker's empty list after its agent's end may have been lost with the link (SPEC §4).
    if process_state == ProcessState::Stopped {
        // A stopped agent runs nothing and its wakeups and cron jobs died with its process.
        app.drop_live_agents(session_id);
        // Its MCP sessions with the owner's remote servers end with it (SPEC 0.235).
        crate::mcp_servers::process_stopped(app, session_id);
    } else if subagents == 0 && background_tasks == 0 {
        // Neither a subagent nor a background task runs: the kept list, which holds the agent's
        // background commands too, goes; the wakeups and cron jobs the agent armed stay, they
        // wait while it is idle.
        app.drop_ended_live_agents(session_id);
    }
    db::set_background_tasks(&app.db, session_id, background_tasks).await?;
    // Every report carries the list, the activity and the quiet flag, in memory only; a stopped
    // agent runs and waits on nothing.
    if process_state == ProcessState::Stopped {
        app.drop_foreground_calls(session_id);
        app.drop_background_quiet(session_id);
        app.drop_activity(session_id);
        app.set_agent_cwd(session_id, None);
        app.set_agent_options(session_id, vec![]);
    } else {
        app.set_foreground_calls(session_id, runtime_calls(foreground_calls));
        app.set_background_quiet(session_id, background_quiet);
        app.set_activity(session_id, activity);
        // Where the agent works (SPEC 0.267): an absolute path, or none.
        app.set_agent_cwd(session_id, agent_cwd.filter(|c| c.starts_with('/')));
        // What the agent offers for its model and thinking level (SPEC 0.281); an ACP agent's
        // is its worker's per agent too, for the new session window.
        let options = bounded_options(agent_options);
        let agent = s.acp_agent.as_deref().filter(|_| !options.is_empty());
        if app.set_agent_options(session_id, options.clone()) {
            if let Some(agent) = agent {
                set_acp_config(app, conn.worker_id, agent, &options).await?;
            }
        }
    }
    conn.reply(id, HubFrame::Ack(Ack::default()));

    if process_state == ProcessState::Stopped {
        {
            let mut st = conn.st.lock().await;
            if let Some(sc) = st.sessions.get_mut(&session_id) {
                // A failed start reports `stopped` too; the reply to the outstanding
                // `session.start` decides what happens next, not this frame.
                if sc.start != StartState::Starting {
                    sc.start = StartState::NotStarted;
                    sc.inflight.clear();
                }
            }
        }
        for p in db::open_requests_of_session(&app.db, session_id).await? {
            requests::cancel(app, &p, CancelReason::Stopped).await?;
        }
        events::turn_lost(app, session_id).await?;
        // Pending input brings the agent back up (idle_timeout, SPEC §17.3). After a failed
        // start the retry belongs to `on_start_failed`, after its pause (SPEC §5.2).
        if s.start_failures == 0 {
            delivery::kick(app, session_id, false).await;
        }
    }
    // The counts above may have made the session quiet for its trigger (SPEC §16).
    crate::triggers::settle(app, session_id);
    app.session_changed(session_id);
    Ok(())
}

/// At most this many foreground calls of a session are kept.
pub(crate) const MAX_CALLS: usize = 64;

/// The foreground calls of a session as kept: `call_id`s of 1 to [`crate::api::MAX_CALL_ID`]
/// bytes without whitespace or control characters, unique, in the worker's order, cut to
/// [`MAX_CALLS`]; others are dropped. The worker is trusted for the list, not for its size.
pub(crate) fn runtime_calls(list: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for c in list {
        if c.is_empty()
            || c.len() > crate::api::MAX_CALL_ID
            || c.chars().any(|ch| ch.is_whitespace() || ch.is_control())
            || out.contains(&c)
        {
            continue;
        }
        out.push(c);
        if out.len() == MAX_CALLS {
            break;
        }
    }
    out
}

/// At most this many slash commands are kept, each name at most [`MAX_COMMAND`] characters,
/// its description and argument hint at most [`MAX_COMMAND_TEXT`].
pub(crate) const MAX_COMMANDS: usize = 500;
pub(crate) const MAX_COMMAND: usize = 100;
pub(crate) const MAX_COMMAND_TEXT: usize = 200;

/// Slash commands as stored (T27): names without the leading `/`, without whitespace or
/// control characters, unique, in the worker's order, cut to [`MAX_COMMANDS`]; longer or
/// empty names are dropped; a description or argument hint in one line, cut to
/// [`MAX_COMMAND_TEXT`] characters, absent when empty. The worker is trusted for the list, not
/// for its size.
pub(crate) fn runtime_commands(list: Vec<SlashCommand>) -> Vec<SlashCommand> {
    let line = |t: Option<String>| {
        let t: String = t?
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(MAX_COMMAND_TEXT)
            .collect();
        (!t.is_empty()).then(|| hqc_proto::replace_nul(&t).into_owned())
    };
    let mut out: Vec<SlashCommand> = Vec::new();
    for c in list {
        let name = c.name.trim().trim_start_matches('/');
        if name.is_empty()
            || name.chars().count() > MAX_COMMAND
            || name.chars().any(|ch| ch.is_whitespace() || ch.is_control())
            || out.iter().any(|o| o.name == name)
        {
            continue;
        }
        out.push(SlashCommand {
            name: name.to_string(),
            description: line(c.description),
            argument_hint: line(c.argument_hint),
        });
        if out.len() == MAX_COMMANDS {
            break;
        }
    }
    out
}

/// A runtime title as stored: one line, at most `MAX_TITLE` characters (SPEC §6), U+0000
/// replaced (SPEC §5.2); `None` if nothing is left.
pub(crate) fn runtime_title(t: &str) -> Option<String> {
    let t: String = t
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(crate::api::MAX_TITLE)
        .collect();
    (!t.is_empty()).then(|| hqc_proto::replace_nul(&t).into_owned())
}

async fn on_ack(app: &AppState, conn: &Arc<WorkerConn>, id: &str, a: Ack) -> anyhow::Result<()> {
    // The reply of a cut turn stays registered until `mode_cut` has stored the note, so that a
    // Stop in between finds it; every other one is taken up front.
    let reply = {
        let mut st = conn.st.lock().await;
        match st.replies.get(id) {
            Some(Reply::ModeCut {
                session_id,
                user_id,
            }) if a.turn_cut => Some(Reply::ModeCut {
                session_id: *session_id,
                user_id: *user_id,
            }),
            _ => st.replies.remove(id),
        }
    };
    match reply {
        Some(Reply::Start { session_id }) => delivery::on_start_ok(app, conn, session_id).await,
        Some(Reply::Input {
            session_id,
            event_id,
        }) => {
            if a.event_id.is_some_and(|e| e != event_id) {
                tracing::warn!(%session_id, "input ack carries a different event_id");
            }
            delivery::on_input_ack(app, conn, session_id, event_id, a.joined, a.quiet).await
        }
        Some(Reply::Result { pending_id }) => crate::peers::result_acked(app, pending_id).await,
        Some(Reply::Rules { workspace_id }) => {
            let repository = Some(a.repository.as_deref());
            crate::rules::answered(app, workspace_id, false, repository).await
        }
        Some(Reply::Kill { done }) => {
            done.notify_one();
            Ok(())
        }
        Some(Reply::ModeCut {
            session_id,
            user_id,
        }) if a.turn_cut => crate::api::mode_cut(app, conn, id, session_id, user_id).await,
        // A switch that cut no turn needs no note.
        Some(Reply::ModeCut { .. }) => Ok(()),
        // The outcome comes as `workspace.created`.
        Some(Reply::WorkspaceCreate { .. })
        | Some(Reply::SideQuestion { .. })
        | Some(Reply::Other)
        | None => Ok(()),
    }
}

async fn on_error(
    app: &AppState,
    conn: &Arc<WorkerConn>,
    id: &str,
    e: WireError,
) -> anyhow::Result<()> {
    let e = match conn.requests.lock().unwrap().remove(id) {
        Some(tx) => {
            let _ = tx.send(Err(e));
            return Ok(());
        }
        None => e,
    };
    let reply = conn.st.lock().await.replies.remove(id);
    match reply {
        Some(Reply::Start { session_id }) => {
            delivery::on_start_failed(app, conn, session_id, &e).await
        }
        Some(Reply::Input {
            session_id,
            event_id,
        }) => delivery::on_input_failed(app, conn, session_id, event_id, &e).await,
        Some(Reply::Result { pending_id }) => {
            // The worker no longer holds the request (restarted); stop re-sending.
            tracing::info!(%pending_id, code = %e.code, "worker rejected a request result");
            Ok(db::result_delivered(&app.db, pending_id).await?)
        }
        Some(Reply::WorkspaceCreate { workspace_id }) => {
            tracing::warn!(%workspace_id, code = %e.code, message = %e.message, "worker refused workspace.create");
            crate::workspaces::refused(app, workspace_id, &e.message).await
        }
        // The worker could not ask: the block shows why instead of waiting for ever.
        Some(Reply::SideQuestion {
            session_id,
            event_id,
        }) => {
            conn.side_closed(session_id, event_id);
            crate::side::answer_error(app, session_id, event_id, &e.message).await
        }
        Some(Reply::Kill { done }) => {
            tracing::warn!(worker_id = %conn.worker_id, code = %e.code, message = %e.message, "worker refused session.kill");
            done.notify_one();
            Ok(())
        }
        Some(Reply::ModeCut { session_id, .. }) => {
            tracing::warn!(worker_id = %conn.worker_id, %session_id, code = %e.code, message = %e.message, "worker refused session.permission_mode");
            Ok(())
        }
        Some(Reply::Rules { workspace_id }) if e.code == error_code::WORKSPACE_MISSING => {
            tracing::info!(worker_id = %conn.worker_id, %workspace_id, "workspace folder missing on the worker");
            crate::rules::answered(app, workspace_id, true, None).await
        }
        Some(Reply::Rules { workspace_id }) => {
            tracing::warn!(worker_id = %conn.worker_id, %workspace_id, code = %e.code, message = %e.message, "worker refused workspace.rules");
            Ok(())
        }
        Some(Reply::Other) | None => {
            tracing::warn!(worker_id = %conn.worker_id, frame = id, code = %e.code, message = %e.message, "worker error");
            Ok(())
        }
    }
}

/// The most options of `session.state.agent_options` kept, values of one, characters of a
/// string (SPEC 0.281): what the client lists stays a menu.
const MAX_AGENT_OPTIONS: usize = 4;
const MAX_AGENT_OPTION_VALUES: usize = 100;
const MAX_AGENT_OPTION_TEXT: usize = 200;

/// `agent_options` as the hub keeps them: the categories hqc offers, bounded.
fn bounded_options(
    options: Vec<hqc_proto::frame::AgentOption>,
) -> Vec<hqc_proto::frame::AgentOption> {
    let text = |t: String| t.chars().take(MAX_AGENT_OPTION_TEXT).collect::<String>();
    options
        .into_iter()
        .filter(|o| hqc_proto::frame::AGENT_OPTION_CATEGORIES.contains(&o.category.as_str()))
        .take(MAX_AGENT_OPTIONS)
        .map(|o| hqc_proto::frame::AgentOption {
            id: text(o.id),
            category: o.category,
            name: o.name.map(text),
            current: o.current.map(text),
            values: o
                .values
                .into_iter()
                .take(MAX_AGENT_OPTION_VALUES)
                .map(|v| hqc_proto::frame::AgentOptionValue {
                    value: text(v.value),
                    name: v.name.map(text),
                    description: v.description.map(text),
                })
                .collect(),
        })
        .collect()
}

/// `options` of a session of ACP agent `agent` become the agent's `config` in the worker's
/// capabilities (SPEC 0.281), without what is set now: a new session starts with the agent's
/// defaults.
async fn set_acp_config(
    app: &AppState,
    worker_id: Uuid,
    agent: &str,
    options: &[hqc_proto::frame::AgentOption],
) -> anyhow::Result<()> {
    let Some(w) = db::worker(&app.db, worker_id).await? else {
        return Ok(());
    };
    let config: Vec<_> = options
        .iter()
        .map(|o| hqc_proto::frame::AgentOption {
            current: None,
            ..o.clone()
        })
        .collect();
    let mut caps = w.capabilities;
    let Some(entry) = caps["acp_agents"]
        .as_array_mut()
        .and_then(|l| l.iter_mut().find(|a| a["name"] == agent))
    else {
        return Ok(());
    };
    let config = serde_json::to_value(config)?;
    if entry["config"] == config {
        return Ok(());
    }
    entry["config"] = config;
    db::set_worker_capabilities(&app.db, worker_id, &caps).await?;
    Ok(())
}

/// The `config` an ACP agent had in the worker's capabilities, kept in those of a new `hello`
/// that does not tell it (SPEC 0.281).
fn keep_acp_config(old: &Value, new: &mut Value) {
    let Some(list) = new["acp_agents"].as_array_mut() else {
        return;
    };
    for a in list {
        if !a["config"].is_null() {
            continue;
        }
        let kept = old["acp_agents"]
            .as_array()
            .and_then(|l| l.iter().find(|o| o["name"] == a["name"]))
            .map(|o| o["config"].clone())
            .filter(|c| c.is_array());
        if let Some(c) = kept {
            a["config"] = c;
        }
    }
}
