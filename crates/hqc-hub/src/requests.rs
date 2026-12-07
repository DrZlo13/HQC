//! Open `approval` / `clarify` requests (SPEC §3 PendingRequest, §10.1).
//!
//! An answer closes the request (first answer wins), is stored as an event, and its frame
//! is kept in `pending_requests.result` until the worker acknowledges it, so an answer given
//! while the worker is offline reaches it after `hello`.
//!
//! A cancellation by the hub (timeout, stop, archive, worker restart) writes
//! `approval.cancel` and sends `approval.response` with the `canonical: deny` option; for
//! clarify it writes `clarify.cancel` and sends `clarify.response` with empty `answers`
//! (SPEC §5.3).
//!
//! A request given to an approver session (SPEC 0.300, [`crate::approver`]) is the owner's only
//! once [`hand_over`] took it back; until then the owner's lists leave it out.
//!
//! A worker's own request (`worker.approval.request`, kind `worker_approval`, SPEC §10.2)
//! lives in its service session: `approval.request` with the options `once` / `deny`, the
//! answer or the hub's cancellation goes back as `worker.approval.response`.
//!
//! An agent's `hqc_card` that needs the owner (kind `card`, SPEC §7, §10.1) lives in the calling
//! session as `hqc_publish` does; the worker owner answers it ([`crate::cards`]). So does an
//! `hqc_api` change (kind `api`, SPEC 0.314, [`crate::agent_api`]).
//!
//! An agent's `hqc_move` that needs the owner (kind `move`, SPEC §7, §10.1) lives in the
//! calling session: `approval.request` with the options `once` / `deny`; the session owner
//! answers it, the call gets the outcome as its `mcp.result` ([`crate::moves`]).
//!
//! A move after the transcript into another environment (kind `follow`, SPEC §9.2) is asked
//! the same way and answered by the session owner; no call waits for it, so no frame goes
//! anywhere, and an allowed one moves the session at once ([`crate::mirror::allowed`]).

use std::collections::{BTreeMap, HashMap};

use chrono::Utc;
use hqc_proto::{
    api::{OpenRequest, WaitingSession},
    event::{
        ApprovalOption, CancelReason, ClarifyAction, ClarifyAnswer, HandoverWhy,
        OPTION_SERVER_ALWAYS,
    },
    frame::{worker_approval, WorkerApprovalRequest},
};
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::{
    app::AppState,
    auth::CurrentUser,
    db::{self, PendingRow, SessionRow},
    error::{ApiError, ApiResult},
    events::{self, user_author},
    worker_ws::{Reply, StartState},
};

#[derive(Debug, Deserialize)]
pub struct AnswerBody {
    pub option_id: Option<String>,
    pub answers: Option<BTreeMap<String, ClarifyAnswer>>,
    /// Text instead of the call (T26): only with a deny option of an in-session approval.
    pub message: Option<String>,
    /// The person's choice on an MCP server's clarify request (SPEC §6, since 0.180).
    pub action: Option<ClarifyAction>,
}

/// Longest `message` of an approval answer, in bytes.
pub const MAX_ANSWER_MESSAGE: usize = 16 * 1024;

/// The `message` of an approval answer, checked: only with a `deny`/`deny_always` option,
/// not blank, not over [`MAX_ANSWER_MESSAGE`]; NUL replaced (SPEC §4).
pub(crate) fn answer_message(
    message: Option<String>,
    option: &ApprovalOption,
) -> Result<Option<String>, ApiError> {
    use hqc_proto::event::ApprovalCanonical::{Deny, DenyAlways};
    let Some(m) = message else { return Ok(None) };
    if !matches!(option.canonical, Deny | DenyAlways) {
        return Err(ApiError::BadRequest(
            "message goes only with a deny option".into(),
        ));
    }
    if m.trim().is_empty() {
        return Err(ApiError::BadRequest("message must not be blank".into()));
    }
    if m.len() > MAX_ANSWER_MESSAGE {
        return Err(ApiError::BadRequest(format!(
            "message is over {MAX_ANSWER_MESSAGE} bytes"
        )));
    }
    Ok(Some(hqc_proto::replace_nul(&m).into_owned()))
}

pub(crate) fn options(payload: &Value) -> Vec<ApprovalOption> {
    payload
        .get("options")
        .and_then(|o| serde_json::from_value(o.clone()).ok())
        .unwrap_or_default()
}

