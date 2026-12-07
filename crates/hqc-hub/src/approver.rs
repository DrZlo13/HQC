//! Sessions that decide another session's permission requests (SPEC 0.300, §7, §10.1).
//!
//! A session with an approver (`sessions.approver_id`) runs Claude Code in `ask`; where its
//! worker forwards a request the hub chooses who answers, before the request is stored
//! ([`route`]): the approver, when it can be asked now ([`approver_ok`]), else the owner at once.
//!
//! - A request given to the approver is a `pending_requests` row with its `approver_id` and an
//!   `approval.request` with `approver`; the owner sees nothing of it (no card, push or unread:
//!   [`crate::state`], [`crate::push`], [`crate::requests::open_of`]) until it is handed over. The
//!   hub writes the approver a `peer.message` of its own with the request ([`ask`]); the
//!   worker puts the hub's header before it ([`hqc_proto::frame::SessionInput::approval`]).
//! - The approver answers with `hqc_decide` ([`tool`]): `allow`, `deny` (with a text the asking
//!   agent reads, else its turn stops) or `owner`, which hands the request over. Nothing else
//!   closes a request of the approver's but what closes any request (a Stop, a restart, the
//!   owner's own answer).
//! - A request goes to the owner by [`crate::requests::hand_over`]: the approver sent it back,
//!   [`TIMEOUT`] passed ([`sweep`]), its approver's worker was rolled back while the input waited
//!   ([`crate::delivery`]) or the owner changed the session's mode or approver.
//! - Nobody but the owner writes to an approver: [`not_an_approver`] refuses the messages and
//!   schedules of other sessions, so that no agent can talk its own approver into anything. What
//!   waited for it before it became one still reaches it (a known limitation, SPEC 0.300).

use hqc_proto::{
    event::{ApprovalCanonical, ApproverRef, Chain, HandoverWhy, RequestHandover},
    frame::{McpCall, McpError},
    mcp::error_code,
};
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::{
    app::AppState,
    db::{self, EventRow, PendingRow, SessionRow},
    error::{ApiError, ApiResult},
    events,
    leftovers::quoted,
    mcp::{args, internal, once_id, Answer},
    peers, requests,
};

/// How long a request waits for its approver before it goes to the owner.
pub const TIMEOUT: chrono::TimeDelta = chrono::TimeDelta::minutes(5);

/// What `address` of a deleted session reads as in the references the hub writes.
pub const GONE: &str = "a deleted session";

/// A session that can decide, with its address.
pub struct Approver {
    pub session: SessionRow,
    pub address: String,
}

impl Approver {
    pub fn reference(&self) -> ApproverRef {
        ApproverRef {
            session_id: self.session.id,
            address: self.address.clone(),
        }
    }
}

/// Whether session `id` can decide the permission requests of an asker whose worker belongs to
/// `worker_owner` now, else why not (a sentence about it, for the log and for a `422`): one
/// function for the route of a request, `PATCH /api/sessions/{id}` and `POST
/// /api/projects/{id}/sessions`. `asker`: the asking session, none while it is being created. The
/// approver is a live session of the owner of the asker's worker, on a machine of theirs that is
/// connected and takes the mode; it has no approver of its own (they do not chain) and is none of
/// a room, a service session or one VS Code holds.
pub async fn approver_ok(
    app: &AppState,
    id: Uuid,
    asker: Option<Uuid>,
    worker_owner: Uuid,
) -> anyhow::Result<Result<Approver, String>> {
    let Some(a) = db::session(&app.db, id).await? else {
        return Ok(Err("it does not exist".into()));
    };
    let address = peers::address(app, &a).await?;
    let no = |why: &str| Ok(Err(format!("{address} {why}")));
    if Some(a.id) == asker {
        return no("is the session itself");
    }
    if a.archived {
        return no("is archived");
    }
    if a.paused_at.is_some() {
        return no("is paused");
    }
    if a.room_mode.is_some() || a.room_id.is_some() {
        return no("is a room or an agent of one");
    }
    if a.system {
        return no("is the service session of a worker");
    }
    let Some(worker_id) = a.worker_id else {
        return no("has no agent");
    };
    if a.approver_id.is_some() {
        return no("has an approver of its own: approvers do not chain");
    }
    if a.locked_by == "vscode" {
        return no("is held by VS Code");
    }
    // SPEC 0.335: an approver runs with the decider's tools alone, which only Claude Code's can
    // be cut down to.
    if a.runtime != "claude_code" {
        return no(
            "is not a Claude Code session: only Claude Code runs with the approver's tools alone",
        );
    }
    let Some(worker) = db::worker(&app.db, worker_id).await? else {
        return no("has no worker");
    };
    if a.owner_id != worker_owner || worker.owner_id != worker_owner {
        return no("is not a session of the worker's owner on a machine of theirs");
    }
    if worker.revoked_at.is_some() || !app.workers.is_online(worker_id) {
        return no("is on a machine that is not connected");
    }
    if worker.capabilities["approver"] != true {
        return no("is on a worker that does not take the approver mode: update it");
    }
    if worker.capabilities["decider"] != true {
        return no("is on a worker that cannot run an approver with its tools alone: update it");
    }
    Ok(Ok(Approver {
        session: a,
        address,
    }))
}

