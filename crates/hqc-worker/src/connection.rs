//! WebSocket client to the hub's `/worker/ws` (SPEC §5, §5.1, §5.2).
//!
//! - Bearer token in the upgrade request; `hello` first, nothing else until `hello.ack`.
//! - `protocol_version_unsupported`: log "update needed" and retry every
//!   [`ConnOptions::version_retry`] (an hour, SPEC §5.1), doing nothing else meanwhile.
//! - Any other failure: reconnect with exponential backoff, 1 s doubling up to 60 s, reset
//!   after a successful `hello.ack`.
//! - Heartbeat: a WebSocket ping every 20 s; a connection silent for
//!   [`ConnOptions::dead_after`] is dropped.
//! - Direct frames go as they come; one that keeps its place ([`crate::link::Direct::after`])
//!   goes, on the connection it was queued on, after the outbox entries up to the last one of
//!   its session's stream or its transcript's written before it (the outbox is sent in order, so
//!   the entries of other sessions before that one go first) and before those written later.
//! - After `hello.ack` the whole outbox is sent in order, then new entries as they come, with
//!   at most [`MAX_IN_FLIGHT`] entries un-acked at a time: while that many wait, the worker
//!   reads the hub's frames before sending the next one (SPEC §5.2).
//!   `ack {event_id}` deletes the entry. A non-retryable `error` on an event frame drops
//!   the event (it would fail the same way forever); a retryable one keeps it for the next
//!   connection, up to [`MAX_EVENT_ATTEMPTS`] such errors (SPEC §5.2).
//! - On stop, the outbox is flushed for up to [`ConnOptions::flush_timeout`]; what is left
//!   stays on disk for the next run.

use std::collections::HashMap;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use hqc_proto::frame::{error_code, Envelope, Hello, HubFrame, WorkerFrame};
use serde_json::{json, Value};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, watch};
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::header::AUTHORIZATION;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::link::{Direct, HubLink};
use crate::supervisor::{wire_error, Inbound};
use crate::token::Secret;

/// Retryable hub errors on one event after which it is dropped: a hub that fails it on
/// every resend must not keep it in the outbox forever (SPEC §5.2).
pub const MAX_EVENT_ATTEMPTS: u32 = 10;

/// Outbox entries sent and not yet acked, at most (SPEC §5.2). The hub's queue of frames to
/// a worker is bounded (SPEC §20): a worker that sends a large outbox without reading the
/// acks fills it, the hub drops the connection, and both sides then block writing to a
/// socket neither of them reads.
pub const MAX_IN_FLIGHT: usize = 256;

#[derive(Debug, Clone)]
pub struct ConnOptions {
    pub heartbeat: Duration,
    pub dead_after: Duration,
    pub backoff_min: Duration,
    pub backoff_max: Duration,
    pub version_retry: Duration,
    pub hello_timeout: Duration,
    pub flush_timeout: Duration,
}

impl Default for ConnOptions {
    fn default() -> Self {
        Self {
            heartbeat: Duration::from_secs(20),
            dead_after: Duration::from_secs(60),
            backoff_min: Duration::from_secs(1),
            backoff_max: Duration::from_secs(60),
            version_retry: Duration::from_secs(3600),
            hello_timeout: Duration::from_secs(30),
            flush_timeout: Duration::from_secs(5),
        }
    }
}

/// Connection status, for observers (tests, later the tray).
#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    Connecting,
    Connected {
        worker_id: Uuid,
    },
    /// The hub needs a newer worker; retrying every `version_retry`.
    UpdateNeeded {
        min_version: Option<u64>,
    },
    Unauthorized,
    Stopped,
}

type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;

enum Ended {
    Stopped,
    UpdateNeeded(Option<u64>),
    Lost { connected: bool, why: String },
}

pub struct Connection {
    pub hub_url: String,
    pub token: Secret,
    pub hello: Hello,
    pub link: HubLink,
    pub direct: mpsc::UnboundedReceiver<Direct>,
    pub inbound: mpsc::Sender<Inbound>,
    pub status: watch::Sender<Status>,
    pub opts: ConnOptions,
    /// The worktrees on record, read again for every `hello` (SPEC §5.4, since 0.323): one
    /// made since the last connection is in the next.
    pub worktrees: Option<crate::config::WorktreeOrigins>,
    next_id: u64,
}