/// The option that closes the request in the runtime when the hub cancels it.
fn deny_option(payload: &Value) -> Option<String> {
    use hqc_proto::event::ApprovalCanonical::{Deny, DenyAlways};
    let opts = options(payload);
    opts.iter()
        .find(|o| o.canonical == Deny)
        .or_else(|| opts.iter().find(|o| o.canonical == DenyAlways))
        .map(|o| o.id.clone())
}

/// The owner of the session's worker, `None` without one: who answers its approvals and an MCP
/// server's request (SPEC §10.1, §11).
async fn worker_owner(app: &AppState, s: &SessionRow) -> ApiResult<Option<Uuid>> {
    Ok(match s.worker_id {
        Some(w) => db::worker(&app.db, w).await?.map(|w| w.owner_id),
        None => None,
    })
}

/// `POST /api/sessions/{id}/requests/{request_id}`.
pub async fn answer(
    app: &AppState,
    user: &CurrentUser,
    s: &SessionRow,
    request_id: &str,
    body: AnswerBody,
) -> ApiResult<EventRowOut> {
    let Some(p) = db::find_open_request(&app.db, s.id, request_id).await? else {
        return Err(if db::request_exists(&app.db, s.id, request_id).await? {
            ApiError::Conflict("request_closed", "the request is already closed".into())
        } else {
            ApiError::NotFound
        });
    };
    let (frame, ev_type, ev_payload) = match p.kind.as_str() {
        "approval" => {
            // Approvals go to the worker owner only (SPEC §10.1, §11).
            if worker_owner(app, s).await? != Some(user.id) {
                return Err(ApiError::Forbidden(
                    "only the worker owner answers approvals".into(),
                ));
            }
            let option_id = body
                .option_id
                .ok_or_else(|| ApiError::BadRequest("option_id is required".into()))?;
            let Some(option) = options(&p.payload).into_iter().find(|o| o.id == option_id) else {
                return Err(ApiError::BadRequest(format!(
                    "unknown option `{option_id}`"
                )));
            };
            let message = answer_message(body.message, &option)?;
            // The folder rule is stored before the answer goes on: a rule the hub did not
            // store would leave the owner asked again.
            if option_id == OPTION_SERVER_ALWAYS {
                let tool = p.payload["tool"].as_str().unwrap_or_default();
                crate::rules::allow_server(app, user, s, tool).await?;
            }
            let mut frame =
                json!({"session_id": s.id, "request_id": request_id, "option_id": option_id});
            let mut event = json!({"request_id": request_id, "option_id": option_id, "by": user.id.to_string()});
            if let Some(m) = message {
                frame["message"] = json!(m);
                event["message"] = json!(m);
            }
            (
                Some(json!({"type": "approval.response", "payload": frame})),
                "approval.response",
                event,
            )
        }
        kind @ ("move" | crate::mirror::FOLLOW | "publish" | "card" | "api") => {
            let publish = kind == crate::publish::KIND;
            let card = kind == crate::cards::KIND;
            let api = kind == crate::agent_api::KIND;
            if body.message.is_some() {
                return Err(ApiError::BadRequest(format!(
                    "a {} request takes no message",
                    if publish || card || api { kind } else { "move" }
                )));
            }
            // Only the session owner, whose session moves or whose files go public (SPEC §7,
            // §9.2, §10.1); a card runs a command on the worker's machine: its owner, and so does
            // an `hqc_api` call, which an agent may make only on its own owner's worker.
            if card || api {
                if worker_owner(app, s).await? != Some(user.id) {
                    return Err(ApiError::Forbidden(format!(
                        "only the worker owner answers a {} request",
                        if card { "live card's" } else { "hqc_api" }
                    )));
                }
            } else if s.owner_id != user.id {
                return Err(ApiError::Forbidden(if publish {
                    "only the session owner answers a publication from it".into()
                } else {
                    "only the session owner answers a move of it".into()
                }));
            }
            let option_id = body
                .option_id
                .ok_or_else(|| ApiError::BadRequest("option_id is required".into()))?;
            if !options(&p.payload).iter().any(|o| o.id == option_id) {
                return Err(ApiError::BadRequest(format!(
                    "unknown option `{option_id}`"
                )));
            }
            // Allowed, the result is known once the session moved or the artifact is
            // published: none here. A follow has no call to answer.
            let denied = if publish {
                crate::publish::denied
            } else if card {
                crate::cards::denied
            } else if api {
                crate::agent_api::denied
            } else {
                crate::moves::denied
            };
            (
                (kind != crate::mirror::FOLLOW && option_id != worker_approval::ONCE)
                    .then(|| denied(request_id)),
                "approval.response",
                json!({"request_id": request_id, "option_id": option_id, "by": user.id.to_string()}),
            )
        }
        // An `hqc_secret` (SPEC 0.147): declined here; given by `POST .../secrets`.
        crate::secrets::KIND => {
            if body.message.is_some() || body.answers.is_some() {
                return Err(ApiError::BadRequest(
                    "a request for a secret is declined here; give it with POST /api/sessions/{id}/secrets".into(),
                ));
            }
            if s.owner_id != user.id {
                return Err(ApiError::Forbidden(
                    "only the session owner answers a request for a secret".into(),
                ));
            }
            match body.option_id.as_deref() {
                Some(worker_approval::DENY) => {}
                _ => {
                    return Err(ApiError::BadRequest(
                        "option_id is deny; give the secret with POST /api/sessions/{id}/secrets"
                            .into(),
                    ))
                }
            }
            (
                Some(crate::secrets::declined(request_id)),
                "approval.response",
                json!({"request_id": request_id, "option_id": worker_approval::DENY, "by": user.id.to_string()}),
            )
        }
        "worker_approval" => {
            if body.message.is_some() {
                return Err(ApiError::BadRequest(
                    "a worker request takes no message".into(),
                ));
            }
            // Only the owner of the worker that asks (SPEC §10.2).
            let owner = match p.worker_id {
                Some(w) => db::worker(&app.db, w).await?.map(|w| w.owner_id),
                None => None,
            };
            if owner != Some(user.id) {
                return Err(ApiError::Forbidden(
                    "only the worker owner answers its requests".into(),
                ));
            }
            let option_id = body
                .option_id
                .ok_or_else(|| ApiError::BadRequest("option_id is required".into()))?;
            if !options(&p.payload).iter().any(|o| o.id == option_id) {
                return Err(ApiError::BadRequest(format!(
                    "unknown option `{option_id}`"
                )));
            }
            (
                Some(worker_response(request_id, &option_id)),
                "approval.response",
                json!({"request_id": request_id, "option_id": option_id, "by": user.id.to_string()}),
            )
        }
        "clarify" => {
            // An MCP server runs with the worker owner's credentials: only the worker owner
            // answers its request; the agent's own question, anyone with `write` (SPEC §10.1, §11).
            let from_server = p.payload.get("server").is_some_and(|v| !v.is_null());
            if from_server && worker_owner(app, s).await? != Some(user.id) {
                return Err(ApiError::Forbidden(
                    "only the worker owner answers an MCP server's request".into(),
                ));
            }
            if body.message.is_some() {
                return Err(ApiError::BadRequest(
                    "a clarify request takes answers, not a message".into(),
                ));
            }
            // `action` only on an MCP server's request, which `accept` answers with no answers
            // too, and `decline` with none (SPEC §6).
            let action = match body.action {
                None => None,
                Some(_) if !from_server => {
                    return Err(ApiError::BadRequest(
                        "action goes only with an MCP server's request".into(),
                    ));
                }
                Some(ClarifyAction::Unknown) => {
                    return Err(ApiError::BadRequest("unknown action".into()));
                }
                Some(a) => Some(a),
            };
            let answers = match (action, body.answers) {
                (None, None) => {
                    return Err(ApiError::BadRequest("answers is required".into()));
                }
                (Some(ClarifyAction::Decline), Some(a)) if !a.is_empty() => {
                    return Err(ApiError::BadRequest(
                        "a declined request takes no answers".into(),
                    ));
                }
                (_, a) => a.unwrap_or_default(),
            };
            // Empty answers without `action` mean "cancelled by the hub" on the wire (SPEC §5.3).
            if answers.is_empty() && action.is_none() {
                return Err(ApiError::BadRequest("answers must not be empty".into()));
            }
            let mut answers = serde_json::to_value(answers).map_err(anyhow::Error::from)?;
            hqc_proto::replace_nul_json(&mut answers);
            let mut frame =
                json!({"session_id": s.id, "request_id": request_id, "answers": answers});
            // An MCP server's form may ask for a token: its answers go to the worker only, the
            // history keeps that it was answered (#129, SPEC 0.246).
            let kept = if from_server {
                json!({})
            } else {
                answers.clone()
            };
            let mut event = json!({"request_id": request_id, "answers": kept});
            if let Some(a) = action {
                frame["action"] = json!(a);
                event["action"] = json!(a);
            }
            (
                Some(json!({"type": "clarify.response", "payload": frame})),
                "clarify.response",
                event,
            )
        }
        _ => return Err(ApiError::NotFound),
    };
    let once = ev_payload["option_id"] == worker_approval::ONCE;
    // An allowed move, publication, card or API call is closed with the owner's mark: only a
    // marked request is carried out after a restart (an API call is not, [`crate::agent_api`]).
    let closed = if once
        && (p.kind == crate::moves::KIND
            || p.kind == crate::publish::KIND
            || p.kind == crate::cards::KIND
            || p.kind == crate::agent_api::KIND)
    {
        db::close_allowed(&app.db, p.id, user.id).await?
    } else {
        db::close_request(&app.db, p.id, frame.as_ref()).await?
    };
    if !closed {
        return Err(ApiError::Conflict(
            "request_closed",
            "the request is already closed".into(),
        ));
    }
    let row = events::store_hub_event(
        app,
        s,
        user_author(user.id),
        ev_type,
        ev_payload,
        None,
        None,
    )
    .await?;
    match frame {
        Some(frame) => {
            deliver_result(
                app,
                &PendingRow {
                    result: Some(frame),
                    ..p
                },
            )
            .await
        }
        // A follow of the transcript: nobody's call waits; allowed, the session moves now.
        None if p.kind == crate::mirror::FOLLOW => {
            if once {
                crate::mirror::allowed(app, p);
            }
        }
        // An allowed move, publication, card or API call: the hub carries it out now and answers
        // the call then.
        None if p.kind == crate::publish::KIND => crate::publish::allowed(app, p),
        None if p.kind == crate::cards::KIND => crate::cards::allowed(app, p),
        None if p.kind == crate::agent_api::KIND => crate::agent_api::allowed(app, p),
        None => crate::moves::allowed(app, p),
    }
    Ok(EventRowOut {
        event_id: row.event_id,
        seq: row.seq,
    })
}

