//! `/api/ws` (SPEC §6): live events for clients. Frames are flat JSON objects, typed in
//! [`hqc_proto::client_frame`].
//!
//! - `subscribe {session_id, after_seq?}` — stored events with `seq > after_seq` (default 0),
//!   the thinking and the answer being written, each as one `agent.delta`
//!   ([`AppState::live_text`]), the latest `subagents.live` ([`AppState::live_agents`]), the
//!   session's `schedules.live`, unless it is empty ([`crate::schedules::live_event`]), its
//!   latest `tasks` when `after_seq` is not below it (the client's loaded history is newer, and
//!   the list is the latest one stored, SPEC §6), then `subscribed {session_id, last_seq}`, then
//!   the live stream: stored events, `agent.delta`, `subagents.live` and `schedules.live` (no
//!   `seq`), `delivery` changes of inputs;
//! - `unsubscribe {session_id}`;
//! - `prepare_session {project_id, session}` — the New session window is open with these
//!   choices: their agent is started ahead ([`crate::prepared`]); `unprepare_session` or the
//!   end of the connection ends it. Neither frame is answered;
//! - `subscribe_summary` — `summary {sessions}` for every session of the user, then
//!   `session.summary {session}` whenever one of them changes; with it `requests {requests}`,
//!   the user's open requests, sent whole again whenever one opens or closes or an ask
//!   waiting on one does (T37);
//! - `ping` -> `pong`.
//!
//! `/api/ws?deflate=raw` asks for compression: the hub then sends each frame as a binary
//! message, one raw DEFLATE stream for the whole connection, a sync flush after each frame,
//! the frame's JSON followed by `\n`. Without it every frame is a text message.
//!
//! An `event` frame carries the event exactly as stored (SPEC §3 Event); `client_op_id`
//! echoes the input that created it. Errors: `error {code, message, session_id?}`.

use std::collections::{BTreeSet, HashMap};

use axum::{
    extract::{
        ws::{Message, WebSocket},
        Query, State, WebSocketUpgrade,
    },
    response::Response,
};
use flate2::{Compress, Compression, FlushCompress};
use hqc_proto::client_frame::{ClientFrame, ServerFrame};
use serde::Deserialize;
use tokio::sync::broadcast::error::RecvError;
use uuid::Uuid;

use crate::{
    app::{AppState, Notice},
    auth::CurrentUser,
    db, delivery, requests,
    security::MAX_WS_MESSAGE,
    state,
};

const BACKFILL_PAGE: i64 = 500;

#[derive(Deserialize)]
pub struct WsQuery {
    /// `raw` asks for the compressed stream; any other value or none, text frames.
    deflate: Option<String>,
    /// `native` marks the native app's socket: its subscriptions hold back APNs (SPEC §16).
    client: Option<String>,
}

pub async fn handler(
    State(app): State<AppState>,
    user: CurrentUser,
    Query(query): Query<WsQuery>,
    ws: WebSocketUpgrade,
) -> Response {
    let deflate = (query.deflate.as_deref() == Some("raw"))
        .then(|| Compress::new(Compression::new(2), false));
    let native = query.client.as_deref() == Some("native");
    // Origin was checked by `security::guard` (SPEC §20).
    ws.max_message_size(MAX_WS_MESSAGE)
        .max_frame_size(MAX_WS_MESSAGE)
        .on_upgrade(move |socket| run(app, user, socket, deflate, native))
}

struct Client {
    app: AppState,
    user: CurrentUser,
    /// Names this connection as the one whose window a prepared session is for.
    id: Uuid,
    socket: WebSocket,
    /// session -> last `seq` sent.
    subs: HashMap<Uuid, i64>,
    /// session -> the number of the first `agent.delta` not in the text sent on subscribe
    /// ([`AppState::live_text`]).
    live_from: HashMap<Uuid, u64>,
    summary: bool,
    /// The connection's one compression stream (raw DEFLATE, no zlib header), when the client
    /// asked for `?deflate=raw`.
    deflate: Option<Compress>,
    /// The native app's socket (`?client=native`).
    native: bool,
    /// Live card -> the keys of its values that changed since the last `card.state` sent, and
    /// whether the whole set is wanted: sent once the bus is empty, with the values then.
    cards_pending: HashMap<Uuid, (BTreeSet<String>, bool)>,
}