/// The reference to session `id`, the address [`GONE`] if it was deleted.
pub async fn reference(app: &AppState, id: Uuid) -> anyhow::Result<ApproverRef> {
    let address = match db::session(&app.db, id).await? {
        Some(s) => peers::address(app, &s).await?,
        None => GONE.to_string(),
    };
    Ok(ApproverRef {
        session_id: id,
        address,
    })
}

/// What the worker said of a request that decides where it goes (SPEC 0.300).
pub struct Asked {
    pub human_only: bool,
    pub ask_rule: bool,
    /// The runtime marks the call a safety check.
    pub safety_check: bool,
    /// The arguments came cut by the worker (no JSON): the approver cannot judge what it does not
    /// see.
    pub args_cut: bool,
    /// The session has the approver flag on the worker now.
    pub approver_mode: bool,
}

/// Who gets the `approval.request` of session `s` before it is stored: the approver it returns,
/// the request given to it, or `None`, the owner. `payload` (the worker's, cleaned of what only
/// the hub writes) gets `approver`, or `handover` when the session has an approver that cannot be
/// asked now. A request that is stored already (the hub stopped between opening its row and
/// storing the event) keeps its row's approver: the route is not worked out again.
pub async fn route(
    app: &AppState,
    s: &SessionRow,
    request_id: &str,
    payload: &mut Value,
    asked: &Asked,
) -> anyhow::Result<Option<Approver>> {
    if let Some(p) = db::request_by_id(&app.db, s.id, "approval", request_id).await? {
        let Some(id) = p.approver_id else {
            return Ok(None);
        };
        payload["approver"] = json!(reference(app, id).await?);
        // Whoever it was, the row is the approver's: when it cannot be asked now the sweep
        // hands the request over.
        return Ok(
            approver_ok(app, id, Some(s.id), worker_owner(app, s).await?)
                .await?
                .ok(),
        );
    }
    // The approver only for a request of a session that has one and runs it now, that is no
    // person's alone (the runtime's own checks, the owner's `ask` rules, a safety check: allowing
    // it once is no boundary, one write can leave rules or hooks that stay). A request whose
    // arguments came cut goes to the owner too. `auto_approve` answers by itself.
    let Some(id) = s.approver_id else {
        return Ok(None);
    };
    if asked.human_only
        || asked.ask_rule
        || asked.safety_check
        || asked.args_cut
        || !asked.approver_mode
        || s.auto_approve
    {
        return Ok(None);
    }
    match approver_ok(app, id, Some(s.id), worker_owner(app, s).await?).await? {
        Ok(a) => {
            payload["approver"] = json!(a.reference());
            Ok(Some(a))
        }
        Err(why) => {
            tracing::info!(session_id = %s.id, approver_id = %id, %request_id, "request goes to the owner: the approver {why}");
            payload["handover"] = json!(RequestHandover {
                why: HandoverWhy::Unavailable,
                approver: reference(app, id).await?,
            });
            Ok(None)
        }
    }
}

/// The owner of the worker `s` runs on, a nil id without one.
async fn worker_owner(app: &AppState, s: &SessionRow) -> anyhow::Result<Uuid> {
    Ok(match s.worker_id {
        Some(w) => db::worker(&app.db, w)
            .await?
            .map_or(Uuid::nil(), |w| w.owner_id),
        None => Uuid::nil(),
    })
}

