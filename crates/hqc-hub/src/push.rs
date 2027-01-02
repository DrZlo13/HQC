//! Web Push (SPEC §16): VAPID-signed, aes128gcm-encrypted notifications on
//! `approval.request`, `clarify.request`, the final `agent.message` and undelivered input,
//! unless the user has a live WebSocket subscription to that session. A request given to an
//! approver session pushes nothing, nor does the approver's own turn on it; the owner hears of the
//! request when it is handed over (`approval.handover`) and when the approver stopped the session
//! (SPEC 0.300). The user chooses which of the three kinds ([`Notice`]) go out. The body is
//! [`PushMessage`]; `client/public/sw.js` shows it.

use std::{future::Future, pin::Pin, sync::Arc, time::Duration};

use hqc_proto::{api::PushMessage, event::EventKind};
use serde_json::Value;
use uuid::Uuid;
use web_push::{
    ContentEncoding, PartialVapidSignatureBuilder, SubscriptionInfo, VapidSignatureBuilder,
    WebPushMessageBuilder,
};

use crate::{
    app::AppState,
    config::VapidConfig,
    db::{self, EventRow, PushSubRow, SessionRow},
};

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

#[derive(Debug)]
pub enum PushError {
    /// The subscription is gone (404 / 410): delete it.
    Gone,
    Other(String),
}

pub trait PushSender: Send + Sync {
    /// The VAPID public key clients subscribe with, if push is configured.
    fn public_key(&self) -> Option<String>;
    fn send<'a>(
        &'a self,
        sub: &'a PushSubRow,
        payload: &'a [u8],
    ) -> BoxFuture<'a, Result<(), PushError>>;
}

/// Push disabled (no VAPID keys).
pub struct NoPush;

impl PushSender for NoPush {
    fn public_key(&self) -> Option<String> {
        None
    }
    fn send<'a>(&'a self, _: &'a PushSubRow, _: &'a [u8]) -> BoxFuture<'a, Result<(), PushError>> {
        Box::pin(async { Ok(()) })
    }
}

pub struct WebPush {
    vapid: PartialVapidSignatureBuilder,
    public_key: String,
    subject: String,
    http: reqwest::Client,
}

impl WebPush {
    pub fn new(c: &VapidConfig) -> anyhow::Result<Self> {
        let vapid = VapidSignatureBuilder::from_base64_no_sub(c.private_key.trim())
            .map_err(|e| anyhow::anyhow!("HQC_VAPID_PRIVATE: {e}"))?;
        Ok(Self {
            vapid,
            public_key: c.public_key.trim().to_string(),
            subject: c.subject.clone(),
            // Endpoints are checked against the push services when subscribing
            // (`api::push_endpoint_allowed`); a redirect must not lead elsewhere (SPEC §20).
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(15))
                .redirect(reqwest::redirect::Policy::none())
                .build()?,
        })
    }
}

impl PushSender for WebPush {
    fn public_key(&self) -> Option<String> {
        Some(self.public_key.clone())
    }

    fn send<'a>(
        &'a self,
        sub: &'a PushSubRow,
        payload: &'a [u8],
    ) -> BoxFuture<'a, Result<(), PushError>> {
        Box::pin(async move {
            let other = |e: &dyn std::fmt::Display| PushError::Other(e.to_string());
            let info = SubscriptionInfo::new(
                sub.endpoint.as_str(),
                sub.p256dh.as_str(),
                sub.auth.as_str(),
            );
            let mut sig = self.vapid.clone().add_sub_info(&info);
            sig.add_claim("sub", self.subject.clone());
            let sig = sig.build().map_err(|e| other(&e))?;
            let mut b = WebPushMessageBuilder::new(&info);
            b.set_payload(ContentEncoding::Aes128Gcm, payload);
            b.set_vapid_signature(sig);
            b.set_ttl(3600);
            let msg = b.build().map_err(|e| other(&e))?;
            let req = web_push::request_builder::build_request::<Vec<u8>>(msg);
            let mut rb = self.http.post(req.uri().to_string());
            for (k, v) in req.headers() {
                rb = rb.header(k.as_str(), v.as_bytes());
            }
            let resp = rb
                .body(req.into_body())
                .send()
                .await
                .map_err(|e| other(&e))?;
            match resp.status().as_u16() {
                200..=299 => Ok(()),
                404 | 410 => Err(PushError::Gone),
                s => Err(PushError::Other(format!("push service answered {s}"))),
            }
        })
    }
}