/// Compresses one frame into the connection's stream and ends it with a sync flush, so the
/// client can inflate it at once. `\n` ends the JSON: serde_json's compact output has no raw
/// newline (one inside a string is escaped), so the client splits the inflated text on it.
fn deflate_frame(z: &mut Compress, json: &str) -> Result<Vec<u8>, flate2::CompressError> {
    let mut input = Vec::with_capacity(json.len() + 1);
    input.extend_from_slice(json.as_bytes());
    input.push(b'\n');
    let start = z.total_in();
    let mut out = Vec::with_capacity(input.len() / 2 + 64);
    loop {
        // `compress_vec` writes into the spare capacity only.
        if out.len() == out.capacity() {
            out.reserve(4096);
        }
        let used = (z.total_in() - start) as usize;
        z.compress_vec(&input[used..], &mut out, FlushCompress::Sync)?;
        // The flush is complete once all input is taken and the output did not fill up.
        if (z.total_in() - start) as usize == input.len() && out.len() < out.capacity() {
            return Ok(out);
        }
    }
}

async fn run(
    app: AppState,
    user: CurrentUser,
    socket: WebSocket,
    deflate: Option<Compress>,
    native: bool,
) {
    let mut rx = app.bus.subscribe();
    let mut ping = tokio::time::interval(app.config.timing.heartbeat);
    ping.tick().await;
    let mut c = Client {
        app: app.clone(),
        user,
        id: Uuid::new_v4(),
        socket,
        subs: HashMap::new(),
        live_from: HashMap::new(),
        summary: false,
        deflate,
        native,
        cards_pending: HashMap::new(),
    };
    loop {
        let ok = tokio::select! {
            _ = ping.tick() => c.socket.send(Message::Ping(Default::default())).await.is_ok(),
            m = c.socket.recv() => match m {
                Some(Ok(Message::Text(t))) => c.on_frame(t.as_str()).await,
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => false,
                Some(Ok(_)) => true,
            },
            n = rx.recv() => match n {
                Ok(n) => c.on_notice(&n).await,
                Err(RecvError::Lagged(_)) => c.resync().await,
                Err(RecvError::Closed) => false,
            },
        };
        // The values of a live card are sent when nothing else waits on the bus: a client slower
        // than a card gets fewer frames, never stale ones.
        if !ok || (!c.cards_pending.is_empty() && rx.is_empty() && !c.flush_cards().await) {
            break;
        }
    }
    for sid in c.subs.keys() {
        app.watch(c.user.id, *sid, false, c.native);
    }
    crate::prepared::leave(&app, c.user.id, c.id).await;
}

impl Client {
    async fn send(&mut self, f: ServerFrame) -> bool {
        let text = match serde_json::to_string(&f) {
            Ok(t) => t,
            Err(e) => {
                tracing::error!(error = %e, "serialize client frame");
                return true;
            }
        };
        let message = match self.deflate.as_mut() {
            Some(z) => match deflate_frame(z, &text) {
                Ok(bytes) => Message::Binary(bytes.into()),
                // The stream is in an unknown state: the client reconnects with a new one.
                Err(e) => {
                    tracing::error!(error = %e, "compress client frame");
                    return false;
                }
            },
            None => Message::Text(text.into()),
        };
        self.socket.send(message).await.is_ok()
    }

    async fn error(&mut self, code: &str, message: &str, session_id: Option<Uuid>) -> bool {
        self.send(ServerFrame::Error {
            code: code.into(),
            message: message.into(),
            session_id,
        })
        .await
    }

    async fn on_frame(&mut self, text: &str) -> bool {
        let f: ClientFrame = match serde_json::from_str(text) {
            Ok(f) => f,
            Err(e) => return self.error("invalid_frame", &e.to_string(), None).await,
        };
        match f {
            ClientFrame::Ping {} => self.send(ServerFrame::Pong {}).await,
            ClientFrame::Subscribe {
                session_id,
                after_seq,
            } => {
                match db::session(&self.app.db, session_id).await {
                    Ok(Some(s)) if s.owner_id == self.user.id => {}
                    Ok(_) => {
                        return self
                            .error("not_found", "unknown session", Some(session_id))
                            .await
                    }
                    Err(e) => {
                        tracing::error!(error = %e, "subscribe");
                        return self
                            .error("internal", "internal error", Some(session_id))
                            .await;
                    }
                }
                let after = i64::try_from(after_seq.unwrap_or(0)).unwrap_or(i64::MAX);
                if self.subs.insert(session_id, after).is_none() {
                    self.app.watch(self.user.id, session_id, true, self.native);
                }
                if !self.backfill(session_id).await {
                    return false;
                }
                // After the backfill: the text is ended before its `agent.message` is stored.
                let (texts, next) = self.app.live_text(session_id);
                self.live_from.insert(session_id, next);
                for event in texts {
                    if !self.send(ServerFrame::Event { event }).await {
                        return false;
                    }
                }
                if let Some(event) = self.app.live_agents(session_id) {
                    if !self.send(ServerFrame::Event { event }).await {
                        return false;
                    }
                }
                if !self.send_schedules(session_id, false).await {
                    return false;
                }
                if !self.send_tasks(session_id, after).await {
                    return false;
                }
                let last_seq = self.subs[&session_id].max(0) as u64;
                self.send(ServerFrame::Subscribed {
                    session_id,
                    last_seq,
                })
                .await
            }
            ClientFrame::Unsubscribe { session_id } => {
                self.live_from.remove(&session_id);
                if self.subs.remove(&session_id).is_some() {
                    self.app.watch(self.user.id, session_id, false, self.native);
                }
                true
            }
            ClientFrame::PrepareSession {
                project_id,
                session,
            } => {
                crate::prepared::prepare(&self.app, &self.user, self.id, project_id, *session)
                    .await;
                true
            }
            ClientFrame::UnprepareSession {} => {
                crate::prepared::leave(&self.app, self.user.id, self.id).await;
                true
            }
            ClientFrame::SubscribeSummary {} => {
                self.summary = true;
                self.send_summary().await
            }
        }
    }