/// A message to the approver, written by the hub with the request `request_id` of `asker` (SPEC
/// 0.300): a `peer.message` from the asker with `payload.approval`, in a chain of its own that
/// goes on from the asker's turn, so that an approver and an asker that keep sending each other
/// requests come to the limit of a chain. The chain is capped at `ask`: the approver reads the
/// asking session's arguments and transcript, which may carry instructions planted by whatever
/// that session read. Its turn then runs as any turn lowered to `ask`: what the runtime asks about
/// is a card to the owner (the approver has no approver of its own, and [`route`] sends a request
/// of a turn capped at `ask` to the owner), while what passes unasked in `ask` passes here too:
/// hqc's own tools (Claude Code: `--allowedTools mcp__hqc`; the Codex and ACP adapters accept the
/// hqc server's tools themselves), what the runtime runs unasked (Claude Code: reads in the
/// session's folders, read-only commands), the allow rules of its settings, the worker's session
/// and folder rules, and every call when the approver has `auto_approve`. The text is the
/// request, what the asking agent wrote of it as JSON strings. Written once per request.
pub async fn ask(
    app: &AppState,
    asker: &SessionRow,
    approver: &Approver,
    request_id: &str,
    request: &Value,
) -> anyhow::Result<EventRow> {
    let address = peers::address(app, asker).await?;
    let turn = peers::last_delivered(app, asker.id)
        .await?
        .map(|(input, chain)| peers::input_chain(asker.id, input, chain));
    let chain = Chain {
        chain_id: Uuid::now_v7(),
        depth: turn.as_ref().map_or(0, |c| c.depth).saturating_add(1),
        hops: turn.as_ref().map_or(0, |c| c.hops).saturating_add(1),
    };
    let payload = json!({
        "from_session_id": asker.id,
        "from": address,
        "text": request_text(asker, &address, request_id, request),
        "mode": "send",
        "approval": {"session_id": asker.id, "request_id": request_id},
    });
    let row = events::store_peer_message(
        app,
        &approver.session,
        once_id("approval.input", asker.id, request_id),
        json!({"kind": "agent", "id": asker.id}),
        payload,
        serde_json::to_value(chain)?,
        Some("pending"),
    )
    .await?;
    crate::delivery::kick(app, approver.session.id, false).await;
    Ok(row)
}

/// The request as the approver reads it: its fields, and what to answer with.
fn request_text(asker: &SessionRow, address: &str, request_id: &str, p: &Value) -> String {
    let field = |k: &str| p.get(k).and_then(Value::as_str).filter(|v| !v.is_empty());
    let mut t = format!(
        "Permission request {} of the session {} ({address}), which works in {}.\n",
        quoted(request_id),
        quoted(&asker.title),
        quoted(&asker.cwd)
    );
    t.push_str(&format!("Tool: {}", quoted(field("tool").unwrap_or("?"))));
    if let Some(n) = field("display_name") {
        t.push_str(&format!(" (named by the runtime {})", quoted(n)));
    }
    t.push('\n');
    if let Some(d) = field("description") {
        t.push_str(&format!(
            "What the runtime says the call does: {}\n",
            quoted(d)
        ));
    }
    if let Some(r) = field("reason") {
        t.push_str(&format!("Why the runtime asks: {}\n", quoted(r)));
    }
    let subagent = p.get("subagent").filter(|v| v.is_object());
    if let Some(sub) = subagent {
        t.push_str(&format!(
            "The call is the subagent's {} (task {}).\n",
            quoted(sub["description"].as_str().unwrap_or_default()),
            quoted(sub["task_id"].as_str().unwrap_or_default())
        ));
    }
    match field("args_preview") {
        Some(a) => t.push_str(&format!("Arguments: {}\n", quoted(a))),
        None => t.push_str("Arguments: none given.\n"),
    }
    t.push_str(&format!(
        "Answer only with hqc_decide(session: \"{address}\", request_id: {}, decision): `allow` \
         lets this one call run; `deny` with `message` refuses it, and its agent reads your text \
         and goes on; `deny` without `message` refuses it and stops its turn; `owner` with `note` \
         gives the request back to your owner, who then decides. Read what the session has done \
         with hqc_read(session: \"{address}\"{}) when you need more.",
        quoted(request_id),
        match subagent {
            Some(sub) => format!(
                ", subagent: {}",
                quoted(sub["task_id"].as_str().unwrap_or_default())
            ),
            None => String::new(),
        }
    ));
    t
}