#[derive(Debug, serde::Serialize)]
pub struct EventRowOut {
    pub event_id: Uuid,
    pub seq: i64,
}

/// Close an open request on the hub's initiative.
pub async fn cancel(app: &AppState, p: &PendingRow, reason: CancelReason) -> anyhow::Result<()> {
    cancel_inner(app, p, reason, true).await
}

/// Close an open request that no runtime holds any more (the worker restarted): the
/// cancel event is written, no frame goes to the worker.
pub async fn cancel_without_frame(
    app: &AppState,
    p: &PendingRow,
    reason: CancelReason,
) -> anyhow::Result<()> {
    cancel_inner(app, p, reason, false).await
}

async fn cancel_inner(
    app: &AppState,
    p: &PendingRow,
    reason: CancelReason,
    with_frame: bool,
) -> anyhow::Result<()> {
    let Some(s) = db::session(&app.db, p.session_id).await? else {
        return Ok(());
    };
    let ev_type = match p.kind.as_str() {
        "approval"
        | "worker_approval"
        | "move"
        | "publish"
        | crate::cards::KIND
        | crate::agent_api::KIND
        | crate::secrets::KIND => "approval.cancel",
        "clarify" => "clarify.cancel",
        _ => return Ok(()),
    };
    if !with_frame {
        if !db::close_request(&app.db, p.id, None).await? {
            return Ok(());
        }
        events::store_hub_event(
            app,
            &s,
            json!({"kind": "system"}),
            ev_type,
            json!({"request_id": p.request_id, "reason": reason}),
            None,
            None,
        )
        .await?;
        return Ok(());
    }
    let frame = match p.kind.as_str() {
        "approval" => deny_option(&p.payload).map(|option_id| {
            json!({"type": "approval.response",
                   "payload": {"session_id": s.id, "request_id": p.request_id, "option_id": option_id}})
        }),
        "worker_approval" => Some(worker_response(&p.request_id, worker_approval::DENY)),
        "move" => Some(crate::moves::cancelled(&p.request_id, reason)),
        crate::secrets::KIND => Some(crate::secrets::cancelled(&p.request_id, reason)),
        "publish" => Some(crate::publish::cancelled(&p.request_id, reason)),
        crate::cards::KIND => Some(crate::cards::cancelled(&p.request_id, reason)),
        crate::agent_api::KIND => Some(crate::agent_api::cancelled(&p.request_id, reason)),
        _ => Some(json!({"type": "clarify.response",
                         "payload": {"session_id": s.id, "request_id": p.request_id, "answers": {}}})),
    };
    if frame.is_none() {
        tracing::warn!(session_id = %s.id, request_id = %p.request_id, "approval without a deny option: cancelled without a frame");
    }
    if !db::close_request(&app.db, p.id, frame.as_ref()).await? {
        return Ok(());
    }
    events::store_hub_event(
        app,
        &s,
        json!({"kind": "system"}),
        ev_type,
        json!({"request_id": p.request_id, "reason": reason}),
        None,
        None,
    )
    .await?;
    if frame.is_some() {
        deliver_result(
            app,
            &PendingRow {
                result: frame,
                ..p.clone()
            },
        )
        .await;
    }
    Ok(())
}