/// `http(s)://host[/prefix]` -> `ws(s)://host[/prefix]/worker/ws`.
pub fn ws_url(hub_url: &str) -> String {
    let base = hub_url.trim_end_matches('/');
    let base = if let Some(rest) = base.strip_prefix("https://") {
        format!("wss://{rest}")
    } else if let Some(rest) = base.strip_prefix("http://") {
        format!("ws://{rest}")
    } else {
        base.to_string()
    };
    format!("{base}/worker/ws")
}

impl Connection {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        hub_url: String,
        token: Secret,
        hello: Hello,
        link: HubLink,
        direct: mpsc::UnboundedReceiver<Direct>,
        inbound: mpsc::Sender<Inbound>,
        status: watch::Sender<Status>,
        opts: ConnOptions,
    ) -> Self {
        Self {
            hub_url,
            token,
            hello,
            link,
            direct,
            inbound,
            status,
            opts,
            worktrees: None,
            next_id: 0,
        }
    }

    pub async fn run(mut self, stop: CancellationToken) {
        let mut backoff = self.opts.backoff_min;
        loop {
            self.status.send_replace(Status::Connecting);
            self.link.set_online(false);
            let wait = match self.session(&stop).await {
                Ended::Stopped => break,
                Ended::UpdateNeeded(min) => {
                    tracing::error!(
                        min_version = ?min,
                        our_version = hqc_proto::PROTOCOL_VERSION,
                        "hub rejected our protocol version: worker update needed; retrying in {:?}",
                        self.opts.version_retry
                    );
                    self.status
                        .send_replace(Status::UpdateNeeded { min_version: min });
                    backoff = self.opts.backoff_min;
                    self.opts.version_retry
                }
                Ended::Lost { connected, why } => {
                    self.link.set_online(false);
                    if connected {
                        backoff = self.opts.backoff_min;
                    }
                    tracing::warn!("hub connection lost: {why}; reconnecting in {backoff:?}");
                    let w = backoff;
                    backoff = (backoff * 2).min(self.opts.backoff_max);
                    w
                }
            };
            if !self.idle(wait, &stop).await {
                break;
            }
        }
        self.status.send_replace(Status::Stopped);
        self.link.set_online(false);
    }

    /// Waits while disconnected, dropping direct frames. `false` if stopped.
    async fn idle(&mut self, d: Duration, stop: &CancellationToken) -> bool {
        let until = Instant::now() + d;
        loop {
            tokio::select! {
                _ = stop.cancelled() => return false,
                _ = tokio::time::sleep_until(until) => return true,
                d = self.direct.recv() => if d.is_none() { return false },
            }
        }
    }

    fn frame_id(&mut self) -> String {
        self.next_id += 1;
        format!("w-{}", self.next_id)
    }

    async fn session(&mut self, stop: &CancellationToken) -> Ended {
        let lost = |why: String| Ended::Lost {
            connected: false,
            why,
        };
        let mut req = match ws_url(&self.hub_url).into_client_request() {
            Ok(r) => r,
            Err(e) => return lost(format!("bad hub url: {e}")),
        };
        let bearer = match format!("Bearer {}", self.token.expose()).parse() {
            Ok(v) => v,
            Err(_) => return lost("token is not a valid header value".into()),
        };
        req.headers_mut().insert(AUTHORIZATION, bearer);
        let connect = tokio::time::timeout(
            self.opts.hello_timeout,
            tokio_tungstenite::connect_async(req),
        );
        let mut ws: Ws = tokio::select! {
            _ = stop.cancelled() => return Ended::Stopped,
            r = connect => match r {
                Err(_) => return lost("connect timed out".into()),
                Ok(Err(tokio_tungstenite::tungstenite::Error::Http(resp)))
                    if resp.status() == 401 || resp.status() == 403 =>
                {
                    self.unauthorized();
                    return lost(format!("hub refused the worker token ({})", resp.status()));
                }
                Ok(Err(e)) => return lost(format!("connect: {e}")),
                Ok(Ok((ws, _))) => ws,
            },
        };

        let hello_id = self.frame_id();
        let mut hello = self.hello.clone();
        if let Some(w) = &self.worktrees {
            hello.worktrees = w.list();
        }
        let hello = Envelope::new(hello_id.clone(), WorkerFrame::Hello(hello));
        if let Err(e) = send_json(&mut ws, &hello).await {
            return lost(format!("sending hello: {e}"));
        }
        let worker_id = match self.await_hello_ack(&mut ws, &hello_id, stop).await {
            Ok(id) => id,
            Err(ended) => return ended,
        };
        tracing::info!(%worker_id, "connected to hub");
        self.status.send_replace(Status::Connected { worker_id });
        self.link.set_online(true);
        // Every live card's values go again, whole (SPEC 0.313).
        self.link.cards().resync();
        let _ = self.inbound.send(Inbound::Connected).await;

        let why = match self.connected(&mut ws, stop).await {
            Ok(()) => return Ended::Stopped,
            Err(why) => why,
        };
        let _ = ws.close(None).await;
        Ended::Lost {
            connected: true,
            why,
        }
    }

    fn unauthorized(&self) {
        tracing::error!("hub rejected the worker token; run `hqc-worker enroll` again");
        self.status.send_replace(Status::Unauthorized);
    }

    async fn await_hello_ack(
        &mut self,
        ws: &mut Ws,
        hello_id: &str,
        stop: &CancellationToken,
    ) -> Result<Uuid, Ended> {
        let lost = |why: String| Ended::Lost {
            connected: false,
            why,
        };
        let deadline = Instant::now() + self.opts.hello_timeout;
        loop {
            let msg = tokio::select! {
                _ = stop.cancelled() => return Err(Ended::Stopped),
                _ = tokio::time::sleep_until(deadline) => return Err(lost("no hello.ack".into())),
                m = ws.next() => m,
            };
            let text = match msg {
                None => return Err(lost("closed before hello.ack".into())),
                Some(Err(e)) => return Err(lost(format!("reading hello.ack: {e}"))),
                Some(Ok(Message::Text(t))) => t,
                Some(Ok(Message::Close(c))) => {
                    return Err(lost(format!("closed before hello.ack: {c:?}")))
                }
                Some(Ok(_)) => continue,
            };
            let f: Envelope<HubFrame> = match serde_json::from_str(&text) {
                Ok(f) => f,
                Err(e) => return Err(lost(format!("bad frame before hello.ack: {e}"))),
            };
            match f.body {
                HubFrame::HelloAck {
                    protocol_version,
                    worker_id,
                    system_session_id,
                    ..
                } if f.id == hello_id => {
                    if let Some(sid) = system_session_id {
                        self.link.set_system_session(sid);
                    }
                    if protocol_version != hqc_proto::PROTOCOL_VERSION {
                        tracing::warn!(
                            protocol_version,
                            "hub acked hello with another protocol version"
                        );
                    }
                    return Ok(worker_id);
                }
                HubFrame::Error(e) if e.code == error_code::PROTOCOL_VERSION_UNSUPPORTED => {
                    let min = e
                        .details
                        .as_ref()
                        .and_then(|d| d.get("min_version"))
                        .and_then(Value::as_u64);
                    return Err(Ended::UpdateNeeded(min));
                }
                HubFrame::Error(e) => {
                    if e.code == error_code::UNAUTHORIZED {
                        self.unauthorized();
                    }
                    return Err(lost(format!("hello rejected: {} ({})", e.code, e.message)));
                }
                other => {
                    return Err(lost(format!(
                        "unexpected frame before hello.ack: {}",
                        frame_type(&other)
                    )))
                }
            }
        }
    }

    /// The connected phase. `Ok` when stopped (after flushing), `Err(why)` when lost.
    async fn connected(&mut self, ws: &mut Ws, stop: &CancellationToken) -> Result<(), String> {
        let mut sent_upto = 0i64;
        let mut in_flight: HashMap<String, Uuid> = HashMap::new();
        let mut last_rx = Instant::now();
        self.send_outbox(
            ws,
            &mut sent_upto,
            &mut in_flight,
            true,
            &mut last_rx,
            i64::MAX,
        )
        .await?;
        let mut heartbeat = tokio::time::interval(self.opts.heartbeat);
        heartbeat.tick().await;
        let ready = self.link.outbox_ready.clone();
        let cards = self.link.cards().clone();
        let cards_wake = cards.wake();
        loop {
            let cards_due = cards.next_due();
            tokio::select! {
                _ = stop.cancelled() => {
                    self.flush(ws, &mut sent_upto, &mut in_flight).await;
                    return Ok(());
                }
                _ = ready.notified() => {
                    // The outbox up to its last entry now, after the direct frames queued, each
                    // in its place: an entry written after a frame that keeps its place must
                    // not go before it. An entry written later goes at the latest on the next
                    // wake (its notify came after this one), after the frames queued before it.
                    let upto = self.link.outbox.last_seq().unwrap_or(i64::MAX);
                    while let Ok(d) = self.direct.try_recv() {
                        self.send_queued(ws, &mut sent_upto, &mut in_flight, true, &mut last_rx, d).await?;
                    }
                    self.send_outbox(ws, &mut sent_upto, &mut in_flight, true, &mut last_rx, upto).await?;
                }
                d = self.direct.recv() => match d {
                    Some(d) => self.send_queued(ws, &mut sent_upto, &mut in_flight, true, &mut last_rx, d).await?,
                    None => return Ok(()),
                },
                // A live card's values (SPEC 0.313): only when no other direct frame waits, as
                // they were read when they are sent, so that what a slow link has not taken yet
                // is replaced by the latest and not queued behind.
                _ = cards_wake.notified() => {}
                _ = tokio::time::sleep_until(cards_due.unwrap_or_else(Instant::now)), if cards_due.is_some() && self.direct.is_empty() => {
                    for frame in cards.take_frames(Instant::now()) {
                        self.send_direct(ws, Direct { id: None, frame, after: None }).await?;
                    }
                }
                m = ws.next() => {
                    last_rx = Instant::now();
                    match m {
                        None => return Err("closed by hub".into()),
                        Some(Err(e)) => return Err(format!("read: {e}")),
                        Some(Ok(Message::Text(t))) => self.on_text(ws, &t, &mut in_flight, true).await?,
                        Some(Ok(Message::Close(c))) => return Err(format!("closed by hub: {c:?}")),
                        Some(Ok(_)) => {}
                    }
                }
                _ = heartbeat.tick() => {
                    if last_rx.elapsed() > self.opts.dead_after {
                        return Err("heartbeat timeout".into());
                    }
                    ws.send(Message::Ping(Default::default())).await.map_err(|e| format!("ping: {e}"))?;
                }
            }
        }
    }

    /// Sends what is left of the direct queue and waits for the outbox to drain.
    async fn flush(
        &mut self,
        ws: &mut Ws,
        sent_upto: &mut i64,
        in_flight: &mut HashMap<String, Uuid>,
    ) {
        let deadline = Instant::now() + self.opts.flush_timeout;
        let r: Result<(), String> = async {
            while let Ok(d) = self.direct.try_recv() {
                self.send_queued(ws, sent_upto, in_flight, false, &mut Instant::now(), d)
                    .await?;
            }
            self.send_outbox(
                ws,
                sent_upto,
                in_flight,
                false,
                &mut Instant::now(),
                i64::MAX,
            )
            .await?;
            while !self.link.outbox.is_empty().map_err(|e| e.to_string())? {
                tokio::select! {
                    _ = tokio::time::sleep_until(deadline) => break,
                    m = ws.next() => match m {
                        Some(Ok(Message::Text(t))) => self.on_text(ws, &t, in_flight, false).await?,
                        Some(Ok(_)) => {}
                        _ => return Err("closed during flush".into()),
                    },
                }
            }
            Ok(())
        }
        .await;
        let left = self.link.outbox.len().unwrap_or(0);
        match r {
            Ok(()) if left == 0 => tracing::info!("outbox flushed"),
            Ok(()) => tracing::warn!(left, "outbox not fully acked; kept for the next run"),
            Err(e) => tracing::warn!(left, "flush interrupted: {e}"),
        }
        let _ = ws.close(None).await;
    }

    /// Direct frame `d`, after the outbox entries it keeps its place behind ([`Direct::after`]).
    async fn send_queued(
        &mut self,
        ws: &mut Ws,
        sent_upto: &mut i64,
        in_flight: &mut HashMap<String, Uuid>,
        dispatch: bool,
        last_rx: &mut Instant,
        d: Direct,
    ) -> Result<(), String> {
        if let Some(upto) = d.after {
            self.send_outbox(ws, sent_upto, in_flight, dispatch, last_rx, upto)
                .await?;
        }
        self.send_direct(ws, d).await
    }

    /// The outbox entries not sent yet on this connection, up to local `seq` `upto`.
    async fn send_outbox(
        &mut self,
        ws: &mut Ws,
        sent_upto: &mut i64,
        in_flight: &mut HashMap<String, Uuid>,
        dispatch: bool,
        last_rx: &mut Instant,
        upto: i64,
    ) -> Result<(), String> {
        let entries = self
            .link
            .outbox
            .after(*sent_upto, upto)
            .map_err(|e| format!("reading outbox: {e:#}"))?;
        for mut e in entries {
            // A full window: read the hub's frames (its acks) before sending more.
            // The deadline is for a slot to free up, not for the next frame: the hub's pings
            // would otherwise keep a worker waiting forever on entries the hub never answers.
            let stalled = Instant::now() + self.opts.dead_after;
            while in_flight.len() >= MAX_IN_FLIGHT {
                let m = tokio::time::timeout_at(stalled, ws.next())
                    .await
                    .map_err(|_| "the hub answers no outbox entry".to_string())?;
                // A frame read here is a sign of life like one read in `connected`: a long
                // send must not end in a false heartbeat timeout.
                *last_rx = Instant::now();
                match m {
                    None => return Err("closed by hub".into()),
                    Some(Err(err)) => return Err(format!("read: {err}")),
                    Some(Ok(Message::Text(t))) => self.on_text(ws, &t, in_flight, dispatch).await?,
                    Some(Ok(Message::Close(c))) => return Err(format!("closed by hub: {c:?}")),
                    Some(Ok(_)) => {}
                }
            }
            *sent_upto = e.seq;
            if e.frame == crate::outbox::FRAME_MCP_CALL {
                // The token is added only now (SPEC §7.2); a call nobody waits for any more
                // is not sent at all.
                match self.link.mcp.token_for(e.event_id) {
                    Some(t) => e.event["session_token"] = json!(t.expose()),
                    None => {
                        tracing::info!(request_id = %e.event_id, "mcp.call no longer open, not sent");
                        if let Err(err) = self.link.outbox.remove(e.event_id) {
                            tracing::error!(request_id = %e.event_id, "outbox delete failed: {err:#}");
                        }
                        continue;
                    }
                }
            }
            let id = self.frame_id();
            let frame = if e.frame == crate::outbox::FRAME_EVENT {
                json!({"id": id, "type": "event", "payload": {"event": e.event}})
            } else {
                json!({"id": id, "type": e.frame, "payload": e.event})
            };
            ws.send(Message::text(frame.to_string()))
                .await
                .map_err(|e| format!("send: {e}"))?;
            in_flight.insert(id, e.event_id);
        }
        Ok(())
    }

    async fn send_direct(&mut self, ws: &mut Ws, d: Direct) -> Result<(), String> {
        let id = d.id.unwrap_or_else(|| self.frame_id());
        send_json(ws, &Envelope::new(id, d.frame))
            .await
            .map_err(|e| format!("send: {e}"))
    }

    async fn on_text(
        &mut self,
        ws: &mut Ws,
        text: &str,
        in_flight: &mut HashMap<String, Uuid>,
        dispatch: bool,
    ) -> Result<(), String> {
        let f: Envelope<HubFrame> = match serde_json::from_str(text) {
            Ok(f) => f,
            Err(e) => {
                // Strict frames (SPEC §5.2): answer with the frame id if there is one.
                let v = serde_json::from_str::<Value>(text).ok();
                let id = v
                    .as_ref()
                    .and_then(|v| v.get("id")?.as_str().map(String::from))
                    .unwrap_or_default();
                // A parse error may quote a value: never the one of a secret (SPEC 0.147).
                let why = if v.as_ref().and_then(|v| v.get("type")?.as_str()) == Some("secret.put")
                {
                    "secret.put is malformed".to_string()
                } else {
                    e.to_string()
                };
                tracing::warn!(%id, "invalid frame from hub: {why}");
                let reply = Envelope::new(id, wire_error(error_code::INVALID_FRAME, why, false));
                return send_json(ws, &reply)
                    .await
                    .map_err(|e| format!("send: {e}"));
            }
        };
        match f.body {
            HubFrame::Ack(a) => {
                // Only outbox events are in flight. Acks of direct frames (`agent.delta`, never
                // stored, SPEC §5.2) come without `seq` by design and are not drops.
                if let Some(by_frame) = in_flight.remove(&f.id) {
                    let eid = a.event_id.unwrap_or(by_frame);
                    if let Err(e) = self.link.outbox.remove(eid) {
                        tracing::error!(event_id = %eid, "outbox delete failed: {e:#}");
                    }
                    // Holder reports are acked with `{}`; a dropped event names itself.
                    if a.seq.is_none() && a.event_id.is_some() {
                        tracing::info!(event_id = %eid, "hub dropped the event: unknown session");
                        self.link.cards().event_refused(eid);
                    } else if a.seq.is_some() {
                        self.link.cards().event_acked(eid);
                    }
                }
            }
            HubFrame::Error(e) => match in_flight.remove(&f.id) {
                // Over the hub's daily limit of imported sessions (SPEC §9.1, §20): the event
                // leaves the outbox and the mirror reads its transcript again in an hour.
                Some(eid) if e.code == error_code::MIRROR_QUOTA => {
                    match self.link.outbox.take_mirror(eid) {
                        Ok(Some(rid)) => match rid.parse() {
                            Ok(runtime_session_id) => {
                                tracing::warn!(event_id = %eid, runtime_session_id = %rid, "hub: daily limit of imported sessions; the transcript is read again later");
                                let _ = self
                                    .inbound
                                    .send(Inbound::MirrorQuota { runtime_session_id })
                                    .await;
                            }
                            Err(_) => {
                                tracing::warn!(event_id = %eid, "mirror_quota for a transcript id that is not a uuid")
                            }
                        },
                        Ok(None) => {
                            tracing::warn!(event_id = %eid, "mirror_quota for an event that is not a mirrored one")
                        }
                        Err(err) => {
                            tracing::error!(event_id = %eid, "outbox delete failed: {err:#}")
                        }
                    }
                }
                Some(eid) if !e.retryable => {
                    tracing::error!(event_id = %eid, code = %e.code, "hub rejected an event, dropping it: {}", e.message);
                    let _ = self.link.outbox.remove(eid);
                    self.call_refused(eid, &e);
                    self.link.cards().event_refused(eid);
                }
                Some(eid) => match self.link.outbox.failed(eid) {
                    Ok(Some(n)) if n >= MAX_EVENT_ATTEMPTS => {
                        tracing::error!(event_id = %eid, code = %e.code, attempts = n, "hub keeps failing an event, dropping it: {}", e.message);
                        if let Err(e) = self.link.outbox.remove(eid) {
                            tracing::error!(event_id = %eid, "outbox delete failed: {e:#}");
                        }
                        self.call_refused(eid, &e);
                        self.link.cards().event_refused(eid);
                    }
                    Ok(n) => {
                        tracing::warn!(event_id = %eid, code = %e.code, attempts = ?n, "hub error on an event, will resend after reconnect: {}", e.message);
                    }
                    Err(err) => {
                        tracing::error!(event_id = %eid, "outbox update failed: {err:#}");
                    }
                },
                None => tracing::warn!(id = %f.id, code = %e.code, "hub error: {}", e.message),
            },
            HubFrame::McpResult(r) => {
                // The answer to a call in flight comes under its frame id; a deferred one
                // (SPEC §5.2) comes on its own and is acked, also when nobody waits for it.
                let reply_to = in_flight.remove(&f.id);
                if let Some(eid) = reply_to {
                    if let Err(e) = self.link.outbox.remove(eid) {
                        tracing::error!(request_id = %eid, "outbox delete failed: {e:#}");
                    }
                }
                let rid = r.request_id.clone();
                match rid.parse::<Uuid>() {
                    Ok(id) if self.link.mcp.finish(id, r.outcome()) => {}
                    _ => tracing::info!(request_id = %rid, "mcp.result for no open call"),
                }
                if reply_to.is_none() {
                    send_json(
                        ws,
                        &Envelope::new(f.id, WorkerFrame::Ack(Default::default())),
                    )
                    .await
                    .map_err(|e| format!("send: {e}"))?;
                }
            }
            HubFrame::HelloAck { .. } => tracing::warn!("unexpected hello.ack"),
            body if dispatch => {
                if self
                    .inbound
                    .send(Inbound::Frame(Envelope::new(f.id, body)))
                    .await
                    .is_err()
                {
                    tracing::debug!("supervisor is gone; frame dropped");
                }
            }
            body => tracing::debug!(frame = frame_type(&body), "frame ignored during shutdown"),
        }
        Ok(())
    }
}