/// Whether the turn a final reply of `session_id` answers (`in_reply_to`) is one a request to an
/// approver started: its input has `payload.approval` and took the turn itself, no message of the
/// owner joined it since. Such a reply is the approver's work, not a message for the owner.
pub async fn is_approval_turn(
    app: &AppState,
    session_id: Uuid,
    input: Uuid,
) -> anyhow::Result<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (
             SELECT 1 FROM events i
             WHERE i.event_id = $2 AND i.session_id = $1 AND i.type = 'peer.message'
               AND i.payload ? 'approval' AND i.payload->>'joined' IS DISTINCT FROM 'true'
               AND NOT EXISTS (
                   SELECT 1 FROM events u
                   WHERE u.session_id = $1 AND u.type = 'user.message'
                     AND u.payload->>'joined' = 'true' AND u.delivery = 'delivered'
                     AND COALESCE(u.delivered_at, u.ts) >= COALESCE(i.delivered_at, i.ts)))",
    )
    .bind(session_id)
    .bind(input)
    .fetch_one(&app.db)
    .await?)
}

// ---------------------------------------------------------------------------- no messages

/// A session that is the approver of some session that is not archived takes no message of
/// another session, nor a schedule one sets (SPEC 0.300): `invalid_args`. `t` — the target found
/// for address `to`; the caller itself passes (its own schedules).
pub(crate) async fn not_an_approver(
    app: &AppState,
    caller: &SessionRow,
    t: &SessionRow,
    to: &str,
) -> Result<(), McpError> {
    if t.id != caller.id && db::is_approver(&app.db, t.id).await.map_err(internal)? {
        return Err(McpError::new(
            error_code::INVALID_ARGS,
            format!("{to} decides other sessions' permissions and takes no messages from sessions"),
        ));
    }
    Ok(())
}

// ------------------------------------------------------------------------------ hqc_decide

#[derive(Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Decision {
    Allow,
    Deny,
    Owner,
}