pub async fn cancel_open_of_session(
    app: &AppState,
    session_id: Uuid,
    reason: CancelReason,
) -> anyhow::Result<()> {
    for p in db::open_requests_of_session(&app.db, session_id).await? {
        cancel(app, &p, reason).await?;
    }
    Ok(())
}

/// `auto_approve`: answer with the first `canonical: once` option, `by: auto` (SPEC §10.1);
/// only the runtime's own approvals, never a move of the session or a publication (SPEC §7)
/// nor one only a person may answer (`human_only`).
pub async fn auto_approve(app: &AppState, s: &SessionRow, request_id: &str) -> anyhow::Result<()> {
    let Some(p) = db::find_open_request(&app.db, s.id, request_id)
        .await?
        .filter(|p| p.kind == "approval" && p.payload["human_only"] != true)
    else {
        return Ok(());
    };
    let Some(opt) = options(&p.payload)
        .into_iter()
        .find(|o| o.canonical == hqc_proto::event::ApprovalCanonical::Once)
    else {
        return Ok(());
    };
    let frame = json!({"type": "approval.response",
                       "payload": {"session_id": s.id, "request_id": request_id, "option_id": opt.id}});
    if !db::close_request(&app.db, p.id, Some(&frame)).await? {
        return Ok(());
    }
    events::store_hub_event(
        app,
        s,
        json!({"kind": "system"}),
        "approval.response",
        json!({"request_id": request_id, "option_id": opt.id, "by": "auto"}),
        None,
        None,
    )
    .await?;
    deliver_result(
        app,
        &PendingRow {
            result: Some(frame),
            ..p
        },
    )
    .await;
    Ok(())
}