/// `s` cut to `n` characters, with `…` after a cut.
pub(crate) fn clip(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        let mut t: String = s.chars().take(n).collect();
        t.push('…');
        t
    }
}

/// What a notice tells the user of: each kind can be turned off (`PATCH /api/me`, SPEC §16).
#[derive(Clone, Copy)]
enum Notice {
    Request,
    Question,
    Finished,
}

impl Notice {
    fn wanted_by(self, u: &db::UserRow) -> bool {
        match self {
            Notice::Request => u.notify_requests,
            Notice::Question => u.notify_questions,
            Notice::Finished => u.notify_finished,
        }
    }
}

/// Decide whether a stored event is worth a push and to whom; sending is spawned.
pub fn on_event(app: &AppState, s: &SessionRow, row: &EventRow, kind: &EventKind) {
    // Nobody sees a prepared session: a start of it that fails is not the owner's to hear of.
    if s.prepared {
        return;
    }
    // The stop an approver made of the session: who, and which request (the body is made with
    // what the request was).
    let mut stopped_by = None;
    // No `notice`: a failure, which no switch turns off.
    let (notice, body) = match kind {
        // Given to an approver: not the owner's until it is handed over (the event's own payload
        // says so; the typed `kind` is what the worker sent).
        EventKind::ApprovalRequest { .. } if row.payload.get("approver").is_some() => return,
        EventKind::ApprovalRequest {
            tool, description, ..
        } => (
            Some(Notice::Request),
            format!("Approval needed: {tool} {}", clip(description, 120)),
        ),
        EventKind::ApprovalHandover { request, .. } => (
            Some(Notice::Request),
            format!(
                "Approval needed: {} {}",
                request["tool"].as_str().unwrap_or("tool"),
                clip(request["description"].as_str().unwrap_or_default(), 120)
            ),
        ),
        // An approver's denial without a text stops the session's turn (SPEC 0.300).
        EventKind::ApprovalResponse {
            by,
            stopped: true,
            approver,
            request_id,
            ..
        } if by == "approver" => {
            stopped_by = Some((
                approver
                    .as_ref()
                    .map_or_else(|| "The approver".to_string(), |a| a.address.clone()),
                request_id.clone(),
            ));
            (Some(Notice::Request), String::new())
        }
        EventKind::ClarifyRequest { questions, .. } => (
            Some(Notice::Question),
            questions
                .first()
                .map(|q| format!("Question: {}", clip(&q.text, 140)))
                .unwrap_or_else(|| "The agent has a question".into()),
        ),
        // A room's agent is not shown to the owner: its answer pushes as the post in the room
        // (SPEC §7.1.1).
        EventKind::AgentMessage {
            text,
            r#final: true,
            ..
        } if s.room_id.is_none()
            && row.payload.get("approval_turn") != Some(&Value::Bool(true)) =>
        {
            (Some(Notice::Finished), clip(text, 160))
        }
        EventKind::PeerMessage { text, .. } if s.room_mode.is_some() => {
            (Some(Notice::Finished), clip(text, 160))
        }
        EventKind::System { code, text, .. }
            if code == "agent_start_failed" || code == "input_rejected" =>
        {
            (None, clip(text, 160))
        }
        _ => return,
    };
    let request_id = match kind {
        EventKind::ApprovalRequest { request_id, .. }
        | EventKind::ApprovalHandover { request_id, .. }
        | EventKind::ClarifyRequest { request_id, .. } => Some(request_id),
        _ => None,
    };
    // A message in a room is named by its agent or its sender (SPEC §16).
    let post_author = match kind {
        EventKind::PeerMessage {
            from_session_id, ..
        } if s.room_mode.is_some() => Some(*from_session_id),
        _ => None,
    };
    let approval_like = request_id.is_some();
    // A muted session pushes only what asks the owner for something (SPEC §16): the kinds that
    // got a body above and are not a request, a handover or an approver's stop are replies,
    // posts and failures.
    let silenced_by_mute = matches!(
        kind,
        EventKind::AgentMessage { .. } | EventKind::PeerMessage { .. } | EventKind::System { .. }
    );
    if s.system && approval_like && s.worker_id.is_some_and(|w| !worker_push_due(app, w)) {
        tracing::debug!(session_id = %s.id, "worker request: push skipped, one was sent less than 10 s ago");
        return;
    }
    let request_id = request_id.cloned();
    let app = app.clone();
    let s = s.clone();
    let row = row.clone();
    let session_owner = s.owner_id;
    let session_id = s.id;
    // The owner mutes a room, not its agents' sessions: an agent's line follows its room's mute.
    let mute_target = s.room_id.unwrap_or(s.id);
    tokio::spawn(async move {
        if let Some(notice) = notice {
            match db::user_by_id(&app.db, session_owner).await {
                Ok(Some(u)) if !notice.wanted_by(&u) => return,
                Ok(_) => {}
                Err(e) => {
                    tracing::error!(%session_id, error = %e, "push: which notices the user gets")
                }
            }
        }
        if silenced_by_mute {
            match db::is_muted(&app.db, session_owner, mute_target).await {
                Ok(true) => return,
                Ok(false) => {}
                Err(e) => {
                    tracing::error!(%session_id, error = %e, "push: is the session or its room muted")
                }
            }
        }
        // A request of a session other sessions wait on (`hqc_ask`, SPEC §7.1) is answered
        // where the user waits: the click opens the top of the chain (SPEC §16).
        let waiting = if approval_like {
            crate::requests::waiting_on(&app, session_owner, session_id)
                .await
                .unwrap_or_else(|e| {
                    tracing::error!(%session_id, error = %e, "push: who waits on the request");
                    Vec::new()
                })
        } else {
            Vec::new()
        };
        let body = match stopped_by {
            Some((who, request_id)) => stop_body(&app, &s, &who, &request_id).await,
            None => body,
        };
        let body = match post_author {
            Some(a) => match db::session(&app.db, a).await {
                Ok(Some(a)) => format!("{}: {body}", a.title),
                Ok(None) => body,
                Err(e) => {
                    tracing::error!(%session_id, error = %e, "push: the post's agent");
                    body
                }
            },
            None => body,
        };
        let payload = message(&s, &row, request_id.as_deref(), body);
        let u = session_owner;
        // Web Push waits while any client shows the session; APNs only while the native app
        // itself does (SPEC §16): a web tab left open must not keep the phone quiet.
        let chained = !waiting.is_empty();
        let seen = |in_native_app: bool| {
            let watching = |sid| {
                if in_native_app {
                    app.is_watching_in_native_app(u, sid)
                } else {
                    app.is_watching(u, sid)
                }
            };
            // Watching a waiting session shows the request there (SPEC §10.1).
            watching(session_id) || (chained && waiting.iter().any(|w| watching(w.session_id)))
        };
        let (web, apns) = (!seen(false), !seen(true));
        if !web && !apns {
            return;
        }
        let mut p = payload;
        if chained {
            p["open_session_id"] = serde_json::json!(waiting.last().map(|w| w.session_id));
        }
        send_to_user(&app, u, &p, web, apns).await;
    });
}