    /// Send stored events after the last sent `seq` of a subscription.
    async fn backfill(&mut self, session_id: Uuid) -> bool {
        loop {
            let Some(&after) = self.subs.get(&session_id) else {
                return true;
            };
            let page = match db::events_after(
                &self.app.db,
                session_id,
                after,
                BACKFILL_PAGE,
                db::Withdrawn::Included,
            )
            .await
            {
                Ok(rows) => db::events_for_clients(&self.app.db, &rows)
                    .await
                    .map(|events| (rows, events)),
                Err(e) => Err(e),
            };
            let (rows, events) = match page {
                Ok(p) => p,
                Err(e) => {
                    // No session in the frame: an error that names one is the client's answer to
                    // a refused `subscribe` (SPEC §6), and a backfill runs on a gap and after a
                    // lagged bus too.
                    tracing::error!(error = %e, %session_id, "backfill");
                    return self.error("internal", "internal error", None).await;
                }
            };
            let n = rows.len() as i64;
            for (r, event) in rows.iter().zip(events) {
                if !self.send(ServerFrame::Event { event }).await {
                    return false;
                }
                self.subs.insert(session_id, r.seq);
            }
            if n < BACKFILL_PAGE {
                return true;
            }
        }
    }

    async fn on_notice(&mut self, n: &Notice) -> bool {
        match n {
            Notice::Event {
                session_id,
                seq,
                event,
            } => {
                let Some(&last) = self.subs.get(session_id) else {
                    return true;
                };
                match *seq {
                    seq if seq <= last => true,
                    seq if seq == last + 1 => {
                        self.subs.insert(*session_id, seq);
                        self.send(ServerFrame::Event {
                            event: event.clone(),
                        })
                        .await
                    }
                    // A gap: notices of concurrent writers can arrive out of order.
                    _ => self.backfill(*session_id).await,
                }
            }
            Notice::Delta {
                session_id,
                at,
                event,
            } => match self.live_from.get(session_id) {
                // Before it: in the text sent on subscribe.
                Some(from) if at >= from => {
                    self.send(ServerFrame::Event {
                        event: event.clone(),
                    })
                    .await
                }
                _ => true,
            },
            Notice::Live { session_id, event } => {
                if !self.subs.contains_key(session_id) {
                    return true;
                }
                self.send(ServerFrame::Event {
                    event: event.clone(),
                })
                .await
            }
            Notice::Resent {
                session_id,
                seq,
                event,
            } => match self.subs.get(session_id) {
                // A later backfill sends the event with the field anyway.
                Some(&last) if *seq <= last => {
                    self.send(ServerFrame::Event {
                        event: event.clone(),
                    })
                    .await
                }
                _ => true,
            },
            Notice::Delivery { session_id, .. } => {
                if !self.subs.contains_key(session_id) {
                    return true;
                }
                match delivery::delivery_frame(n) {
                    Some(f) => self.send(f).await,
                    None => true,
                }
            }
            Notice::RequestsChanged { owner_id } => {
                if !self.summary || *owner_id != self.user.id {
                    return true;
                }
                self.send_requests().await
            }
            Notice::CardsChanged { owner_id } => {
                if !self.summary || *owner_id != self.user.id {
                    return true;
                }
                self.send_cards().await
            }
            Notice::CardValues {
                card_id,
                owner_id,
                keys,
                full,
            } => {
                if self.summary && *owner_id == self.user.id {
                    let p = self.cards_pending.entry(*card_id).or_default();
                    p.0.extend(keys.iter().cloned());
                    p.1 |= *full;
                }
                true
            }
            Notice::SessionChanged { session_id } => {
                if !self.summary {
                    return true;
                }
                let moves = crate::transfers::moves(&self.app);
                let row = match db::session(&self.app.db, *session_id).await {
                    Ok(Some(s)) if s.owner_id == self.user.id => s,
                    _ => return true,
                };
                // The summary carries no command_info: built as in a list.
                match state::views(&self.app, self.user.id, &moves, vec![row])
                    .await
                    .map(|mut v| v.pop())
                {
                    Ok(Some(v)) => {
                        self.send(ServerFrame::SessionSummary {
                            session: Box::new(v.summary()),
                        })
                        .await
                    }
                    _ => true,
                }
            }
        }
    }