impl Decision {
    fn as_str(self) -> &'static str {
        match self {
            Decision::Allow => "allow",
            Decision::Deny => "deny",
            Decision::Owner => "owner",
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DecideArgs {
    session: String,
    request_id: String,
    decision: Decision,
    message: Option<String>,
    note: Option<String>,
}

fn invalid(message: impl Into<String>) -> McpError {
    McpError::new(error_code::INVALID_ARGS, message)
}

fn closed() -> McpError {
    McpError::new(
        error_code::REQUEST_CLOSED,
        "the request is answered, taken back or with the owner: it is not yours to decide",
    )
}

/// The `note` of `hqc_decide owner`: not blank, not over [`requests::MAX_ANSWER_MESSAGE`].
fn note_arg(v: String) -> Result<String, McpError> {
    if v.trim().is_empty() {
        return Err(invalid("note must not be blank"));
    }
    if v.len() > requests::MAX_ANSWER_MESSAGE {
        return Err(invalid(format!(
            "note is over {} bytes",
            requests::MAX_ANSWER_MESSAGE
        )));
    }
    Ok(hqc_proto::replace_nul(&v).into_owned())
}

/// `hqc_decide(session, request_id, decision, message?, note?)` (SPEC 0.300): the approver's
/// answer to a request of `session` given to it. `allow` answers with the option that lets the
/// call run once, `deny` with the one that refuses it (with `message` the agent reads it and goes
/// on, without it the turn stops), `owner` hands the request to the owner with `note`. The row is
/// closed by one query that also asks that it is still this session's to decide, so an answer
/// that comes late closes nothing; `request_closed` then. A call sent again after its answer was
/// lost finds what the first one wrote and answers the same ([`once_id`], SPEC §5.2).
pub async fn tool(app: &AppState, caller: &SessionRow, c: &McpCall) -> Result<Answer, McpError> {
    let a: DecideArgs = args(c.args.clone())?;
    if a.message.is_some() && a.decision != Decision::Deny {
        return Err(invalid("message goes only with deny"));
    }
    if a.note.is_some() && a.decision != Decision::Owner {
        return Err(invalid("note goes only with owner"));
    }
    let note = match (a.decision, a.note.clone()) {
        (Decision::Owner, Some(n)) => Some(note_arg(n)?),
        (Decision::Owner, None) => return Err(invalid("owner needs a note for the owner")),
        _ => None,
    };
    let (asker, address) = peers::readable(app, caller, &a.session).await?;
    let id = once_id(hqc_proto::mcp::DECIDE, caller.id, &c.request_id);
    let done = || {
        Ok(Answer::Now(json!({
            "session": address,
            "request_id": a.request_id,
            "decision": a.decision.as_str(),
        })))
    };
    // Whether this very call wrote its answer already.
    let ran = || async {
        Ok::<_, McpError>(
            db::event(&app.db, id)
                .await
                .map_err(internal)?
                .is_some_and(|r| r.session_id == asker.id),
        )
    };
    if ran().await? {
        return done();
    }
    let Some(p) = db::request_by_id(&app.db, asker.id, "approval", &a.request_id)
        .await
        .map_err(internal)?
    else {
        return Err(McpError::new(
            error_code::NOT_FOUND,
            format!("no request {} of {address}", a.request_id),
        ));
    };
    if p.closed_at.is_some() || p.approver_id != Some(caller.id) {
        return Err(closed());
    }
    if a.decision == Decision::Owner {
        let handed =
            requests::hand_over_as(app, &p, HandoverWhy::Declined, note.as_deref(), Some(id))
                .await
                .map_err(internal)?;
        // Not handed: the same call running twice at once handed it over, or it is not ours.
        return if handed || ran().await? {
            done()
        } else {
            Err(closed())
        };
    }
    let canonical = match a.decision {
        Decision::Allow => ApprovalCanonical::Once,
        _ => ApprovalCanonical::Deny,
    };
    let option = requests::options(&p.payload)
        .into_iter()
        .find(|o| o.canonical == canonical)
        .ok_or_else(|| invalid("the request has no such option to answer with"))?;
    let message =
        requests::answer_message(a.message.clone(), &option).map_err(|e| invalid(e.to_string()))?;
    let approver = reference(app, caller.id).await.map_err(internal)?;
    let mut frame = json!({"session_id": asker.id, "request_id": a.request_id,
                           "option_id": option.id, "approver": approver.address});
    let mut event = json!({"request_id": a.request_id, "option_id": option.id, "by": "approver",
                           "approver": approver});
    match &message {
        Some(m) => {
            frame["message"] = json!(m);
            event["message"] = json!(m);
        }
        None if a.decision == Decision::Deny => event["stopped"] = json!(true),
        None => {}
    }
    let result = json!({"type": "approval.response", "payload": frame});
    if !db::close_request_by_approver(&app.db, p.id, caller.id, &result)
        .await
        .map_err(internal)?
    {
        return if ran().await? { done() } else { Err(closed()) };
    }
    events::store_hub_event_once(
        app,
        &asker,
        id,
        json!({"kind": "system"}),
        "approval.response",
        event,
    )
    .await
    .map_err(internal)?;
    requests::deliver_result(
        app,
        &PendingRow {
            result: Some(result),
            ..p
        },
    )
    .await;
    tracing::info!(session_id = %asker.id, approver = %caller.id, request_id = %a.request_id, decision = a.decision.as_str(), "an approver answered");
    done()
}

// ------------------------------------------------------------------------------- hand-over

/// Hands over the requests given to an approver that are due: those that waited [`TIMEOUT`], and
/// those the session no longer names the approver of (the mode changed while the request was
/// opened). Every `expiry_interval`, next to the expired requests.
pub async fn sweep(app: &AppState) -> anyhow::Result<()> {
    for p in db::approver_timeouts(&app.db, TIMEOUT.num_seconds()).await? {
        requests::hand_over(app, &p, HandoverWhy::Timeout, None).await?;
    }
    for p in db::approver_changed(&app.db).await? {
        requests::hand_over(app, &p, HandoverWhy::ModeChanged, None).await?;
    }
    Ok(())
}

/// Hands over every open request of `session_id` that is with an approver: the owner changed the
/// session's mode or approver.
pub async fn hand_over_all(app: &AppState, session_id: Uuid) -> anyhow::Result<()> {
    for p in db::open_requests_of_session(&app.db, session_id).await? {
        requests::hand_over(app, &p, HandoverWhy::ModeChanged, None).await?;
    }
    Ok(())
}

// --------------------------------------------------------------- choosing an approver (API)

/// The session `text` (an id, or `<project-slug>/<session-slug>`) names among `owner`'s.
async fn find(app: &AppState, owner: Uuid, text: &str) -> anyhow::Result<Option<SessionRow>> {
    let text = text.trim();
    if let Ok(id) = text.parse::<Uuid>() {
        return Ok(db::session(&app.db, id)
            .await?
            .filter(|s| s.owner_id == owner));
    }
    let Some((project, session)) = text.split_once('/') else {
        return Ok(None);
    };
    let Some(project) = db::projects_of(&app.db, owner)
        .await?
        .into_iter()
        .find(|p| p.slug == project)
    else {
        return Ok(None);
    };
    Ok(db::sessions_of_project(&app.db, project.id)
        .await?
        .into_iter()
        .find(|s| s.slug == session))
}

/// What `422 invalid_approver` says of a session that is not a Claude Code session: the other
/// adapters drop the text of a deny, and a deny of Codex lets the turn go on, so "stopped by the
/// approver" would be untrue of them. Any runtime may be an approver.
pub fn claude_code_only() -> ApiError {
    ApiError::Unprocessable(
        "invalid_approver",
        "only a Claude Code session can give its permission requests to an approver".into(),
    )
}

/// Tells the worker of session `id` whether the session is an approver now (SPEC 0.335): its
/// agent runs with the decider's tools alone while it is one, and restarts once idle when that
/// changes. Sent as `session.permission_mode` with the mode it runs, which the worker keeps; an
/// offline worker gets it with `session.start`. The flag is read and sent under the connection's
/// lock, which a `session.start` is built and sent under too ([`crate::delivery`]), so the later
/// of the two frames carries the later flag. A failed read is only logged.
pub async fn sync_decider(app: &AppState, id: Uuid) {
    let r = async {
        let Some(s) = db::session(&app.db, id).await? else {
            return anyhow::Ok(());
        };
        let Some(conn) = s.worker_id.and_then(|w| app.workers.get(w)) else {
            return Ok(());
        };
        let _st = conn.st.lock().await;
        let decider = db::is_approver(&app.db, id).await?;
        conn.send(hqc_proto::frame::HubFrame::SessionPermissionMode {
            session_id: id,
            permission_mode: peers::session_mode(&s),
            approver: s.approver_id.is_some(),
            decider,
        });
        Ok(())
    }
    .await;
    if let Err(e) = r {
        tracing::warn!(session_id = %id, error = %e, "the worker was not told whether the session is an approver");
    }
}

/// Tells the clients that watch the sessions around session `id` that it changed: its approver's
/// header counts it ("Approver for N sessions": archived, unarchived or deleted) and the headers of
/// the sessions it decides for name it ("Approver: <title>"). Their summaries hold a subquery on it,
/// which `session_changed` of `id` alone does not refresh. A failed read is only logged.
pub async fn related_changed(app: &AppState, id: Uuid) {
    let ids: sqlx::Result<Vec<Uuid>> = sqlx::query_scalar(
        "SELECT approver_id FROM sessions WHERE id = $1 AND approver_id IS NOT NULL
         UNION SELECT id FROM sessions WHERE approver_id = $1",
    )
    .bind(id)
    .fetch_all(&app.db)
    .await;
    match ids {
        Ok(ids) => ids.into_iter().for_each(|i| app.session_changed(i)),
        Err(e) => {
            tracing::warn!(session_id = %id, error = %e, "the sessions around it were not told")
        }
    }
}

/// The approver `text` names for a session (`asker`, none while it is being created) whose worker
/// belongs to `worker` (`PATCH /api/sessions/{id}` and `POST /api/projects/{id}/sessions`, SPEC
/// 0.300): `422 invalid_approver` with the reason when it cannot be one. The worker of the
/// asking session must take the mode too.
pub async fn chosen(
    app: &AppState,
    asker: Option<Uuid>,
    worker: &db::WorkerRow,
    text: &str,
) -> ApiResult<Approver> {
    let invalid = |why: String| ApiError::Unprocessable("invalid_approver", why);
    if worker.capabilities["approver"] != true {
        return Err(invalid(format!(
            "the worker {} does not take the approver mode: update it",
            worker.name
        )));
    }
    let Some(found) = find(app, worker.owner_id, text).await? else {
        return Err(invalid(format!("no session {text} of yours")));
    };
    approver_ok(app, found.id, asker, worker.owner_id)
        .await?
        .map_err(|why| invalid(format!("{why}, so it cannot decide permissions")))
}