/// What an approver's denial without a text tells the owner (SPEC 0.300): `who` stopped the
/// session, with what the request was; a background subagent's request stops no turn, so it is a
/// denial of its call.
async fn stop_body(app: &AppState, s: &SessionRow, who: &str, request_id: &str) -> String {
    let request = match db::request_by_id(&app.db, s.id, "approval", request_id).await {
        Ok(r) => r.map(|r| r.payload),
        Err(e) => {
            tracing::error!(session_id = %s.id, error = %e, "push: the request an approver stopped");
            None
        }
    };
    let Some(p) = request else {
        return format!("{who} stopped {}", s.title);
    };
    let tool = p["tool"].as_str().unwrap_or("tool");
    if let Some(sub) = p.get("subagent").filter(|v| v.is_object()) {
        return format!(
            "{who} denied {tool} of subagent \"{}\" in {}",
            sub["description"].as_str().unwrap_or_default(),
            s.title
        );
    }
    format!(
        "{who} stopped {}: {tool} {}",
        s.title,
        clip(&args_start(&p), 120)
    )
}

/// The start of what a call does, for a line: the `command` of its arguments, else their first
/// text, else the runtime's description.
fn args_start(p: &Value) -> String {
    let args: Option<Value> = p["args_preview"]
        .as_str()
        .and_then(|a| serde_json::from_str(a).ok());
    let text = args.as_ref().and_then(|a| {
        a["command"]
            .as_str()
            .or_else(|| a.as_object()?.values().find_map(Value::as_str))
    });
    text.or_else(|| p["description"].as_str())
        .unwrap_or_default()
        .lines()
        .next()
        .unwrap_or_default()
        .to_string()
}