    async fn send_summary(&mut self) -> bool {
        let moves = crate::transfers::moves(&self.app);
        let views = match db::sessions_of_owner(&self.app.db, self.user.id).await {
            Ok(rows) => state::views(&self.app, self.user.id, &moves, rows).await,
            Err(e) => Err(e),
        };
        match views {
            Ok(v) => {
                let sessions = v.iter().map(|v| v.summary()).collect();
                self.send(ServerFrame::Summary { sessions }).await
                    && self.send_requests().await
                    && self.send_cards().await
            }
            Err(e) => {
                tracing::error!(error = %e, "summary");
                self.error("internal", "internal error", None).await
            }
        }
    }

    /// Every open request of the user (SPEC §6 `requests`).
    async fn send_requests(&mut self) -> bool {
        match requests::open_of(&self.app, self.user.id).await {
            Ok(requests) => self.send(ServerFrame::Requests { requests }).await,
            Err(e) => {
                tracing::error!(error = %e, "requests");
                self.error("internal", "internal error", None).await
            }
        }
    }

    /// Every live card of the user, whole (SPEC 0.313 `cards`); what waited to be sent of their
    /// values is in it.
    async fn send_cards(&mut self) -> bool {
        self.cards_pending.clear();
        match crate::cards::live_of(&self.app, self.user.id).await {
            Ok(cards) => self.send(ServerFrame::Cards { cards }).await,
            Err(e) => {
                tracing::error!(error = %e, "cards");
                self.error("internal", "internal error", None).await
            }
        }
    }

    /// The `card.state` frames of the cards whose values changed, each with the values now.
    async fn flush_cards(&mut self) -> bool {
        for (card_id, (keys, full)) in std::mem::take(&mut self.cards_pending) {
            let keys: Vec<String> = keys.into_iter().collect();
            let values = crate::cards::values_for(&self.app, card_id, &keys, full);
            if !self
                .send(ServerFrame::CardState {
                    card_id,
                    values,
                    full,
                })
                .await
            {
                return false;
            }
        }
        true
    }

    /// The session's `schedules.live`, from the database; an empty one only when
    /// `even_empty`: a new subscription has no list to clear, one that lost events has.
    async fn send_schedules(&mut self, session_id: Uuid, even_empty: bool) -> bool {
        match crate::schedules::live_event(&self.app, session_id).await {
            Ok(event) if !even_empty && event["payload"]["schedules"] == serde_json::json!([]) => {
                true
            }
            Ok(event) => self.send(ServerFrame::Event { event }).await,
            Err(e) => {
                tracing::error!(error = %e, "schedules.live");
                self.error("internal", "internal error", None).await
            }
        }
    }

    /// The session's latest stored `tasks` event, when the backfill after `after` did not send
    /// it: it is not newer than `after`, so a client that loaded only the newest page of history
    /// may not have it.
    async fn send_tasks(&mut self, session_id: Uuid, after: i64) -> bool {
        match db::latest_tasks_event(&self.app.db, session_id).await {
            Ok(Some(row)) if row.seq <= after => {
                self.send(ServerFrame::Event {
                    event: row.to_json(),
                })
                .await
            }
            Ok(_) => true,
            Err(e) => {
                tracing::error!(error = %e, "tasks");
                self.error("internal", "internal error", None).await
            }
        }
    }

    /// The bus overflowed: catch up every subscription from the database.
    async fn resync(&mut self) -> bool {
        let ids: Vec<Uuid> = self.subs.keys().copied().collect();
        for id in ids {
            if !self.backfill(id).await {
                return false;
            }
            // A `subagents.live` lost with the overflow; an empty one when none is kept, as
            // the one that dropped it may have been lost.
            let event = self
                .app
                .live_agents(id)
                .unwrap_or_else(|| crate::app::no_live_agents(id));
            if !self.send(ServerFrame::Event { event }).await {
                return false;
            }
            if !self.send_schedules(id, true).await {
                return false;
            }
        }
        !self.summary || self.send_summary().await
    }
}