impl Connection {
    /// An outbox entry the hub refused for good: if it was an MCP call, its caller learns.
    fn call_refused(&self, eid: Uuid, e: &hqc_proto::frame::WireError) {
        self.link.mcp.finish(
            eid,
            Err(hqc_proto::frame::McpError::new(
                hqc_proto::mcp::error_code::UNAVAILABLE,
                format!("the hub refused the call: {} ({})", e.message, e.code),
            )),
        );
    }
}

async fn send_json<T: serde::Serialize>(
    ws: &mut Ws,
    v: &T,
) -> Result<(), tokio_tungstenite::tungstenite::Error> {
    let text = serde_json::to_string(v).expect("frames serialize");
    ws.send(Message::text(text)).await
}

fn frame_type(f: &HubFrame) -> &'static str {
    match f {
        HubFrame::HelloAck { .. } => "hello.ack",
        HubFrame::SessionStart(_) => "session.start",
        HubFrame::SessionInput(_) => "session.input",
        HubFrame::SessionStop { .. } => "session.stop",
        HubFrame::SessionBackground { .. } => "session.background",
        HubFrame::SessionStopTask { .. } => "session.stop_task",
        HubFrame::SessionLongRunNotes { .. } => "session.long_run_notes",
        HubFrame::SessionMcpReconnect(_) => "session.mcp_reconnect",
        HubFrame::SessionSideQuestion { .. } => "session.side_question",
        HubFrame::SessionSubagentHistory(_) => "session.subagent_history",
        HubFrame::SessionInputNow(_) => "session.input_now",
        HubFrame::SessionWithdraw(_) => "session.withdraw",
        HubFrame::CardPress { .. } => "card.press",
        HubFrame::CardStop { .. } => "card.stop",
        HubFrame::SessionKill { .. } => "session.kill",
        HubFrame::SessionPermissionMode { .. } => "session.permission_mode",
        HubFrame::SessionModel { .. } => "session.model",
        HubFrame::SessionAgentConfig { .. } => "session.agent_config",
        HubFrame::SessionAgentReactions { .. } => "session.agent_reactions",
        HubFrame::ApprovalResponse { .. } => "approval.response",
        HubFrame::ClarifyResponse { .. } => "clarify.response",
        HubFrame::FsStat(_) => "fs.stat",
        HubFrame::FsListDirs(_) => "fs.list_dirs",
        HubFrame::WorkerApprovalResponse { .. } => "worker.approval.response",
        HubFrame::WorkspaceListCandidates(_) => "workspace.list_candidates",
        HubFrame::MirrorSet(_) => "mirror.set",
        HubFrame::SessionCleanup(_) => "session.cleanup",
        HubFrame::TitleRequest(_) => "title.request",
        HubFrame::WorkspaceRules(_) => "workspace.rules",
        HubFrame::PermissionsInspect(_) => "permissions.inspect",
        HubFrame::McpResult(_) => "mcp.result",
        HubFrame::WorkspaceCreate(_) => "workspace.create",
        HubFrame::WorkspaceInspect(_) => "workspace.inspect",
        HubFrame::WorkspaceDelete(_) => "workspace.delete",
        HubFrame::SecretPut(_) => "secret.put",
        HubFrame::WorkspaceKeys(_) => "workspace.keys",
        HubFrame::WorkspaceKeyDelete(_) => "workspace.key_delete",
        HubFrame::VaultList(_) => "vault.list",
        HubFrame::ClaudeAuth(_) => "claude.auth",
        HubFrame::ClaudeLogin(_) => "claude.login",
        HubFrame::ClaudeLoginCode(_) => "claude.login_code",
        HubFrame::ClaudeLoginCancel(_) => "claude.login_cancel",
        HubFrame::ProviderProbe(_) => "provider.probe",
        HubFrame::SessionTranscriptSize(_) => "session.transcript_size",
        HubFrame::SessionExport(_) => "session.export",
        HubFrame::SessionImport(_) => "session.import",
        HubFrame::SessionDropTranscript(_) => "session.drop_transcript",
        HubFrame::Ack(_) => "ack",
        HubFrame::Error(_) => "error",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ws_urls() {
        assert_eq!(ws_url("https://h.example/"), "wss://h.example/worker/ws");
        assert_eq!(
            ws_url("http://127.0.0.1:9/hub"),
            "ws://127.0.0.1:9/hub/worker/ws"
        );
    }
}