/// A worker's own requests push at most once per this interval (SPEC §20): a worker cannot
/// flood its owner's phone.
pub const WORKER_PUSH_INTERVAL: Duration = Duration::from_secs(10);

/// Whether a request of `worker_id` may push now; counts the push if so.
fn worker_push_due(app: &AppState, worker_id: Uuid) -> bool {
    let now = tokio::time::Instant::now();
    let mut m = app.worker_pushes.lock().unwrap();
    match m.get(&worker_id) {
        Some(t) if now.duration_since(*t) < WORKER_PUSH_INTERVAL => false,
        _ => {
            m.insert(worker_id, now);
            true
        }
    }
}

/// Web Push carries at most 4096 bytes after encryption; keep the plaintext under this (and
/// room for `open_session_id`, added per user).
const MAX_PUSH_BYTES: usize = 3700;

/// The push body (SPEC §16): `{session_id, type, title, body, tag, payload}` with the
/// stored event as `payload`, left out if the message would not fit a push.
pub fn message(s: &SessionRow, row: &EventRow, request_id: Option<&str>, body: String) -> Value {
    let mut m = PushMessage {
        session_id: s.id,
        kind: row.kind.clone(),
        title: Some(s.title.clone()),
        body: Some(body),
        // One notification per request; messages of a session replace each other.
        tag: Some(match request_id {
            Some(r) => format!("{}:{r}", s.id),
            None => format!("{}:{}", s.id, row.kind),
        }),
        payload: Some(row.to_json()),
        open_session_id: None,
    };
    let size = |m: &PushMessage| serde_json::to_vec(m).map(|v| v.len()).unwrap_or(usize::MAX);
    if size(&m) > MAX_PUSH_BYTES {
        m.payload = None;
    }
    serde_json::to_value(m).unwrap_or_default()
}

async fn send_to_user(app: &AppState, user: Uuid, payload: &Value, web: bool, apns: bool) {
    if web && app.push.public_key().is_some() {
        send_web(app, user, payload).await;
    }
    if let (true, Some(sender)) = (apns, &app.apns) {
        send_apns(app, sender.as_ref(), user, payload).await;
    }
    // The Android app goes by the native rule too: the app hides a notice of the session it
    // shows, and a web tab left open must not keep the phone quiet.
    if let (true, Some(sender)) = (apns, &app.fcm) {
        send_fcm(app, sender.as_ref(), user, payload).await;
    }
}