fn worker_response(request_id: &str, option_id: &str) -> Value {
    json!({"type": "worker.approval.response",
           "payload": {"request_id": request_id, "option_id": option_id}})
}

/// Gives an open request from its approver back to the owner (SPEC 0.300): the row's approver is
/// taken off, an `approval.handover` with `why` (and the approver's `note`, for `declined`) goes
/// into the session's feed, which pushes and shows the card, and the owner's Requests list is
/// sent again. `false`, and nothing written, when the request is closed or not with an approver:
/// a decision, the sweep and a change of mode may race for one request, and only one hands it
/// over.
pub async fn hand_over(
    app: &AppState,
    p: &PendingRow,
    why: HandoverWhy,
    note: Option<&str>,
) -> anyhow::Result<bool> {
    hand_over_as(app, p, why, note, None).await
}

/// [`hand_over`] writing its event under `event_id`, so that a repeated `hqc_decide` writes it
/// once.
pub async fn hand_over_as(
    app: &AppState,
    p: &PendingRow,
    why: HandoverWhy,
    note: Option<&str>,
    event_id: Option<Uuid>,
) -> anyhow::Result<bool> {
    let Some(approver) = p.approver_id else {
        return Ok(false);
    };
    let Some(row) = db::hand_over_request(&app.db, p.id, approver).await? else {
        return Ok(false);
    };
    let Some(s) = db::session(&app.db, row.session_id).await? else {
        return Ok(true);
    };
    // The card is built from this event alone: the fields of the request, without what is about
    // who answers it (`turn_cap` in a request stored before SPEC 0.336).
    let mut request = row.payload.clone();
    if let Some(o) = request.as_object_mut() {
        for k in [
            "request_id",
            "approver",
            "handover",
            "turn_cap",
            "approver_mode",
        ] {
            o.remove(k);
        }
    }
    let mut payload = json!({
        "request_id": row.request_id,
        "why": why,
        "approver": crate::approver::reference(app, approver).await?,
        "request": request,
    });
    if let Some(n) = note {
        payload["note"] = json!(n);
    }
    let author = json!({"kind": "system"});
    match event_id {
        Some(id) => {
            events::store_hub_event_once(app, &s, id, author, "approval.handover", payload).await?;
        }
        None => {
            events::store_hub_event(app, &s, author, "approval.handover", payload, None, None)
                .await?;
        }
    }
    tracing::info!(session_id = %s.id, request_id = %row.request_id, approver_id = %approver, ?why, "request handed over to the owner");
    Ok(true)
}