/// The same notice over FCM to the user's Android devices (SPEC §16), sealed for each.
async fn send_fcm(app: &AppState, fcm: &dyn crate::fcm::FcmSender, user: Uuid, payload: &Value) {
    let devices = match db::fcm_devices_of(&app.db, user).await {
        Ok(d) => d,
        Err(e) => {
            tracing::error!(error = %e, "FCM devices query");
            return;
        }
    };
    let tag = payload["tag"].as_str().unwrap_or_default();
    for d in devices {
        let collapse = crate::apns::sealed_collapse_id(&d.notice_key, tag);
        let Some(data) = crate::fcm::data(payload, &d.notice_key, &collapse) else {
            tracing::warn!(%user, "FCM device has no usable notice key, skipped");
            continue;
        };
        match fcm.send(&d.token, &collapse, &data).await {
            Ok(()) => tracing::debug!(%user, "FCM push sent"),
            Err(PushError::Gone) => {
                tracing::info!(%user, "FCM device gone, deleting");
                let _ = db::delete_fcm_device(&app.db, None, &d.token).await;
            }
            Err(PushError::Other(e)) => tracing::warn!(%user, error = %e, "FCM push failed"),
        }
    }
}

async fn send_web(app: &AppState, user: Uuid, payload: &Value) {
    let subs = match db::push_subs_of(&app.db, user).await {
        Ok(s) => s,
        Err(e) => {
            tracing::error!(error = %e, "push subscriptions query");
            return;
        }
    };
    let bytes = payload.to_string().into_bytes();
    for sub in subs {
        match app.push.send(&sub, &bytes).await {
            Ok(()) => tracing::debug!(%user, "push sent"),
            Err(PushError::Gone) => {
                tracing::info!(%user, "push subscription gone, deleting");
                let _ = db::delete_push_sub(&app.db, None, &sub.endpoint).await;
            }
            Err(PushError::Other(e)) => tracing::warn!(%user, error = %e, "push failed"),
        }
    }
}

/// The same notice over APNs to the user's Apple devices (SPEC §16).
async fn send_apns(
    app: &AppState,
    apns: &dyn crate::apns::ApnsSender,
    user: Uuid,
    payload: &Value,
) {
    let devices = match db::apns_devices_of(&app.db, user).await {
        Ok(d) => d,
        Err(e) => {
            tracing::error!(error = %e, "APNs devices query");
            return;
        }
    };
    if devices.is_empty() {
        return;
    }
    let tag = payload["tag"].as_str().unwrap_or_default();
    for d in devices {
        // Sealed for each device with its own key (SPEC 0.305): the content, and the collapse
        // id, whose tag names the session. A device never gets a notice in the clear.
        let collapse = crate::apns::sealed_collapse_id(&d.notice_key, tag);
        let Some(bytes) = crate::apns::payload(payload, &d.notice_key) else {
            tracing::warn!(%user, "APNs device has no usable notice key, skipped");
            continue;
        };
        match apns.send(&d.token, d.sandbox, &collapse, &bytes).await {
            Ok(()) => tracing::debug!(%user, "APNs push sent"),
            Err(PushError::Gone) => {
                tracing::info!(%user, "APNs device gone, deleting");
                let _ = db::delete_apns_device(&app.db, None, &d.token).await;
            }
            Err(PushError::Other(e)) => tracing::warn!(%user, error = %e, "APNs push failed"),
        }
    }
}

pub fn from_config(c: Option<&VapidConfig>) -> anyhow::Result<Arc<dyn PushSender>> {
    Ok(match c {
        Some(c) => Arc::new(WebPush::new(c)?),
        None => {
            tracing::warn!("HQC_VAPID_* not set: Web Push disabled");
            Arc::new(NoPush)
        }
    })
}