/// Longest `description` of a worker request kept, in characters.
const MAX_WORKER_DESCRIPTION: usize = 2000;
/// Longest `description` accepted, in bytes (SPEC §20); longer is refused, not cut.
pub const MAX_WORKER_DESCRIPTION_BYTES: usize = 4096;
/// Longest `request_id` of a worker request, in bytes (SPEC §20).
pub const MAX_WORKER_REQUEST_ID: usize = 128;
/// Longest `kind` of a worker request, in bytes (SPEC §20).
pub const MAX_WORKER_KIND: usize = 64;
/// A worker request lives at most this long (SPEC §10.2, §20).
const MAX_WORKER_REQUEST_TTL: chrono::TimeDelta = chrono::TimeDelta::days(1);

/// What became of a `worker.approval.request`.
#[derive(Debug)]
pub enum WorkerApproval {
    /// Stored (or a resend of a request still open): `ack`.
    Stored,
    /// A resend of an answered request: `ack`, then the answer again.
    Answered(PendingRow),
    /// Over a limit of SPEC §20: `error invalid_frame`, nothing stored.
    Refused(String),
}

/// The limits of SPEC §20 on a new `worker.approval.request`, except the number of open
/// ones; `Err` says why it is refused.
fn check_worker_request(
    r: &WorkerApprovalRequest,
    now: chrono::DateTime<Utc>,
) -> Result<(), String> {
    if r.request_id.is_empty() || r.request_id.len() > MAX_WORKER_REQUEST_ID {
        return Err(format!(
            "request_id must be 1..{MAX_WORKER_REQUEST_ID} bytes"
        ));
    }
    if r.kind.is_empty() || r.kind.len() > MAX_WORKER_KIND {
        return Err(format!("kind must be 1..{MAX_WORKER_KIND} bytes"));
    }
    if r.description.len() > MAX_WORKER_DESCRIPTION_BYTES {
        return Err(format!(
            "description is over {MAX_WORKER_DESCRIPTION_BYTES} bytes"
        ));
    }
    if r.expires_at <= now {
        return Err("expires_at is in the past".into());
    }
    if r.expires_at > now + MAX_WORKER_REQUEST_TTL {
        return Err("expires_at is more than 24 h ahead".into());
    }
    Ok(())
}

/// `worker.approval.request` (SPEC §5.4, §10.2): an `approval.request` in the worker's
/// service session with the options `once` / `deny` and a `worker_approval`
/// PendingRequest, so it is answered, expires and pushes like any approval. The worker
/// sends it again after a reconnect while it still waits: a known `request_id` is not
/// stored twice, and an answered one is returned, for the caller to send the answer again
/// after its `ack`. A new request over the limits of SPEC §20 (lengths, `expires_at`,
/// open requests of the worker) is refused.
pub async fn worker_approval(
    app: &AppState,
    worker_id: Uuid,
    r: &WorkerApprovalRequest,
) -> anyhow::Result<WorkerApproval> {
    if r.request_id.len() > MAX_WORKER_REQUEST_ID {
        return Ok(WorkerApproval::Refused(format!(
            "request_id must be 1..{MAX_WORKER_REQUEST_ID} bytes"
        )));
    }
    let Some(sid) = db::ensure_system_session(&app.db, worker_id).await? else {
        anyhow::bail!("worker {worker_id} has no service session");
    };
    let Some(s) = db::session(&app.db, sid).await? else {
        anyhow::bail!("service session {sid} is gone");
    };
    if let Some(p) = db::request_by_id(&app.db, s.id, "worker_approval", &r.request_id).await? {
        return Ok(match p.result {
            Some(_) => WorkerApproval::Answered(p),
            None => WorkerApproval::Stored,
        });
    }
    if let Err(why) = check_worker_request(r, Utc::now()) {
        tracing::warn!(%worker_id, request_id = %r.request_id, "worker request refused: {why}");
        return Ok(WorkerApproval::Refused(why));
    }
    let max_open = app.config.limits.worker_approvals_open;
    if db::open_worker_requests(&app.db, worker_id).await? >= max_open {
        tracing::warn!(%worker_id, request_id = %r.request_id, "worker request refused: {max_open} open already");
        return Ok(WorkerApproval::Refused(format!(
            "{max_open} requests of this worker are open already"
        )));
    }
    let description: String = r.description.chars().take(MAX_WORKER_DESCRIPTION).collect();
    let expires_at = r.expires_at;
    let payload = json!({
        "request_id": r.request_id,
        "tool": r.kind,
        "description": description,
        "options": [
            {"id": worker_approval::ONCE, "label": "Allow", "canonical": "once"},
            {"id": worker_approval::DENY, "label": "Deny", "canonical": "deny"},
        ],
        "expires_at": expires_at,
    });
    let mut stored = payload.clone();
    hqc_proto::replace_nul_json(&mut stored);
    match db::open_request_as(
        &app.db,
        "worker_approval",
        s.id,
        &r.request_id,
        &stored,
        Some(expires_at),
        Some(worker_id),
    )
    .await?
    {
        db::Opened::New => {}
        db::Opened::Repeat => return Ok(WorkerApproval::Stored),
        db::Opened::Taken => return Ok(WorkerApproval::Refused(db::REQUEST_ID_TAKEN.to_string())),
    }
    tracing::info!(%worker_id, request_id = %r.request_id, kind = %r.kind, "worker asks its owner");
    events::store_hub_event(
        app,
        &s,
        json!({"kind": "system"}),
        "approval.request",
        payload,
        None,
        None,
    )
    .await?;
    Ok(WorkerApproval::Stored)
}

/// Send the stored result frame if the worker is connected; it stays undelivered until
/// the worker's `ack`. While `session.start` of the session awaits its `ack` on this
/// connection, the frame waits too: [`crate::delivery::on_start_ok`] sends it.
pub async fn deliver_result(app: &AppState, p: &PendingRow) {
    let Some(frame) = &p.result else { return };
    let worker = match p.worker_id {
        Some(w) => Some(w),
        None => db::session(&app.db, p.session_id)
            .await
            .ok()
            .flatten()
            .and_then(|s| s.worker_id),
    };
    let Some(conn) = worker.and_then(|w| app.workers.get(w)) else {
        return;
    };
    let (Some(t), Some(payload)) = (
        frame.get("type").and_then(Value::as_str),
        frame.get("payload"),
    ) else {
        return;
    };
    let mut st = conn.st.lock().await;
    if st
        .sessions
        .get(&p.session_id)
        .is_some_and(|sc| sc.start == StartState::Starting)
    {
        tracing::debug!(session_id = %p.session_id, request_id = %p.request_id, "result waits for the ack of session.start");
        return;
    }
    let id = conn.send_raw(t, payload);
    tracing::debug!(session_id = %p.session_id, request_id = %p.request_id, frame = %id, "result sent");
    st.replies.insert(id, Reply::Result { pending_id: p.id });
}

/// Cancel requests whose `expires_at` has passed (SPEC §10.1), every `expiry_interval`.
pub async fn expiry_loop(app: AppState) {
    let mut tick = tokio::time::interval(app.config.timing.expiry_interval);
    loop {
        tick.tick().await;
        match db::expired_requests(&app.db).await {
            Ok(rows) => {
                for p in rows {
                    if let Err(e) = cancel(&app, &p, CancelReason::Timeout).await {
                        tracing::error!(request_id = %p.request_id, error = %e, "cancel expired request");
                    }
                }
            }
            Err(e) => tracing::error!(error = %e, "expired requests query"),
        }
        if let Err(e) = crate::peers::expire(&app).await {
            tracing::error!(error = %e, "expired asks");
        }
        if let Err(e) = crate::approver::sweep(&app).await {
            tracing::error!(error = %e, "requests due to go from their approver to the owner");
        }
    }
}

// ---------------------------------------------------------------- the user's open requests

/// How far along a chain of asks the waiting sessions are looked for. A chain nests at most
/// [`crate::peers::MAX_DEPTH`] asks; asks of separate chains can join into a longer line or
/// a cycle, which this bounds.
const MAX_WAIT_DEPTH: i32 = 8;

#[derive(Debug, sqlx::FromRow)]
struct WaitRow {
    session_id: Uuid,
    waiter: Uuid,
    address: String,
    title: String,
}

/// Session -> the sessions of `owner` that wait on it through open `hqc_ask`s, directly or
/// along a chain, the nearest first (SPEC §7.1, §10.1).
async fn waits(app: &AppState, owner: Uuid) -> anyhow::Result<HashMap<Uuid, Vec<WaitingSession>>> {
    let rows: Vec<WaitRow> = sqlx::query_as(
        "WITH RECURSIVE asks AS (
             SELECT p.session_id AS asker, (p.payload ->> 'target_session_id')::uuid AS target
             FROM pending_requests p JOIN sessions s ON s.id = p.session_id
             WHERE p.kind = 'ask' AND p.closed_at IS NULL AND s.owner_id = $1),
         waits (session_id, waiter, depth) AS (
             SELECT target, asker, 1 FROM asks
             UNION
             SELECT w.session_id, a.asker, w.depth + 1
             FROM waits w JOIN asks a ON a.target = w.waiter
             WHERE w.depth < $2)
         SELECT w.session_id, w.waiter, pr.slug || '/' || s.slug AS address, s.title
         FROM waits w JOIN sessions s ON s.id = w.waiter JOIN projects pr ON pr.id = s.project_id
         WHERE w.waiter <> w.session_id AND s.owner_id = $1
         GROUP BY w.session_id, w.waiter, pr.slug, s.slug, s.title
         ORDER BY w.session_id, min(w.depth), w.waiter",
    )
    .bind(owner)
    .bind(MAX_WAIT_DEPTH)
    .fetch_all(&app.db)
    .await?;
    let mut m: HashMap<Uuid, Vec<WaitingSession>> = HashMap::new();
    for r in rows {
        m.entry(r.session_id).or_default().push(WaitingSession {
            session_id: r.waiter,
            address: r.address,
            title: r.title,
        });
    }
    Ok(m)
}

/// The sessions of `owner` waiting on `session_id`, the nearest first; the last is the top
/// of the chain.
pub async fn waiting_on(
    app: &AppState,
    owner: Uuid,
    session_id: Uuid,
) -> anyhow::Result<Vec<WaitingSession>> {
    Ok(waits(app, owner)
        .await?
        .remove(&session_id)
        .unwrap_or_default())
}

#[derive(Debug, sqlx::FromRow)]
struct OpenRow {
    session_id: Uuid,
    request_id: String,
    kind: String,
    address: String,
    title: String,
    worker_id: Option<Uuid>,
    worker_name: Option<String>,
    system: bool,
    event_id: Option<Uuid>,
}

/// Every open `approval`, `clarify`, `worker_approval`, `move`, `follow`, `publish`, `card` and `api` in
/// the sessions of `owner` that no approver has (SPEC 0.300), oldest first, each with its event
/// and the sessions waiting on it (SPEC §6 `GET /api/requests`). Only the owner's sessions:
/// another user's requests are never listed.
pub async fn open_of(app: &AppState, owner: Uuid) -> anyhow::Result<Vec<OpenRequest>> {
    let rows: Vec<OpenRow> = sqlx::query_as(
        "SELECT p.session_id, p.request_id, p.kind, pr.slug || '/' || s.slug AS address,
                s.title, s.worker_id, w.name AS worker_name, s.system,
                (SELECT e.event_id FROM events e
                 WHERE e.session_id = p.session_id
                   AND e.type IN ('approval.request', 'clarify.request')
                   AND e.payload ->> 'request_id' = p.request_id
                 ORDER BY e.seq DESC LIMIT 1) AS event_id
         FROM pending_requests p
         JOIN sessions s ON s.id = p.session_id
         JOIN projects pr ON pr.id = s.project_id
         LEFT JOIN workers w ON w.id = s.worker_id
         WHERE p.closed_at IS NULL
           AND p.kind IN ('approval', 'clarify', 'worker_approval', 'move', 'secret', 'follow', 'publish', 'card', 'api')
           AND p.approver_id IS NULL
           AND s.owner_id = $1 AND NOT s.archived
         ORDER BY p.created_at, p.id",
    )
    .bind(owner)
    .fetch_all(&app.db)
    .await?;
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<Uuid> = rows.iter().filter_map(|r| r.event_id).collect();
    let events: HashMap<Uuid, Value> = db::events_by_ids(&app.db, &ids)
        .await?
        .into_iter()
        .map(|e| (e.event_id, e.to_json()))
        .collect();
    let waits = waits(app, owner).await?;
    Ok(rows
        .into_iter()
        .filter_map(|r| {
            let event = events.get(&r.event_id?)?.clone();
            Some(OpenRequest {
                waiting: waits.get(&r.session_id).cloned().unwrap_or_default(),
                session_id: r.session_id,
                request_id: r.request_id,
                kind: r.kind,
                address: r.address,
                title: r.title,
                worker_id: r.worker_id,
                worker_name: r.worker_name,
                system: r.system,
                event,
            })
        })
        .collect())
}

/// The open requests of the owner of `session_id`, or who waits on them, may have changed:
/// clients of that owner get the list again (SPEC §6 `requests`).
pub async fn changed_in(app: &AppState, session_id: Uuid) {
    match db::session(&app.db, session_id).await {
        Ok(Some(s)) => app.requests_changed(s.owner_id),
        Ok(None) => {}
        Err(e) => tracing::error!(%session_id, error = %e, "requests changed: session lookup"),
    }
}
