//! `hqc_send` and `hqc_ask` (SPEC §7.1): messages between the sessions of one owner.
//!
//! - The target is an address `<project-slug>/<session-slug>` or an id of a session of the
//!   caller's owner, not archived, not a worker's service session; anything else is `not_found`.
//!   A room is the target of `hqc_send` only, from a session that is none of its agents (SPEC
//!   §7.1.1): the message is stored in the room and goes to its agents as the owner's does
//!   ([`into_room`]); `hqc_ask` to a room, and any message of an agent to its own room, are
//!   refused. The calling session itself, another agent of the caller's room, a blank text
//!   and a target driven from VS Code are refused at once.
//! - The message is a `peer.message` in the target, authored by the calling agent, with the
//!   chain of the caller's current turn moved on ([`next_chain`]). Its `event_id` is derived
//!   from the caller and the call's `request_id` ([`message_id`]): a call the worker sends
//!   again after its answer was lost (SPEC §5.2) finds the message it stored the first time
//!   and gets the same answer, nothing is stored or delivered twice.
//! - `send` to a session with `wake_on_send` (the default since T52) and every `ask` go to the input queue
//!   (`delivery: pending`). Other sends wait in the send buffer (`peer_buffer`, migration
//!   0015) without `delivery`, and go to the agent in `peer_prefix` of the session's next
//!   input ([`take_prefix`]); that input's `ack` clears them ([`delivered`]). The buffer
//!   keeps the newest [`MAX_BUFFER_MESSAGES`] / [`MAX_BUFFER_BYTES`]; the older ones are
//!   dropped with a `system peer_evicted` in the target. A buffered message with an `ask`
//!   cap caps the turn of the input that carries it (T40).
//! - An ask is a `PendingRequest` of the asking session (`kind: ask`, `worker_id` of its
//!   worker, `payload {target_session_id, event_id, to}`), answered later: the target's
//!   final `agent.message` with `in_reply_to` = the message ([`on_final`]), the timeout
//!   ([`expire`]), `mcp.cancel` ([`cancelled`]) or a restart of the asking worker
//!   ([`worker_restarted`]). The answer is an `mcp.result` frame kept in `result` until the
//!   worker acks it, so an asking worker that was offline gets it after `hello`.
//! - An ask may join the target's running turn as a send does (SPEC 0.302): its ack is `joined`
//!   and the ask is marked `payload.joined_turn` ([`question_joined`]). The turn is not the
//!   ask's, so no final message answers it: the reply is the target's first `hqc_send` to the
//!   asker while the ask is open ([`answer_joined`]), and the ask ends at its timeout otherwise.
//! - An ask of a turn of its own that timed out (`payload.late`) is answered by a message: the
//!   final message that answers its question (`in_reply_to`) goes to the asker as a `send` from
//!   the target ([`forward_late`]), once.
//! - Files (T41): `artifact_ids` of a call are the owner's artifacts linked to the calling
//!   session (uploaded by its worker from the agent's `files`, or given to it); the message
//!   keeps them and links them to the target, whose worker downloads them into its inbox. A
//!   reply carries the artifacts the target attached during its answering turn
//!   ([`reply_files`]), linked to the asking session, whose worker downloads them before it
//!   answers the agent.
//! - A send that comes back as a reply (T42): a send of the target to the asker from the turn
//!   on the question, while the ask is open, is kept on the ask ([`join_reply`]) instead of
//!   the asker's send buffer; the reply carries its text after the final message and its
//!   files after the turn's attachments ([`on_final`]). An ask that closes without a reply
//!   puts such messages into the send buffer after all.

use chrono::{DateTime, Utc};
use hqc_proto::{
    event::{ArtifactKind, CancelReason, Chain},
    frame::{McpCall, McpCancel, McpError, McpResult, PeerPrefix, PermissionMode},
    mcp::{cancel_reason, error_code, ReplyArtifact, MAX_FILES},
};
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::{
    app::{AppState, Notice},
    db::{self, EventRow, PendingRow, SessionRow, PENDING_COLS},
    delivery, events,
    mcp::{args, internal, Answer},
    requests,
};

/// The send buffer of one session keeps at most this many messages (SPEC §7.1) ...
pub const MAX_BUFFER_MESSAGES: i64 = 50;
/// ... and at most this many bytes of their texts.
pub const MAX_BUFFER_BYTES: i64 = 64 * 1024;
/// Asks nested in one chain (SPEC §7.1); the limits of its messages are the hub's
/// [`crate::config::Limits`] (`peer_hops_per_chain`, `peer_messages_per_chain`).
pub const MAX_DEPTH: u8 = 3;

/// `system.code` of messages dropped from a full send buffer (SPEC §4).
pub const PEER_EVICTED: &str = "peer_evicted";
/// `system.code` of an ask closed by `mcp.cancel` (SPEC §4).
pub const ASK_CANCELLED: &str = "ask_cancelled";

/// The `event_id` of the `peer.message` of call `request_id` of session `caller`.
pub fn message_id(caller: Uuid, request_id: &str) -> Uuid {
    crate::mcp::once_id("peer.message", caller, request_id)
}

fn err(code: &str, message: impl Into<String>) -> McpError {
    McpError::new(code, message)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SendArgs {
    text: String,
    session: String,
    /// The worker's upload of the agent's `files` (T41).
    #[serde(default)]
    artifact_ids: Vec<Uuid>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AskArgs {
    text: String,
    session: String,
    timeout_s: Option<u64>,
    #[serde(default)]
    artifact_ids: Vec<Uuid>,
}

/// `<project-slug>/<session-slug>` of a session.
pub async fn address(app: &AppState, s: &SessionRow) -> anyhow::Result<String> {
    let project = db::project(&app.db, s.project_id).await?;
    Ok(format!(
        "{}/{}",
        project.map_or_else(|| "?".into(), |p| p.slug),
        s.slug
    ))
}

/// The session of the caller's owner `addr` points at (an address or an id), archived or not,
/// a room too; never another owner's, a service session or a deleted one.
async fn locate(app: &AppState, caller: &SessionRow, addr: &str) -> Result<SessionRow, McpError> {
    let not_found = || err(error_code::NOT_FOUND, format!("no session {addr}"));
    let addr = addr.trim();
    let found = if let Ok(id) = addr.parse::<Uuid>() {
        db::session(&app.db, id).await.map_err(internal)?
    } else {
        let (p, s) = addr.split_once('/').ok_or_else(not_found)?;
        let project = db::projects_of(&app.db, caller.owner_id)
            .await
            .map_err(internal)?
            .into_iter()
            .find(|x| x.slug == p)
            .ok_or_else(not_found)?;
        db::sessions_of_project(&app.db, project.id)
            .await
            .map_err(internal)?
            .into_iter()
            .find(|x| x.slug == s)
    };
    found
        .filter(|t| t.owner_id == caller.owner_id && !t.system)
        .ok_or_else(not_found)
}

/// The owner's live (not archived) session `addr` points at (an address or an id), with its
/// address.
pub(crate) async fn target(
    app: &AppState,
    caller: &SessionRow,
    addr: &str,
) -> Result<(SessionRow, String), McpError> {
    find(app, caller, addr, false).await
}

/// [`target`]; with `rooms` a room is found too.
async fn find(
    app: &AppState,
    caller: &SessionRow,
    addr: &str,
    rooms: bool,
) -> Result<(SessionRow, String), McpError> {
    // A room has no agent: its agents are the targets, and a room itself only of a send
    // (SPEC §7.1.1).
    let t = locate(app, caller, addr).await.and_then(|t| {
        if t.archived || (!rooms && t.room_mode.is_some()) {
            Err(err(error_code::NOT_FOUND, format!("no session {addr}")))
        } else {
            Ok(t)
        }
    })?;
    let a = address(app, &t).await.map_err(internal)?;
    Ok((t, a))
}

/// The owner's session `addr` points at for reading, archived ones and rooms too, with its
/// address; an agent of a room reads neither the room nor another agent of it
/// ([`not_read_in_my_room`]).
pub(crate) async fn readable(
    app: &AppState,
    caller: &SessionRow,
    addr: &str,
) -> Result<(SessionRow, String), McpError> {
    let t = locate(app, caller, addr).await?;
    let a = address(app, &t).await.map_err(internal)?;
    not_read_in_my_room(caller, &t, &a)?;
    Ok((t, a))
}

/// An agent of a room does not see the answers of the others to the message it answers: what is
/// said in the room comes to it with its next input from the room (SPEC §7.1.1), so reading the
/// room, or another agent of it, would show it early. `t` — the session found for address `to`;
/// the caller's own session passes.
fn not_read_in_my_room(caller: &SessionRow, t: &SessionRow, to: &str) -> Result<(), McpError> {
    let Some(room) = caller.room_id else {
        return Ok(());
    };
    let what = if t.id == room {
        "your room"
    } else if t.room_id == Some(room) && t.id != caller.id {
        "another agent of your room"
    } else {
        return Ok(());
    };
    Err(err(
        error_code::INVALID_ARGS,
        format!(
            "{to} is {what}: what is said there comes to you with your input from the room, \
             not by reading"
        ),
    ))
}

/// The agents of a room speak in the room (SPEC §7.1.1): what one sends or schedules another
/// goes past the room, and its answer never reaches the room either. `t` — the target found
/// for address `to`; the caller itself passes.
pub(crate) fn not_of_my_room(
    caller: &SessionRow,
    t: &SessionRow,
    to: &str,
) -> Result<(), McpError> {
    if caller.room_id.is_some() && t.room_id == caller.room_id && t.id != caller.id {
        return Err(err(
            error_code::INVALID_ARGS,
            format!(
                "{to} is another agent of your room: your final message is posted to the room, \
                 and the other agents read it there; answer there, not in a message to them"
            ),
        ));
    }
    Ok(())
}

/// The checks both tools make before anything is stored; `ask` for `hqc_ask`.
pub(crate) async fn checked_target(
    app: &AppState,
    caller: &SessionRow,
    text: &str,
    session: &str,
    ask: bool,
) -> Result<(SessionRow, String), McpError> {
    if text.trim().is_empty() {
        return Err(err(error_code::INVALID_ARGS, "text is empty"));
    }
    let (t, to) = find(app, caller, session, true).await?;
    if t.room_mode.is_some() {
        if ask {
            return Err(err(
                error_code::INVALID_ARGS,
                format!("{to} is a room, which answers no ask; write to it with hqc_send"),
            ));
        }
        if caller.room_id == Some(t.id) {
            return Err(err(
                error_code::INVALID_ARGS,
                format!(
                    "{to} is your own room: your final message is posted to it; do not send to it"
                ),
            ));
        }
    }
    if t.id == caller.id {
        return Err(err(
            error_code::INVALID_ARGS,
            "that is this session itself; send to another one",
        ));
    }
    not_of_my_room(caller, &t, &to)?;
    if ask {
        // A send checks it itself: the reply to an approver's own ask may pass ([`send`]).
        crate::approver::not_an_approver(app, caller, &t, &to).await?;
    }
    if t.locked_by == "vscode" {
        // No silent queue for a session driven from VS Code (SPEC §9.3).
        return Err(err(
            error_code::UNAVAILABLE,
            format!("{to} is being driven from VS Code; it takes no messages until it is taken over in hqc"),
        ));
    }
    Ok((t, to))
}

/// The files of a message (T41): at most [`MAX_FILES`], each an artifact of the caller's owner
/// linked to the calling session (uploaded for it, or given to it in an input or a reply);
/// anything else is `not_found`. A repeated id counts once.
async fn checked_files(
    app: &AppState,
    caller: &SessionRow,
    ids: &[Uuid],
) -> Result<Vec<Uuid>, McpError> {
    let mut out: Vec<Uuid> = Vec::new();
    for id in ids {
        if !out.contains(id) {
            out.push(*id);
        }
    }
    if out.len() > MAX_FILES {
        return Err(err(
            error_code::INVALID_ARGS,
            format!("at most {MAX_FILES} files per message"),
        ));
    }
    if out.is_empty() {
        return Ok(out);
    }
    let found: i64 = sqlx::query_scalar(
        "SELECT count(DISTINCT a.id) FROM artifacts a
         JOIN artifact_sessions s ON s.artifact_id = a.id
         WHERE a.id = ANY($1) AND a.owner_id = $2 AND s.session_id = $3",
    )
    .bind(&out)
    .bind(caller.owner_id)
    .bind(caller.id)
    .fetch_one(&app.db)
    .await
    .map_err(internal)?;
    if found as usize != out.len() {
        return Err(err(
            error_code::NOT_FOUND,
            "files: no such artifact of this session",
        ));
    }
    Ok(out)
}

/// Links artifacts `ids` to session `session_id`, so that its worker may download them
/// (SPEC §12).
pub(crate) async fn link_files(
    app: &AppState,
    session_id: Uuid,
    ids: &[Uuid],
) -> anyhow::Result<()> {
    if ids.is_empty() {
        return Ok(());
    }
    sqlx::query(
        "INSERT INTO artifact_sessions (artifact_id, session_id)
         SELECT unnest($1::uuid[]), $2 ON CONFLICT DO NOTHING",
    )
    .bind(ids)
    .bind(session_id)
    .execute(&app.db)
    .await?;
    sqlx::query("UPDATE artifacts SET updated_at = now() WHERE id = ANY($1)")
        .bind(ids)
        .execute(&app.db)
        .await?;
    Ok(())
}

/// An input with its chain and its cap from the send buffer (`input_caps`: the mode and who
/// set it).
type TurnInput = (Uuid, Option<Value>, Option<String>, Option<String>);

/// The input that started the session's current turn (SPEC §7.1): the last input delivered
/// to it, by the time it was delivered (ties by `seq`): an input that joined the running
/// turn past a waiting one has a higher `seq` than that one, which runs after it. `None`: no
/// turn yet.
pub(crate) async fn last_delivered(
    app: &AppState,
    session_id: Uuid,
) -> anyhow::Result<Option<TurnInput>> {
    Ok(sqlx::query_as(
        "SELECT e.event_id, e.chain, c.permission_cap, c.capped_by
         FROM events e LEFT JOIN input_caps c ON c.event_id = e.event_id
         WHERE e.session_id = $1 AND e.delivery = 'delivered'
         ORDER BY COALESCE(e.delivered_at, e.ts) DESC, e.seq DESC LIMIT 1",
    )
    .bind(session_id)
    .fetch_optional(&app.db)
    .await?)
}

/// The chain of input `input` of a session: its own, or for a human's input one derived
/// from it; capped by `buffered` when the send buffer the input carried had a lower cap than
/// its own chain (T40, [`take_prefix`]).
pub(crate) fn input_chain(
    session_id: Uuid,
    input: Uuid,
    chain: Option<Value>,
    buffered: Option<(PermissionMode, String)>,
) -> Chain {
    let mut c = chain
        .and_then(|c| serde_json::from_value(c).ok())
        .unwrap_or(Chain {
            chain_id: crate::mcp::once_id("chain", session_id, &input.to_string()),
            depth: 0,
            hops: 0,
            permission_cap: None,
            capped_by: None,
        });
    if let Some((cap, by)) =
        buffered.filter(|(cap, _)| *cap < c.permission_cap.unwrap_or(PermissionMode::AllowAll))
    {
        c.permission_cap = Some(cap);
        c.capped_by = Some(by);
    }
    c
}

/// The chain of call `c` of session `caller`: that of the input the worker says the turn
/// runs on (`turn_input`), if it is an input of the session given to the agent or on its
/// way, not delivered earlier than the last delivered one (a pending one is on its way);
/// otherwise the last delivered input. A human's
/// turn is a chain of its own with nothing in it yet (`depth` and `hops` 0), its id derived
/// from the input, so every call of that turn shares it. The worker knows
/// the turn before the hub does: the input's `ack` bypasses its outbox and is lost with a
/// dropped connection, and until the resent input is acked again the hub's last delivered
/// input is the previous turn's (SPEC §7.1). It cannot pick an older turn's chain.
pub(crate) async fn call_chain(
    app: &AppState,
    caller: &SessionRow,
    c: &McpCall,
) -> anyhow::Result<Option<Chain>> {
    Ok(call_input(app, caller, c)
        .await?
        .map(|(input, chain, cap, by)| {
            let buffered = cap.as_deref().and_then(PermissionMode::parse).zip(by);
            input_chain(caller.id, input, chain, buffered)
        }))
}

/// The input the turn of call `c` runs on, by the rules of [`call_chain`].
async fn call_input(
    app: &AppState,
    caller: &SessionRow,
    c: &McpCall,
) -> anyhow::Result<Option<TurnInput>> {
    if let Some(input) = c.turn_input {
        let row: Option<(Option<Value>, Option<String>, Option<String>)> = sqlx::query_as(
            "SELECT e.chain, c.permission_cap, c.capped_by
             FROM events e LEFT JOIN input_caps c ON c.event_id = e.event_id
             WHERE e.event_id = $1 AND e.session_id = $2
               AND e.type IN ('user.message', 'peer.message')
               AND (e.delivery = 'pending'
                    OR (e.delivery = 'delivered'
                        AND COALESCE(e.delivered_at, e.ts) >=
                            COALESCE((SELECT max(COALESCE(d.delivered_at, d.ts)) FROM events d
                                      WHERE d.session_id = $2 AND d.delivery = 'delivered'),
                                     '-infinity'::timestamptz)))",
        )
        .bind(input)
        .bind(caller.id)
        .fetch_optional(&app.db)
        .await?;
        if let Some((chain, cap, by)) = row {
            return Ok(Some((input, chain, cap, by)));
        }
        tracing::debug!(session_id = %caller.id, %input, "turn_input is not the session's current input; the hub's last delivered one counts");
    }
    last_delivered(app, caller.id).await
}

/// The caps a new peer message of `caller` in `chain` must fit (SPEC §20): messages per
/// session and minute, messages per chain.
pub(crate) async fn admit(
    app: &AppState,
    caller: &SessionRow,
    chain: &Chain,
) -> Result<(), McpError> {
    let limits = &app.config.limits;
    // Without the copies a room makes of a message for its agents' inputs (`payload.room`): a post
    // counts once, as a send does.
    let in_chain: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM events
         WHERE type = 'peer.message' AND chain ->> 'chain_id' = $1 AND NOT (payload ? 'room')",
    )
    .bind(chain.chain_id.to_string())
    .fetch_one(&app.db)
    .await
    .map_err(internal)?;
    if in_chain >= limits.peer_messages_per_chain {
        return Err(err(
            error_code::LIMIT_EXCEEDED,
            format!(
                "one chain carries at most {} messages between sessions; a person has to continue it",
                limits.peer_messages_per_chain
            ),
        ));
    }
    if !crate::mcp::per_minute(
        app,
        "peer_messages",
        caller.id,
        limits.peer_messages_per_session_min,
    ) {
        return Err(crate::mcp::too_often("messages to other sessions"));
    }
    Ok(())
}

/// The chain of a new message, spawn or schedule of session `caller` (SPEC §7.1): its
/// call's chain moved on ([`next_chain`]) with the caller's mode for the cap (T39).
pub(crate) async fn outgoing_chain(
    app: &AppState,
    caller: &SessionRow,
    c: &McpCall,
    ask: bool,
) -> Result<Chain, McpError> {
    let turn = call_chain(app, caller, c).await.map_err(internal)?;
    let from = address(app, caller).await.map_err(internal)?;
    next_chain(
        turn,
        ask,
        sender_mode(caller),
        &from,
        app.config.limits.peer_hops_per_chain,
    )
}

/// The mode of session `s` for a cap: the lower of what the user asked for (T38) and what its
/// worker last reported, so a switch to a lower mode counts at once, before the worker
/// confirms it; `ask` before any report: what the hub does not know cannot lift a cap (T39). A
/// session whose permission requests an approver decides ranks as `auto`, though it runs in `ask`
/// (SPEC 0.300, [`PermissionMode::ranked`]).
pub fn sender_mode(s: &SessionRow) -> PermissionMode {
    session_mode(s).ranked(s.approver_id.is_some())
}

/// The mode the session's agent runs in for the rights of its own actions: the lower of the one
/// the owner asked for and the one the worker reported, `ask` until it reported (SPEC 0.313, a
/// live card's run).
pub fn session_mode(s: &SessionRow) -> PermissionMode {
    let asked = s.permission_mode.as_deref().and_then(PermissionMode::parse);
    let runs = s
        .effective_permission_mode
        .as_deref()
        .and_then(PermissionMode::parse)
        .unwrap_or(PermissionMode::Ask);
    asked.map_or(runs, |a| a.min(runs))
}

/// Whether the owner is asked before an action of the agent that `c` makes runs (SPEC 0.313,
/// 0.314: `hqc_card`, `hqc_api`): see [`asks_owner`], with the chain of `c`'s turn.
pub(crate) async fn owner_is_asked(
    app: &AppState,
    caller: &SessionRow,
    c: &McpCall,
) -> Result<bool, McpError> {
    let turn = call_chain(app, caller, c).await.map_err(internal)?;
    Ok(asks_owner(caller, turn.as_ref()))
}

/// Whether the owner is asked before an action of the agent made in a turn with chain `turn`
/// runs: the session's mode ([`session_mode`]) lowered to the turn's cap says `ask`, or the
/// session has an approver. Else the action runs at once.
pub(crate) fn asks_owner(caller: &SessionRow, turn: Option<&Chain>) -> bool {
    let mode = session_mode(caller);
    let mode = turn
        .and_then(|t| t.permission_cap)
        .map_or(mode, |cap| cap.min(mode));
    mode == PermissionMode::Ask || caller.approver_id.is_some()
}

/// The cap of a message sent in `mode` by `from` from a turn with chain `turn` (T39, SPEC
/// §7.1): the lowest mode of the sender and every session up the chain, i.e. the lower of
/// `mode` and the cap of the sender's turn; a human's turn has no cap. Below `allow_all`,
/// the session that set it: the first one up the chain in the cap's mode.
pub fn chain_cap(
    turn: Option<&Chain>,
    mode: PermissionMode,
    from: &str,
) -> (PermissionMode, Option<String>) {
    match turn.and_then(|t| Some((t.permission_cap?, t.capped_by.clone()))) {
        Some((cap, by)) if cap <= mode && cap < PermissionMode::AllowAll => {
            (cap, Some(by.unwrap_or_else(|| from.to_string())))
        }
        _ if mode < PermissionMode::AllowAll => (mode, Some(from.to_string())),
        _ => (PermissionMode::AllowAll, None),
    }
}

/// The chain of a new message from a turn with chain `turn`, sent by `from` running in
/// `mode`: a human's turn starts one, `hops` grows on every message and `depth` on every
/// ask; over a limit ([`MAX_DEPTH`] asks, `max_hops` messages: the hub's `peer_hops_per_chain`)
/// is an error, which only a human's turn gets past (SPEC §7.1). The cap is [`chain_cap`].
pub fn next_chain(
    turn: Option<Chain>,
    ask: bool,
    mode: PermissionMode,
    from: &str,
    max_hops: u8,
) -> Result<Chain, McpError> {
    let c = moved_on(turn, ask, mode, from);
    if c.depth > MAX_DEPTH {
        return Err(err(
            error_code::LIMIT_EXCEEDED,
            format!("asks nest at most {MAX_DEPTH} deep in one chain; a person has to continue it"),
        ));
    }
    if c.hops > max_hops {
        return Err(err(
            error_code::LIMIT_EXCEEDED,
            format!("one chain carries at most {max_hops} messages between sessions; a person has to continue it"),
        ));
    }
    Ok(c)
}

/// [`next_chain`] without the limits: what the turn's chain becomes with one more message. A
/// room's post carries it, as the agent's own `hqc_send` from that turn would (SPEC §7.1.1).
pub fn moved_on(turn: Option<Chain>, ask: bool, mode: PermissionMode, from: &str) -> Chain {
    let (permission_cap, capped_by) = chain_cap(turn.as_ref(), mode, from);
    match turn {
        None => Chain {
            chain_id: Uuid::now_v7(),
            depth: u8::from(ask),
            hops: 1,
            permission_cap: Some(permission_cap),
            capped_by,
        },
        Some(c) => Chain {
            chain_id: c.chain_id,
            depth: c.depth.saturating_add(u8::from(ask)),
            hops: c.hops.saturating_add(1),
            permission_cap: Some(permission_cap),
            capped_by,
        },
    }
}

/// What the stored chain `stored` of something that runs later (a schedule's run, a failed live
/// card's wake) becomes when it runs: its cap lowered to the mode of `creator`, the session that
/// made it, now (T40, SPEC §16), `capped_by` the creator's address. A stored `ask` cap stays; a
/// creator that is gone (`None`) counts as `ask`. An `auto` cap stored before 0.129 names no
/// session: the creator stands for it.
pub(crate) async fn capped_chain(
    app: &AppState,
    stored: &Value,
    creator: Option<&SessionRow>,
) -> anyhow::Result<Value> {
    let mut c: Chain = serde_json::from_value(stored.clone())?;
    let stored_cap = c.permission_cap.unwrap_or(PermissionMode::AllowAll);
    if stored_cap == PermissionMode::Ask {
        return Ok(stored.clone());
    }
    let lower = match creator {
        None => Some((
            PermissionMode::Ask,
            crate::schedules::GONE_CREATOR.to_string(),
        )),
        Some(s) => {
            let mode = sender_mode(s);
            if mode < stored_cap {
                Some((mode, address(app, s).await?))
            } else {
                None
            }
        }
    };
    match (lower, creator) {
        (Some((mode, by)), _) => {
            c.permission_cap = Some(mode);
            c.capped_by = Some(by);
        }
        (None, Some(s)) if stored_cap < PermissionMode::AllowAll && c.capped_by.is_none() => {
            c.capped_by = Some(address(app, s).await?);
        }
        _ => {}
    }
    Ok(serde_json::to_value(c)?)
}

/// What a `peer.message` says.
#[derive(Clone, Copy)]
struct Message<'a> {
    text: &'a str,
    files: &'a [Uuid],
    ask: bool,
    /// A send that goes with the reply to an ask of the target (T42): never queued.
    with_reply: bool,
    /// The id of the message, when it is not [`message_id`] of the call (a late reply, which is
    /// the hub's own message and not the call of anyone).
    id: Option<Uuid>,
    /// The `request_id` of the ask this message is the reply to ([`answer_joined`]): the
    /// asker's feed shows the reply of the ask and leaves the message out.
    reply_to_ask: Option<&'a str>,
}

/// Stores the `peer.message` of a call, or finds the one stored by an earlier copy of it.
/// An ask, and a send to a session that wakes on them, go to the input queue (`pending`);
/// other sends have no `delivery` (the send buffer, or the reply they go with).
async fn store_message(
    app: &AppState,
    caller: &SessionRow,
    t: &SessionRow,
    request_id: &str,
    m: Message<'_>,
    chain: &Chain,
) -> Result<EventRow, McpError> {
    let Message {
        text,
        files,
        ask,
        with_reply,
        id,
        reply_to_ask,
    } = m;
    let delivery = (ask || (t.wake_on_send && !with_reply)).then_some("pending");
    let from = address(app, caller).await.map_err(internal)?;
    let mut payload = json!({
        "from_session_id": caller.id,
        "from": from,
        "text": text,
        "mode": if ask { "ask" } else { "send" },
    });
    if ask {
        payload["request_id"] = json!(request_id);
    }
    if !files.is_empty() {
        payload["artifact_ids"] = json!(files);
    }
    if let Some(r) = reply_to_ask {
        payload["reply_to_ask"] = json!(r);
    }
    // Before the message exists: once it does, its input may reach the target's worker,
    // which downloads the files at once.
    link_files(app, t.id, files).await.map_err(internal)?;
    events::store_peer_message(
        app,
        t,
        id.unwrap_or_else(|| message_id(caller.id, request_id)),
        json!({"kind": "agent", "id": caller.id}),
        payload,
        serde_json::to_value(chain).map_err(internal)?,
        delivery,
    )
    .await
    .map_err(internal)
}

/// `hqc_send(text, session, artifact_ids?)`: `{to, delivery: queued | buffered |
/// with_reply}`. A send from the turn that answers an open ask of the target goes with the
/// reply ([`join_reply`]).
pub async fn send(app: &AppState, caller: &SessionRow, c: &McpCall) -> Result<Answer, McpError> {
    let a: SendArgs = args(c.args.clone())?;
    let id = message_id(caller.id, &c.request_id);
    if let Some(row) = db::event_by_id(&app.db, id).await.map_err(internal)? {
        // A repeat of a call that ran: the same answer (SPEC §5.2).
        let t = db::session(&app.db, row.session_id)
            .await
            .map_err(internal)?
            .ok_or_else(|| err(error_code::NOT_FOUND, "the target session is gone"))?;
        let to = address(app, &t).await.map_err(internal)?;
        if t.room_mode.is_some() {
            // The room's agents may not have got it the first time.
            let _room = crate::rooms::lock(app, t.id).await;
            crate::rooms::owner_message(app, &t, &row)
                .await
                .map_err(internal)?;
            return Ok(Answer::Now(send_result(&to, QUEUED, row.seq)));
        }
        let how = if row.delivery.is_some() {
            QUEUED
        } else if joined(app, t.id, id).await.map_err(internal)? {
            WITH_REPLY
        } else {
            BUFFERED
        };
        return Ok(Answer::Now(send_result(&to, how, row.seq)));
    }
    let (t, to) = checked_target(app, caller, &a.text, &a.session, false).await?;
    // An approver takes no message of a session (SPEC 0.300); the reply to its own ask that
    // joined the caller's turn is no message to it but the result of its call (SPEC 0.302).
    let to_approver = crate::approver::not_an_approver(app, caller, &t, &to).await;
    let files = checked_files(app, caller, &a.artifact_ids).await?;
    let chain = outgoing_chain(app, caller, c, false).await?;
    admit(app, caller, &chain).await?;
    if t.room_mode.is_some() {
        let row = into_room(app, caller, &t, &c.request_id, &a.text, &files, &chain).await?;
        tracing::info!(from = %caller.id, to = %t.id, "peer message sent to a room");
        return Ok(Answer::Now(send_result(&to, QUEUED, row.seq)));
    }
    let m = Message {
        text: &a.text,
        files: &files,
        ask: false,
        with_reply: true,
        id: None,
        reply_to_ask: None,
    };
    // A send from a turn on an ask of `t` goes with that turn's reply (T42), whichever other ask
    // of `t` joined an earlier turn; only otherwise it may answer an ask that joined the turn
    // (SPEC 0.302). Not to an approver: such a send is buffered into the asker when the ask
    // fails, and an approver takes no message of a session, so for it a send can only answer
    // its ask that joined the turn.
    if to_approver.is_ok() {
        if let Some((input, ..)) = call_input(app, caller, c).await.map_err(internal)? {
            if let Some(seq) = join_reply(app, caller, &t, input, &c.request_id, m, &chain).await? {
                tracing::info!(from = %caller.id, to = %t.id, "peer message goes with the reply");
                return Ok(Answer::Now(send_result(&to, WITH_REPLY, seq)));
            }
        }
    }
    if let Some(seq) = answer_joined(app, caller, &t, &c.request_id, m, &chain).await? {
        tracing::info!(from = %caller.id, to = %t.id, "peer message answers an ask that joined the turn");
        return Ok(Answer::Now(send_result(&to, WITH_REPLY, seq)));
    }
    to_approver?;
    let wake = t.wake_on_send;
    let m = Message {
        with_reply: false,
        ..m
    };
    let row = store_message(app, caller, &t, &c.request_id, m, &chain).await?;
    if wake {
        delivery::kick(app, t.id, false).await;
    } else {
        buffer(app, &t, &row, a.text.len())
            .await
            .map_err(internal)?;
    }
    tracing::info!(from = %caller.id, to = %t.id, wake, "peer message sent");
    Ok(Answer::Now(send_result(
        &to,
        if wake { QUEUED } else { BUFFERED },
        row.seq,
    )))
}

/// `text` from `caller`, a session that is none of the agents of `room`, as a message in the
/// room (SPEC §7.1.1), once per call: a `peer.message` from the caller without `delivery`, with
/// its `files` and the chain of the send (the inputs made from it continue it), stored under the room's lock and handed to the room's
/// agents as the owner's message is ([`crate::rooms::owner_message`]). The stored message.
pub(crate) async fn into_room(
    app: &AppState,
    caller: &SessionRow,
    room: &SessionRow,
    request_id: &str,
    text: &str,
    files: &[Uuid],
    chain: &Chain,
) -> Result<EventRow, McpError> {
    let from = address(app, caller).await.map_err(internal)?;
    let mut payload = json!({
        "from_session_id": caller.id,
        "from": from,
        "text": text,
        "mode": "send",
    });
    if !files.is_empty() {
        payload["artifact_ids"] = json!(files);
    }
    // Before the message exists: its agents' workers download the files once they get it.
    link_files(app, room.id, files).await.map_err(internal)?;
    // A room has no agent to deliver to: its agents get the message. A repeat finds the message
    // and gives an agent what it did not get the first time.
    let _room = crate::rooms::lock(app, room.id).await;
    // The room took it as it came: it shows as delivered to the sender.
    let row = events::store_peer_message_at(
        app,
        room,
        message_id(caller.id, request_id),
        json!({"kind": "agent", "id": caller.id}),
        payload,
        serde_json::to_value(chain).map_err(internal)?,
        None,
        Some(Utc::now()),
    )
    .await
    .map_err(internal)?;
    crate::rooms::owner_message(app, room, &row)
        .await
        .map_err(internal)?;
    Ok(row)
}

/// `delivery` of an `hqc_send` result (SPEC §7).
const QUEUED: &str = "queued";
const BUFFERED: &str = "buffered";
const WITH_REPLY: &str = "with_reply";

/// `message_seq`: the `seq` of the `peer.message` in the session it went to (T51), so the
/// sender's client can show when it was delivered.
fn send_result(to: &str, delivery: &str, message_seq: i64) -> Value {
    json!({"to": to, "delivery": delivery, "message_seq": message_seq})
}

/// A send of `caller` to `t` from the turn on input `input` (T42, SPEC §7.1): if that input
/// is the question of an ask of `t` still open (and not one that joined a turn, whose reply is a
/// send, [`answer_joined`]), the message is stored in `t` without
/// `delivery`, kept on the ask (`payload.joined`) instead of the send buffer, and goes with
/// the reply ([`on_final`]). The ask's row stays locked from the check until the message is
/// on it, so the reply cannot close the ask in between and leave the message behind. The
/// stored message's `seq`; `None`: no such ask, nothing stored.
async fn join_reply(
    app: &AppState,
    caller: &SessionRow,
    t: &SessionRow,
    input: Uuid,
    request_id: &str,
    m: Message<'_>,
    chain: &Chain,
) -> Result<Option<i64>, McpError> {
    let mut tx = app.db.begin().await.map_err(internal)?;
    let ask: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM pending_requests
         WHERE kind = 'ask' AND closed_at IS NULL AND session_id = $1
           AND payload ->> 'target_session_id' = $2 AND payload ->> 'event_id' = $3
           AND NOT payload @> '{\"joined_turn\": true}'
         FOR UPDATE",
    )
    .bind(t.id)
    .bind(caller.id.to_string())
    .bind(input.to_string())
    .fetch_optional(&mut *tx)
    .await
    .map_err(internal)?;
    let Some(ask) = ask else {
        return Ok(None);
    };
    let row = store_message(app, caller, t, request_id, m, chain).await?;
    sqlx::query(
        "UPDATE pending_requests
         SET payload = jsonb_set(payload, '{joined}',
                                 COALESCE(payload -> 'joined', '[]'::jsonb) || to_jsonb($2::text)),
             updated_at = now()
         WHERE id = $1",
    )
    .bind(ask)
    .bind(row.event_id.to_string())
    .execute(&mut *tx)
    .await
    .map_err(internal)?;
    tx.commit().await.map_err(internal)?;
    Ok(Some(row.seq))
}

/// A send of `caller` to `t` while `t` has asked it something whose question joined the turn
/// that runs now (`payload.joined_turn`, SPEC 0.302): the first one is the reply. The ask closes
/// with the text as its reply and the files of the send, the message is stored in `t` without
/// `delivery` as a send that goes with the reply is ([`join_reply`]), and the asking worker gets
/// the answer. The ask's row stays locked from the check until it is closed. With two such asks
/// open the oldest is answered, the next send answers the other. An ask that timed out is not
/// answered: the send goes on as any send. The stored message's `seq`; `None`: no such open ask,
/// nothing stored.
async fn answer_joined(
    app: &AppState,
    caller: &SessionRow,
    t: &SessionRow,
    request_id: &str,
    m: Message<'_>,
    chain: &Chain,
) -> Result<Option<i64>, McpError> {
    let mut tx = app.db.begin().await.map_err(internal)?;
    let ask: Option<PendingRow> = sqlx::query_as(&format!(
        r#"SELECT {PENDING_COLS} FROM pending_requests
           WHERE kind = 'ask' AND session_id = $1 AND payload ->> 'target_session_id' = $2
             AND payload @> '{{"joined_turn": true}}' AND closed_at IS NULL
           ORDER BY created_at LIMIT 1 FOR UPDATE"#
    ))
    .bind(t.id)
    .bind(caller.id.to_string())
    .fetch_optional(&mut *tx)
    .await
    .map_err(internal)?;
    let Some(p) = ask else {
        return Ok(None);
    };
    let m = Message {
        reply_to_ask: Some(&p.request_id),
        ..m
    };
    let row = store_message(app, caller, t, request_id, m, chain).await?;
    let question = ask_question(&p.payload);
    // Only the files of the send itself: the header of a joined ask says to return files in
    // `files` of `hqc_send`.
    let files = match question {
        Some(q) => {
            let rows = owned_artifacts(app, caller.owner_id, m.files)
                .await
                .map_err(internal)?;
            reply_artifacts(app, caller.id, t.id, q, rows)
                .await
                .map_err(internal)?
        }
        None => Vec::new(),
    };
    let mut result = json!({"from": p.payload["to"], "reply": m.text});
    if !files.is_empty() {
        result["files"] = serde_json::to_value(&files).map_err(internal)?;
    }
    if let Some(q) = question {
        if let Some(q) = db::event_by_id(&app.db, q).await.map_err(internal)? {
            result["message_seq"] = json!(q.seq);
        }
    }
    let frame = result_frame(McpResult::ok(&p.request_id, result));
    sqlx::query(
        "UPDATE pending_requests SET closed_at = now(), result = $2, updated_at = now(),
                payload = payload || jsonb_build_object('reply_send_id', $3::text)
         WHERE id = $1",
    )
    .bind(p.id)
    .bind(&frame)
    .bind(row.event_id.to_string())
    .execute(&mut *tx)
    .await
    .map_err(internal)?;
    tx.commit().await.map_err(internal)?;
    sent(app, p, frame).await;
    Ok(Some(row.seq))
}

/// Whether message `event_id` went with the reply to an ask of session `asker`: kept on it
/// ([`join_reply`]) or the reply itself ([`answer_joined`]).
async fn joined(app: &AppState, asker: Uuid, event_id: Uuid) -> anyhow::Result<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM pending_requests
                        WHERE kind = 'ask' AND session_id = $1
                          AND (payload -> 'joined' ? $2 OR payload ->> 'reply_send_id' = $2))",
    )
    .bind(asker)
    .bind(event_id.to_string())
    .fetch_one(&app.db)
    .await?)
}

/// The messages joined to an ask (`payload.joined`).
fn joined_of(payload: &Value) -> Vec<Uuid> {
    payload
        .get("joined")
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_default()
}

/// `hqc_ask(text, session, timeout_s?, artifact_ids?)`: answered later with `{from, reply,
/// files?}`.
pub async fn ask(app: &AppState, caller: &SessionRow, c: &McpCall) -> Result<Answer, McpError> {
    let a: AskArgs = args(c.args.clone())?;
    if let Some(p) = db::request_by_id(&app.db, caller.id, "ask", &c.request_id)
        .await
        .map_err(internal)?
    {
        // A repeat (SPEC §5.2): still open, or its stored answer.
        return match (p.closed_at, p.result) {
            (None, _) => Ok(Answer::Later),
            (Some(_), Some(frame)) => {
                result_acked(app, p.id).await.map_err(internal)?;
                let r: McpResult =
                    serde_json::from_value(frame["payload"].clone()).map_err(internal)?;
                r.outcome().map(Answer::Now)
            }
            (Some(_), None) => Err(err(error_code::UNAVAILABLE, "the call was cancelled")),
        };
    }
    let max = u64::from(app.config.timing.ask_timeout_s);
    let timeout = match a.timeout_s {
        Some(0) => {
            return Err(err(
                error_code::INVALID_ARGS,
                "timeout_s must be at least 1",
            ))
        }
        Some(t) => t.min(max),
        None => max,
    };
    let (t, to) = checked_target(app, caller, &a.text, &a.session, true).await?;
    if t.paused_at.is_some() {
        // No silent wait for its timeout: nothing answers until it is resumed (SPEC §7.1, §17.3).
        return Err(err(
            error_code::UNAVAILABLE,
            format!("{to} is paused; it takes no questions until it is resumed"),
        ));
    }
    let files = checked_files(app, caller, &a.artifact_ids).await?;
    let chain = outgoing_chain(app, caller, c, true).await?;
    let open: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pending_requests
         WHERE kind = 'ask' AND session_id = $1 AND closed_at IS NULL",
    )
    .bind(caller.id)
    .fetch_one(&app.db)
    .await
    .map_err(internal)?;
    let max_open = app.config.limits.open_asks_per_session;
    if open >= max_open {
        return Err(err(
            error_code::LIMIT_EXCEEDED,
            format!("this session already waits for {open} replies; at most {max_open} at once"),
        ));
    }
    // The message is delivered before the request opens, so the id is checked first.
    if db::request_id_held_by_other_kind(&app.db, "ask", caller.id, &c.request_id)
        .await
        .map_err(internal)?
    {
        return Err(err(error_code::UNAVAILABLE, db::REQUEST_ID_TAKEN));
    }
    admit(app, caller, &chain).await?;
    let m = Message {
        text: &a.text,
        files: &files,
        ask: true,
        with_reply: false,
        id: None,
        reply_to_ask: None,
    };
    let row = store_message(app, caller, &t, &c.request_id, m, &chain).await?;
    let expires_at = Utc::now() + chrono::TimeDelta::seconds(timeout as i64);
    let opened = db::open_request_as(
        &app.db,
        "ask",
        caller.id,
        &c.request_id,
        &json!({"target_session_id": t.id, "event_id": row.event_id, "to": to}),
        Some(expires_at),
        caller.worker_id,
    )
    .await
    .map_err(internal)?;
    if opened == db::Opened::Taken {
        // Only a race: the check above ran before the message was stored.
        return Err(err(error_code::UNAVAILABLE, db::REQUEST_ID_TAKEN));
    }
    tracing::info!(from = %caller.id, to = %t.id, request_id = %c.request_id, timeout, "peer ask");
    // A request the target has open now shows in the caller too (SPEC §10.1).
    app.requests_changed(caller.owner_id);
    delivery::kick(app, t.id, false).await;
    Ok(Answer::Later)
}

// ---------------------------------------------------------------- the send buffer

/// Adds a message to the session's send buffer and drops the oldest beyond the limits.
pub(crate) async fn buffer(
    app: &AppState,
    t: &SessionRow,
    row: &EventRow,
    bytes: usize,
) -> anyhow::Result<()> {
    sqlx::query(
        "INSERT INTO peer_buffer (event_id, session_id, seq, bytes) VALUES ($1, $2, $3, $4)
         ON CONFLICT (event_id) DO NOTHING",
    )
    .bind(row.event_id)
    .bind(t.id)
    .bind(row.seq)
    .bind(i32::try_from(bytes).unwrap_or(i32::MAX))
    .execute(&app.db)
    .await?;
    let evicted = sqlx::query(
        "WITH b AS (
             SELECT event_id,
                    row_number() OVER (ORDER BY seq DESC) AS n,
                    sum(bytes) OVER (ORDER BY seq DESC) AS total
             FROM peer_buffer WHERE session_id = $1)
         DELETE FROM peer_buffer WHERE event_id IN
             (SELECT event_id FROM b WHERE n > $2 OR total > $3)",
    )
    .bind(t.id)
    .bind(MAX_BUFFER_MESSAGES)
    .bind(MAX_BUFFER_BYTES)
    .execute(&app.db)
    .await?
    .rows_affected();
    if evicted > 0 {
        tracing::info!(session_id = %t.id, evicted, "send buffer full, oldest messages dropped");
        events::system(
            app,
            t,
            PEER_EVICTED,
            &format!(
                "{evicted} message(s) from other sessions were dropped unread: the session keeps at most \
                 {MAX_BUFFER_MESSAGES} messages / {} KB until its next input",
                MAX_BUFFER_BYTES / 1024
            ),
        )
        .await?;
    }
    Ok(())
}

/// The buffered messages input `input` carries in `peer_prefix`: when it is sent for the
/// first time, those not carried by another input still pending, in `seq` order; when it is
/// sent again (a reconnect), exactly those it carried then and that are still buffered. They
/// stay in the buffer until its `ack`. Taking newer ones into a resent input would let its
/// `ack` clear them although the agent may have got the first frame, without them (T32).
///
/// With them the input's turn takes the lowest cap (T40, SPEC §7.1): the lowest cap below
/// `allow_all` among them, named by the first message with it (its `capped_by`); it is kept
/// in `input_caps` for the header and for what the turn sends ([`input_chain`]).
pub async fn take_prefix(app: &AppState, session_id: Uuid, input: Uuid) -> anyhow::Result<Prefix> {
    let first =
        sqlx::query("INSERT INTO input_prefix (event_id) VALUES ($1) ON CONFLICT DO NOTHING")
            .bind(input)
            .execute(&app.db)
            .await?
            .rows_affected()
            == 1;
    let rows: Vec<(Uuid, Value, DateTime<Utc>, Option<Value>)> = if first {
        sqlx::query_as(
            "WITH c AS (
                 UPDATE peer_buffer b SET carried_by = $2
                 WHERE b.session_id = $1
                   AND NOT EXISTS (SELECT 1 FROM events e WHERE e.event_id = b.carried_by
                                     AND e.event_id <> $2 AND e.delivery = 'pending')
                 RETURNING b.event_id, b.seq)
             SELECT e.event_id, e.payload, e.ts, e.chain FROM c JOIN events e ON e.event_id = c.event_id
             ORDER BY c.seq",
        )
        .bind(session_id)
        .bind(input)
        .fetch_all(&app.db)
        .await?
    } else {
        sqlx::query_as(
            "SELECT e.event_id, e.payload, e.ts, e.chain FROM peer_buffer b JOIN events e ON e.event_id = b.event_id
             WHERE b.session_id = $1 AND b.carried_by = $2 ORDER BY b.seq",
        )
        .bind(session_id)
        .bind(input)
        .fetch_all(&app.db)
        .await?
    };
    let from = |p: &Value| p["from"].as_str().unwrap_or("?").to_string();
    let mut cap: Option<(PermissionMode, String)> = None;
    for (_, p, _, chain) in &rows {
        let Some(c) = chain
            .clone()
            .and_then(|c| serde_json::from_value::<Chain>(c).ok())
        else {
            continue;
        };
        let Some(m) = c.permission_cap.filter(|m| *m < PermissionMode::AllowAll) else {
            continue;
        };
        if cap.as_ref().is_none_or(|(low, _)| m < *low) {
            cap = Some((m, c.capped_by.unwrap_or_else(|| from(p))));
        }
    }
    if let Some((m, by)) = &cap {
        sqlx::query(
            "INSERT INTO input_caps (event_id, permission_cap, capped_by) VALUES ($1, $2, $3)
             ON CONFLICT DO NOTHING",
        )
        .bind(input)
        .bind(m.as_str())
        .bind(by)
        .execute(&app.db)
        .await?;
    }
    Ok(Prefix {
        messages: rows
            .iter()
            .map(|(id, p, ts, _)| PeerPrefix {
                from: from(p),
                text: p["text"].as_str().unwrap_or_default().to_string(),
                ts: *ts,
                event_id: Some(*id),
                artifact_ids: p
                    .get("artifact_ids")
                    .and_then(|v| serde_json::from_value(v.clone()).ok())
                    .unwrap_or_default(),
                reaction: delivery::is_peer_reaction(p),
            })
            .collect(),
        cap: cap.map(|(m, _)| m),
    })
}

/// What [`take_prefix`] gives an input.
pub struct Prefix {
    /// Its `peer_prefix`.
    pub messages: Vec<PeerPrefix>,
    /// The lowest cap below `allow_all` among them (T40).
    pub cap: Option<PermissionMode>,
}

/// Input `input` reached the agent: the messages it carried leave the buffer. They keep no
/// `delivery`, but get `delivered_at` (T51), which the sender's client shows.
pub async fn delivered(app: &AppState, input: Uuid) -> anyhow::Result<()> {
    sqlx::query(
        "UPDATE events SET delivered_at = now()
         WHERE event_id IN (SELECT event_id FROM peer_buffer WHERE carried_by = $1)
           AND delivered_at IS NULL",
    )
    .bind(input)
    .execute(&app.db)
    .await?;
    sqlx::query("DELETE FROM peer_buffer WHERE carried_by = $1")
        .bind(input)
        .execute(&app.db)
        .await?;
    sqlx::query("DELETE FROM input_prefix WHERE event_id = $1")
        .bind(input)
        .execute(&app.db)
        .await?;
    Ok(())
}

// ---------------------------------------------------------------- answers to asks

fn result_frame(r: McpResult) -> Value {
    json!({"type": "mcp.result", "payload": r})
}

/// The worker acknowledged the result of request `id` (a cancellation or rejection is not an
/// acknowledgement: those call [`db::result_delivered`]). For the reply to an ask this is the
/// time the reply reached the asker: the first one is kept on the ask
/// (`payload.reply_delivered_at`), and the target's subscribers get the reply's event again
/// with `reply_delivered_at` (SPEC §6).
pub async fn result_acked(app: &AppState, id: Uuid) -> anyhow::Result<()> {
    let first: Option<(Uuid, DateTime<Utc>)> = sqlx::query_as(
        "UPDATE pending_requests
         SET result_delivered_at = now(),
             payload = payload || jsonb_build_object('reply_delivered_at', now())
         WHERE id = $1 AND kind = 'ask' AND payload ? 'reply_event_id'
           AND NOT payload ? 'reply_delivered_at'
         RETURNING (payload ->> 'reply_event_id')::uuid,
                   (payload ->> 'reply_delivered_at')::timestamptz",
    )
    .bind(id)
    .fetch_optional(&app.db)
    .await?;
    let Some((reply, at)) = first else {
        return Ok(db::result_delivered(&app.db, id).await?);
    };
    if let Some(row) = db::event_by_id(&app.db, reply).await? {
        let mut event = row.to_json();
        event["reply_delivered_at"] = json!(at);
        app.notify(Notice::Resent {
            session_id: row.session_id,
            seq: row.seq,
            event,
        });
    }
    Ok(())
}

/// Closes an open ask without a reply (`error`) and sends that to the asking worker; the
/// messages joined to it go to the asker's send buffer after all ([`rebuffer`]). `late`: it
/// timed out, and the reply that comes later is forwarded as a message ([`forward_late`]).
async fn fail(app: &AppState, p: PendingRow, error: McpError, late: bool) -> anyhow::Result<()> {
    let frame = result_frame(McpResult::err(&p.request_id, &error.code, error.message));
    let Some(joined) = close_ask(app, p.id, Some(&frame), late).await? else {
        return Ok(());
    };
    rebuffer(app, p.session_id, &joined).await?;
    sent(app, p, frame).await;
    Ok(())
}

/// The asking worker gets the closed ask's answer `frame`.
async fn sent(app: &AppState, p: PendingRow, frame: Value) {
    requests::changed_in(app, p.session_id).await;
    requests::deliver_result(
        app,
        &PendingRow {
            result: Some(frame),
            ..p
        },
    )
    .await;
}

/// Closes ask `id` with `result` unless it is closed already (`None`); the messages joined
/// to it. The update waits for a [`join_reply`] holding the row and then sees its message.
/// `late` marks it as waiting for a reply that is forwarded when it comes (`payload.late`).
async fn close_ask(
    app: &AppState,
    id: Uuid,
    result: Option<&Value>,
    late: bool,
) -> anyhow::Result<Option<Vec<Uuid>>> {
    let payload: Option<Value> = sqlx::query_scalar(
        r#"UPDATE pending_requests
           SET closed_at = now(), result = $2, updated_at = now(),
               payload = CASE WHEN $3 THEN payload || '{"late": true}'::jsonb ELSE payload END
           WHERE id = $1 AND closed_at IS NULL RETURNING payload"#,
    )
    .bind(id)
    .bind(result)
    .bind(late)
    .fetch_optional(&app.db)
    .await?;
    Ok(payload.as_ref().map(joined_of))
}

/// Messages joined to an ask that closed without a reply (T42): they wait in the asker's send
/// buffer like any send, so nothing the target sent is lost.
async fn rebuffer(app: &AppState, asker: Uuid, joined: &[Uuid]) -> anyhow::Result<()> {
    if joined.is_empty() {
        return Ok(());
    }
    let Some(s) = db::session(&app.db, asker).await? else {
        return Ok(());
    };
    for id in joined {
        if let Some(row) = db::event_by_id(&app.db, *id).await? {
            let bytes = row.payload["text"].as_str().map_or(0, str::len);
            buffer(app, &s, &row, bytes).await?;
        }
    }
    tracing::info!(session_id = %asker, messages = joined.len(), "an ask closed without a reply; its joined messages are buffered");
    Ok(())
}

/// Separates the final message of a reply from a message the target sent with `hqc_send`
/// during the answering turn (T42), and two such messages.
pub const JOINED_SEPARATOR: &str = "\n\n--- sent with hqc_send while answering ---\n";

/// A final `agent.message` of session `s` (at `seq`) with `text`, `in_reply_to` the input of its
/// turn: the reply to the ask of `s` that delivered `in_reply_to` as the question of a turn of its
/// own (SPEC §7.1), with the files of the answering turn ([`reply_files`]) and the messages the
/// turn sent to the asker (T42), their texts after `text`. An ask whose question joined a running
/// turn (`payload.joined_turn`, SPEC 0.302) is not answered so, whatever input the final message
/// names: its reply is a send ([`answer_joined`]). The ask's row is locked from reading its
/// joined messages until it is closed, so a [`join_reply`] either comes before and is in the
/// reply, or finds it closed. An ask of a turn of its own that timed out and waits for its reply
/// (`payload.late`) is answered by a message instead ([`forward_late`]).
///
/// The ask keeps the final message's id (`payload.reply_event_id`) for the time its result is
/// acknowledged ([`result_acked`]), and the result has the question's `seq` in the target
/// (`message_seq`, T51).
pub async fn on_final(
    app: &AppState,
    s: &SessionRow,
    in_reply_to: Uuid,
    text: &str,
    reply: (Uuid, i64),
) -> anyhow::Result<()> {
    if let Some(p) = ask_of_question(app, in_reply_to).await? {
        if p.payload["target_session_id"].as_str() == Some(&s.id.to_string())
            && !is_joined_turn(&p.payload)
            && (p.closed_at.is_none() || p.payload["late"] == true)
        {
            answer_ask(app, s, p, in_reply_to, text, reply).await?;
        }
    }
    Ok(())
}

/// The ask whose question is event `question` of its target (a `peer.message` of mode `ask`): its
/// row is found by the asker and the call's `request_id`, which the question carries, through the
/// unique index of `(session_id, kind, request_id)`, so no scan of the table is made for a final
/// message that answers nothing. `None`: `question` is no ask's question, or its row is gone.
async fn ask_of_question(app: &AppState, question: Uuid) -> anyhow::Result<Option<PendingRow>> {
    let Some(q) = db::event_by_id(&app.db, question).await? else {
        return Ok(None);
    };
    if q.kind != "peer.message" || q.payload["mode"] != "ask" {
        return Ok(None);
    }
    let (Some(asker), Some(request_id)) = (
        q.payload["from_session_id"]
            .as_str()
            .and_then(|a| a.parse::<Uuid>().ok()),
        q.payload["request_id"].as_str(),
    ) else {
        return Ok(None);
    };
    Ok(sqlx::query_as(&format!(
        "SELECT {PENDING_COLS} FROM pending_requests
         WHERE session_id = $1 AND kind = 'ask' AND request_id = $2
           AND payload ->> 'event_id' = $3"
    ))
    .bind(asker)
    .bind(request_id)
    .bind(question.to_string())
    .fetch_optional(&app.db)
    .await?)
}

/// Whether the ask with `payload` has its question in a turn that is not its own
/// (`payload.joined_turn`, SPEC 0.302).
fn is_joined_turn(payload: &Value) -> bool {
    payload["joined_turn"] == true
}

/// The final message `text` of session `s` (`reply`: its event id and `seq`; `in_reply_to`: the
/// input of its turn) answers ask `p` of it, as [`on_final`] says. The row is read again under
/// its lock, whatever [`on_final`] saw: the timeout may have closed it since, and then it is a
/// late ask that the reply is forwarded to ([`forward_late`]), not one that waits for nothing.
async fn answer_ask(
    app: &AppState,
    s: &SessionRow,
    p: PendingRow,
    in_reply_to: Uuid,
    text: &str,
    reply: (Uuid, i64),
) -> anyhow::Result<()> {
    let (reply_id, seq) = reply;
    let mut tx = app.db.begin().await?;
    let locked: Option<(Value, bool)> = sqlx::query_as(
        "SELECT payload, closed_at IS NOT NULL FROM pending_requests WHERE id = $1 FOR UPDATE",
    )
    .bind(p.id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((payload, closed)) = locked else {
        return Ok(());
    };
    if closed {
        tx.rollback().await?;
        if payload.get("late").and_then(Value::as_bool) == Some(true) {
            forward_late(app, s, &p, in_reply_to, text, seq).await?;
        }
        return Ok(());
    }
    let joined: Vec<(Value,)> =
        sqlx::query_as("SELECT payload FROM events WHERE event_id = ANY($1) ORDER BY seq")
            .bind(joined_of(&payload))
            .fetch_all(&app.db)
            .await?;
    let mut reply = text.to_string();
    let mut sent_files: Vec<Uuid> = Vec::new();
    for (m,) in &joined {
        reply.push_str(JOINED_SEPARATOR);
        reply.push_str(m["text"].as_str().unwrap_or_default());
        if let Some(ids) = m.get("artifact_ids") {
            sent_files.extend(serde_json::from_value::<Vec<Uuid>>(ids.clone()).unwrap_or_default());
        }
    }
    let to = p.payload["to"].as_str().unwrap_or_default().to_string();
    let files = reply_files(app, s, p.session_id, in_reply_to, 0, seq, &sent_files).await?;
    tracing::info!(session_id = %p.session_id, request_id = %p.request_id, files = files.len(), joined = joined.len(), "peer ask answered");
    let mut result = json!({"from": to, "reply": reply});
    if !files.is_empty() {
        result["files"] = serde_json::to_value(&files)?;
    }
    if let Some(q) = db::event_by_id(&app.db, in_reply_to).await? {
        result["message_seq"] = json!(q.seq);
    }
    let frame = result_frame(McpResult::ok(&p.request_id, result));
    sqlx::query(
        "UPDATE pending_requests SET closed_at = now(), result = $2, updated_at = now(),
                payload = payload || jsonb_build_object('reply_event_id', $3::text)
         WHERE id = $1",
    )
    .bind(p.id)
    .bind(&frame)
    .bind(reply_id.to_string())
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    sent(app, p, frame).await;
    Ok(())
}

/// The question of an ask (`payload.event_id`).
fn ask_question(payload: &Value) -> Option<Uuid> {
    payload["event_id"].as_str().and_then(|q| q.parse().ok())
}

/// The reply to ask `p`, which timed out (`payload.late`), has come as the final message `text`
/// of its target `s` (at `seq`, its turn on input `in_reply_to`, the ask's question): it goes to
/// the asker as a message from `s` (SPEC 0.302), a `send` delivered as any send is ([`send`]). It
/// carries the chain the target's own `hqc_send` from that turn would carry (T39, as a room's
/// post does): the question's chain (the turn's own, T40) moved on with the target's mode, so its
/// cap is the lower of the asker's and the target's, and a target held down is not raised by
/// what it answers. The message id comes from the ask, so a second forward stores and buffers
/// nothing again. The ask waits no more. An asker that is archived or gone gets nothing, and so
/// does one that takes no message of a session now, as [`send`] would refuse it: an approver
/// (SPEC 0.300) or one driven from VS Code (§9.3).
async fn forward_late(
    app: &AppState,
    s: &SessionRow,
    p: &PendingRow,
    in_reply_to: Uuid,
    text: &str,
    seq: i64,
) -> anyhow::Result<()> {
    let id = crate::mcp::once_id("peer.late_reply", p.session_id, &p.request_id);
    if let (Some(question), Some(asker), None) = (
        ask_question(&p.payload),
        db::session(&app.db, p.session_id).await?,
        db::event_by_id(&app.db, id).await?,
    ) {
        if !asker.archived
            && asker.locked_by != "vscode"
            && !db::is_approver(&app.db, asker.id).await?
        {
            if let Some(input) = db::event_by_id(&app.db, in_reply_to).await? {
                let turn = Some(crate::rooms::turn_chain(app, s.id, &input).await?);
                let from = address(app, s).await?;
                let chain = moved_on(turn, false, sender_mode(s), &from);
                let files: Vec<Uuid> = reply_files(app, s, asker.id, question, 0, seq, &[])
                    .await?
                    .iter()
                    .map(|f| f.artifact_id)
                    .collect();
                let note = format!(
                    "[hqc] Late reply to your hqc_ask (request_id={}), which timed out before \
                     the answer came:\n\n{text}",
                    p.request_id
                );
                let m = Message {
                    text: &note,
                    files: &files,
                    ask: false,
                    with_reply: false,
                    id: Some(id),
                    reply_to_ask: None,
                };
                let row = store_message(app, s, &asker, &p.request_id, m, &chain)
                    .await
                    .map_err(|e| anyhow::anyhow!("{}", e.message))?;
                tracing::info!(session_id = %asker.id, request_id = %p.request_id, from = %s.id, "a late reply to an ask is forwarded as a message");
                if asker.wake_on_send {
                    delivery::kick(app, asker.id, false).await;
                } else {
                    buffer(app, &asker, &row, note.len()).await?;
                }
            }
        }
    }
    clear_late(app, p.id).await
}

/// Ask `id` waits for a late reply no more.
async fn clear_late(app: &AppState, id: Uuid) -> anyhow::Result<()> {
    sqlx::query("UPDATE pending_requests SET payload = payload - 'late' WHERE id = $1")
        .bind(id)
        .execute(&app.db)
        .await?;
    Ok(())
}

/// The question of an ask joined a running turn (`mode` of `row`, a delivered `peer.message`, is
/// `ask`; SPEC 0.302): the turn has no input of its own to carry the ask's reply, so the ask is
/// marked (`payload.joined_turn`) for the reply to come as the target's first `hqc_send` to the
/// asker ([`answer_joined`]). No final message answers it, so a reply that waited for a final
/// message is not forwarded for it either: `late` is cleared. Whatever the hub thinks of the
/// target's turn: the ack says the question is in a turn.
pub async fn question_joined(app: &AppState, row: &EventRow) -> anyhow::Result<()> {
    if row.payload["mode"] != "ask" {
        return Ok(());
    }
    if let Some(p) = ask_of_question(app, row.event_id).await? {
        sqlx::query(
            "UPDATE pending_requests
             SET payload = (payload - 'late') || '{\"joined_turn\": true}'::jsonb,
                 updated_at = now()
             WHERE id = $1",
        )
        .bind(p.id)
        .execute(&app.db)
        .await?;
    }
    Ok(())
}

/// The files of a reply (T41, SPEC §7.1): the artifacts of the `attachment` events of
/// session `s` in the answering turn, after the question `question` (or `since`, a `seq` of `s`,
/// when that is later) and after the last end of a turn before the final message at `seq` (a
/// question that came while a turn ran waited for a turn of its own, SPEC §6), oldest first, once
/// each, at most [`MAX_FILES`]. Only artifacts of the session's owner count: a worker
/// may write `attachment` events of its own, and the id of another owner's artifact in one
/// must not reach the asking worker. Then `sent`, the files of the messages the turn sent to
/// the asker (T42), in order. They are linked to the asking session `asker`, so its worker may
/// download them.
pub async fn reply_files(
    app: &AppState,
    s: &SessionRow,
    asker: Uuid,
    question: Uuid,
    since: i64,
    seq: i64,
    sent: &[Uuid],
) -> anyhow::Result<Vec<ReplyArtifact>> {
    let mut rows: Vec<(Uuid, String, String)> = sqlx::query_as(
        r#"WITH q AS (SELECT seq FROM events WHERE event_id = $3 AND session_id = $1)
         SELECT a.id, a.name, a.kind FROM events e
         JOIN artifacts a ON a.id::text = e.payload ->> 'artifact_id'
         WHERE e.session_id = $1 AND e.type = 'attachment' AND a.owner_id = $2
           AND e.seq > (SELECT seq FROM q)
           AND e.seq > COALESCE((SELECT max(t.seq) FROM events t
                                 WHERE t.session_id = $1 AND t.seq > (SELECT seq FROM q)
                                   AND t.seq < $4
                                   AND ((t.type = 'agent.message' AND t.payload @> '{"final": true}')
                                        OR (t.type = 'status'
                                            AND t.payload ->> 'state' IN ('idle', 'error'))
                                        OR (t.type = 'system'
                                            AND t.payload ->> 'code' = 'turn_lost'))), 0)
           AND e.seq > $5 AND e.seq < $4
         ORDER BY e.seq"#,
    )
    .bind(s.id)
    .bind(s.owner_id)
    .bind(question)
    .bind(seq)
    .bind(since)
    .fetch_all(&app.db)
    .await?;
    if !sent.is_empty() {
        rows.extend(owned_artifacts(app, s.owner_id, sent).await?);
    }
    reply_artifacts(app, s.id, asker, question, rows).await
}

/// `(id, name, kind)` of the artifacts among `ids` that belong to `owner`, in the order of
/// `ids`. Their owner and link were checked by `hqc_send` already; the owner again, because an
/// id from elsewhere must not reach the asking worker.
async fn owned_artifacts(
    app: &AppState,
    owner: Uuid,
    ids: &[Uuid],
) -> anyhow::Result<Vec<(Uuid, String, String)>> {
    let found: Vec<(Uuid, String, String)> =
        sqlx::query_as("SELECT id, name, kind FROM artifacts WHERE id = ANY($1) AND owner_id = $2")
            .bind(ids)
            .bind(owner)
            .fetch_all(&app.db)
            .await?;
    Ok(ids
        .iter()
        .filter_map(|id| found.iter().find(|f| f.0 == *id).cloned())
        .collect())
}

/// The artifacts `rows` of a reply to `question` by session `from`, once each, at most
/// [`MAX_FILES`], linked to the asking session `asker`.
async fn reply_artifacts(
    app: &AppState,
    from: Uuid,
    asker: Uuid,
    question: Uuid,
    rows: Vec<(Uuid, String, String)>,
) -> anyhow::Result<Vec<ReplyArtifact>> {
    let mut files: Vec<ReplyArtifact> = Vec::new();
    for (id, name, kind) in rows {
        if files.iter().any(|f| f.artifact_id == id) {
            continue;
        }
        if files.len() == MAX_FILES {
            tracing::warn!(session_id = %from, %question, "the files of a reply beyond {MAX_FILES} are left out");
            break;
        }
        files.push(ReplyArtifact {
            artifact_id: id,
            name,
            kind: serde_json::from_value(Value::String(kind)).unwrap_or(ArtifactKind::File),
        });
    }
    let ids: Vec<Uuid> = files.iter().map(|f| f.artifact_id).collect();
    link_files(app, asker, &ids).await?;
    Ok(files)
}

/// The turn of session `s` on its last delivered input was lost (its process stopped, SPEC
/// §17.3): an ask that input carried gets no reply any more, so it fails now instead of at
/// its timeout. The input is not delivered again.
pub async fn turn_lost(app: &AppState, s: &SessionRow) -> anyhow::Result<()> {
    fail_turn(app, s, None, "lost", |to| {
        format!("{to} lost its turn on the question (its agent stopped); ask again")
    })
    .await
}

/// Session `s` was archived (SPEC §17.4): its process is killed and no turn of it answers any
/// ask, so every open ask on it fails now, whichever input it carried or whether its question
/// joined a turn, and an ask that timed out waits for no late reply. The turn is closed by the
/// archive itself, so no `turn_lost` comes after it.
pub async fn archived(app: &AppState, s: &SessionRow) -> anyhow::Result<()> {
    let open: Vec<PendingRow> = sqlx::query_as(&format!(
        "SELECT {PENDING_COLS} FROM pending_requests
         WHERE kind = 'ask' AND closed_at IS NULL AND payload ->> 'target_session_id' = $1"
    ))
    .bind(s.id.to_string())
    .fetch_all(&app.db)
    .await?;
    for p in open {
        let to = p.payload["to"]
            .as_str()
            .unwrap_or("the session")
            .to_string();
        tracing::info!(session_id = %p.session_id, request_id = %p.request_id, target = %s.id, "peer ask failed: the target was archived");
        fail(
            app,
            p,
            err(
                error_code::UNAVAILABLE,
                format!("{to} was archived before it answered"),
            ),
            false,
        )
        .await?;
    }
    sqlx::query(
        "UPDATE pending_requests SET payload = payload - 'late'
         WHERE kind = 'ask' AND closed_at IS NOT NULL AND payload @> '{\"late\": true}'
           AND payload ->> 'target_session_id' = $1",
    )
    .bind(s.id.to_string())
    .execute(&app.db)
    .await?;
    Ok(())
}

/// The turn of session `s` on input `input` ended with `status idle` (SPEC §7.1). A final
/// message of that turn answered its ask already ([`on_final`]); one still open got none (the
/// user's "No" to a permission request, `POST /stop`, a turn that ended without text) and
/// fails now instead of at its timeout. The input comes from the status (`in_reply_to`), not
/// from the session's last delivered input: the worker acks the next input outside its outbox,
/// so that ack may come before this status (SPEC §5.2).
pub async fn turn_stopped(app: &AppState, s: &SessionRow, input: Uuid) -> anyhow::Result<()> {
    fail_turn(app, s, Some(input), "stopped", |to| {
        format!("the turn of {to} on the question ended without an answer")
    })
    .await
}

/// The input `input` of session `s` was written into its agent's history without a turn, at a
/// Stop (SPEC 0.231): an ask it carried gets no answer, and fails now. There was no turn to say
/// it ended, so the asker is told what happened.
pub async fn quiet_stopped(app: &AppState, s: &SessionRow, input: Uuid) -> anyhow::Result<()> {
    fail_turn(app, s, Some(input), "stopped before the question", |to| {
        format!("{to} was stopped before it took the question")
    })
    .await
}

/// The input `row` of session `s` failed for good, the worker refusing it (SPEC §5.2): an ask
/// it carried gets no answer, and fails now with the reason instead of at its timeout.
pub async fn input_failed(
    app: &AppState,
    s: &SessionRow,
    row: &EventRow,
    reason: &str,
) -> anyhow::Result<()> {
    fail_turn(app, s, Some(row.event_id), "input failed", |to| {
        format!("{to} did not take the question: {reason}")
    })
    .await
}

/// Fails the open ask that input `input` of session `s` carried (`None`: its last delivered
/// input, by delivery time as [`last_delivered`]), with `unavailable` and `message(to)`, and ends
/// the wait of one that timed out for a late reply ([`forward_late`]): the turn on that input
/// is over, and a later turn that names it is not its answer. An ask whose question joined a
/// turn (`payload.joined_turn`) is no turn's: it ends at its timeout, at the archive or with
/// its send.
async fn fail_turn(
    app: &AppState,
    s: &SessionRow,
    input: Option<Uuid>,
    why: &str,
    message: impl Fn(&str) -> String,
) -> anyhow::Result<()> {
    let input = match input {
        Some(i) => i,
        None => match last_delivered(app, s.id).await? {
            Some((i, ..)) => i,
            None => return Ok(()),
        },
    };
    let Some(p) = ask_of_question(app, input).await? else {
        return Ok(());
    };
    if p.payload["target_session_id"].as_str() != Some(&s.id.to_string())
        || is_joined_turn(&p.payload)
    {
        return Ok(());
    }
    if p.closed_at.is_some() {
        // No reply of this turn is coming for an ask that timed out either.
        return clear_late(app, p.id).await;
    }
    let to = p.payload["to"]
        .as_str()
        .unwrap_or("the session")
        .to_string();
    tracing::info!(session_id = %p.session_id, request_id = %p.request_id, target = %s.id, why, "peer ask failed: the target's turn ended without a reply");
    fail(app, p, err(error_code::UNAVAILABLE, message(&to)), false).await
}

/// Asks past their `expires_at` get `timeout`; called every `expiry_interval`.
pub async fn expire(app: &AppState) -> anyhow::Result<()> {
    let rows: Vec<PendingRow> = sqlx::query_as(&format!(
        "SELECT {PENDING_COLS} FROM pending_requests
         WHERE kind = 'ask' AND closed_at IS NULL AND expires_at <= now()"
    ))
    .fetch_all(&app.db)
    .await?;
    for p in rows {
        let to = p.payload["to"]
            .as_str()
            .unwrap_or("the session")
            .to_string();
        tracing::info!(session_id = %p.session_id, request_id = %p.request_id, "peer ask timed out");
        // A reply that comes later is forwarded only if the target can still write it: an ask of
        // a turn of its own is answered by the final message of that turn ([`forward_late`]),
        // and a target that is archived or gone writes none.
        let target = match p.payload["target_session_id"]
            .as_str()
            .and_then(|t| t.parse().ok())
        {
            Some(t) => db::session(&app.db, t).await?,
            None => None,
        };
        // An approver takes no message of a session (SPEC 0.300): no later reply reaches it.
        let alive =
            target.is_some_and(|t| !t.archived) && !db::is_approver(&app.db, p.session_id).await?;
        // A joined ask has no final message to wait for: its reply, if any, is an ordinary send.
        let late = alive && !is_joined_turn(&p.payload);
        let message = if alive {
            format!(
                "no reply from {to} in time; a reply that comes later reaches you as a \
                 message from {to}"
            )
        } else {
            format!("no reply from {to} in time")
        };
        fail(app, p, err(error_code::TIMEOUT, message), late).await?;
    }
    Ok(())
}

/// `mcp.cancel` from `worker_id`: an open ask of that call is closed and the asking
/// session gets `system ask_cancelled`; the target's turn goes on (SPEC §5.2). An open request
/// of an `hqc_move`, an `hqc_publish`, an `hqc_card` or an `hqc_api` that waits for the owner
/// gets `approval.cancel {stopped}`, and nothing moves, is published or runs (SPEC §7, §10.1). A
/// fast call has nothing open here.
pub async fn cancelled(app: &AppState, worker_id: Uuid, c: &McpCancel) -> anyhow::Result<()> {
    let open: Option<PendingRow> = sqlx::query_as(&format!(
        "SELECT {PENDING_COLS} FROM pending_requests
         WHERE kind IN ('ask', 'move', 'secret', 'publish', 'card', 'api') AND request_id = $1 AND worker_id = $2
           AND closed_at IS NULL"
    ))
    .bind(&c.request_id)
    .bind(worker_id)
    .fetch_optional(&app.db)
    .await?;
    let Some(p) = open else { return Ok(()) };
    if p.kind == crate::moves::KIND
        || p.kind == crate::publish::KIND
        || p.kind == crate::cards::KIND
        || p.kind == crate::agent_api::KIND
        || p.kind == crate::secrets::KIND
    {
        // Without a frame, as the ask: nobody waits for the call's result.
        return requests::cancel_without_frame(app, &p, CancelReason::Stopped).await;
    }
    let Some(joined) = close_ask(app, p.id, None, false).await? else {
        return Ok(());
    };
    rebuffer(app, p.session_id, &joined).await?;
    let Some(s) = db::session(&app.db, p.session_id).await? else {
        return Ok(());
    };
    app.requests_changed(s.owner_id);
    let to = p.payload["to"].as_str().unwrap_or("another session");
    let why = if c.reason == cancel_reason::EOF {
        "the agent's hqc tools stopped"
    } else {
        "the agent stopped waiting"
    };
    events::system(
        app,
        &s,
        ASK_CANCELLED,
        &format!("The question to {to} was cancelled: {why}"),
    )
    .await?;
    Ok(())
}

/// The asking worker restarted: its blocking calls died with it, so its open asks are
/// closed with an error that is never sent (SPEC §7.1).
pub async fn worker_restarted(app: &AppState, worker_id: Uuid) -> anyhow::Result<()> {
    let rows: Vec<PendingRow> = sqlx::query_as(&format!(
        "SELECT {PENDING_COLS} FROM pending_requests
         WHERE kind = 'ask' AND worker_id = $1 AND closed_at IS NULL"
    ))
    .bind(worker_id)
    .fetch_all(&app.db)
    .await?;
    for p in rows {
        let frame = result_frame(McpResult::err(
            &p.request_id,
            error_code::WORKER_RESTART,
            "the worker restarted while the call waited",
        ));
        if let Some(joined) = close_ask(app, p.id, Some(&frame), false).await? {
            rebuffer(app, p.session_id, &joined).await?;
            db::result_delivered(&app.db, p.id).await?;
            requests::changed_in(app, p.session_id).await;
        }
    }
    Ok(())
}

/// Answers to asks and to `hqc_move`s, `hqc_publish`es, `hqc_card`s and `hqc_api`s that asked the owner (SPEC §7) of
/// `worker_id` it has not acknowledged: sent after `hello`, no `session.start` needed (the
/// worker routes `mcp.result` itself).
pub async fn after_hello(app: &AppState, worker_id: Uuid) -> anyhow::Result<()> {
    let rows: Vec<PendingRow> = sqlx::query_as(&format!(
        "SELECT {PENDING_COLS} FROM pending_requests
         WHERE kind IN ('ask', 'move', 'secret', 'publish', 'card', 'api') AND worker_id = $1 AND result IS NOT NULL
           AND result_delivered_at IS NULL
         ORDER BY closed_at"
    ))
    .bind(worker_id)
    .fetch_all(&app.db)
    .await?;
    for p in rows {
        requests::deliver_result(app, &p).await;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOPS: u8 = crate::config::DEFAULT_PEER_HOPS_PER_CHAIN;

    #[test]
    fn chains() {
        let next = |turn, ask| next_chain(turn, ask, PermissionMode::Auto, "p/a", HOPS);
        let first = next(None, false).unwrap();
        assert_eq!((first.depth, first.hops), (0, 1));
        let ask = next(None, true).unwrap();
        assert_eq!((ask.depth, ask.hops), (1, 1));
        let on = next(Some(ask.clone()), true).unwrap();
        assert_eq!(
            (on.chain_id, on.depth, on.hops),
            (ask.chain_id, 2, 2),
            "the chain goes on"
        );
        let deep = Chain {
            depth: MAX_DEPTH,
            ..on.clone()
        };
        assert!(
            next(Some(deep.clone()), false).is_ok(),
            "a send adds no depth"
        );
        assert_eq!(
            next(Some(deep), true).unwrap_err().code,
            error_code::LIMIT_EXCEEDED
        );
        let long = Chain { hops: HOPS, ..on };
        assert_eq!(
            next(Some(long.clone()), false).unwrap_err().code,
            error_code::LIMIT_EXCEEDED
        );
        // The limit is the hub's setting: under a higher one the same chain goes on.
        let further = next_chain(Some(long), false, PermissionMode::Auto, "p/a", HOPS + 1).unwrap();
        assert_eq!(further.hops, HOPS + 1);
    }

    // T39: `auto` only if the sender and every session up the chain run in `auto`.
    #[test]
    fn the_cap_is_the_lowest_mode_up_the_chain() {
        use PermissionMode::{Ask, Auto};
        let cap = |c: &Chain| (c.permission_cap, c.capped_by.clone());
        // A human's turn has no cap: the sender's mode decides.
        let human = input_chain(Uuid::now_v7(), Uuid::now_v7(), None, None);
        assert_eq!(human.permission_cap, None);
        let a = next_chain(Some(human.clone()), true, Auto, "p/a", HOPS).unwrap();
        assert_eq!(cap(&a), (Some(Auto), Some("p/a".into())));
        let a = next_chain(Some(human), true, Ask, "p/a", HOPS).unwrap();
        assert_eq!(cap(&a), (Some(Ask), Some("p/a".into())));
        // Along the chain: Auto -> Ask -> Auto stays Ask, named by the first one in Ask.
        let ab = next_chain(None, true, Auto, "p/a", HOPS).unwrap();
        let bc = next_chain(Some(ab), true, Ask, "p/b", HOPS).unwrap();
        assert_eq!(cap(&bc), (Some(Ask), Some("p/b".into())));
        let cd = next_chain(Some(bc), true, Auto, "p/c", HOPS).unwrap();
        assert_eq!(cap(&cd), (Some(Ask), Some("p/b".into())));
        let de = next_chain(Some(cd), false, Ask, "p/d", HOPS).unwrap();
        assert_eq!(
            cap(&de),
            (Some(Ask), Some("p/b".into())),
            "the first Ask names it"
        );
        // A chain from before 0.43 carries no cap: the sender's mode decides.
        let old: Chain =
            serde_json::from_value(json!({"chain_id": Uuid::now_v7(), "depth": 1, "hops": 1}))
                .unwrap();
        assert_eq!(
            cap(&next_chain(Some(old), false, Auto, "p/a", HOPS).unwrap()),
            (Some(Auto), Some("p/a".into()))
        );
    }

    // SPEC 0.129: three levels, Ask < Auto < Allow all. Only a chain of Allow all sessions has
    // no cap below it; Auto up the chain holds an Allow all sender down to Auto, named by the
    // first session in Auto; a buffered message caps a person's input the same way (T40).
    #[test]
    fn allow_all_is_capped_by_the_lowest_mode_up_the_chain() {
        use PermissionMode::{AllowAll, Ask, Auto};
        let cap = |c: &Chain| (c.permission_cap, c.capped_by.clone());
        let human = input_chain(Uuid::now_v7(), Uuid::now_v7(), None, None);
        let a = next_chain(Some(human), false, AllowAll, "p/a", HOPS).unwrap();
        assert_eq!(cap(&a), (Some(AllowAll), None));
        let b = next_chain(Some(a.clone()), false, AllowAll, "p/b", HOPS).unwrap();
        assert_eq!(cap(&b), (Some(AllowAll), None));
        // Allow all -> Auto -> Allow all stays Auto, named by the first one in Auto.
        let c = next_chain(Some(b), false, Auto, "p/c", HOPS).unwrap();
        assert_eq!(cap(&c), (Some(Auto), Some("p/c".into())));
        let d = next_chain(Some(c), false, AllowAll, "p/d", HOPS).unwrap();
        assert_eq!(cap(&d), (Some(Auto), Some("p/c".into())));
        let e = next_chain(Some(d), false, Auto, "p/e", HOPS).unwrap();
        assert_eq!(
            cap(&e),
            (Some(Auto), Some("p/c".into())),
            "the first Auto names it"
        );
        // Ask below an Auto cap lowers it further and names itself.
        let f = next_chain(Some(e), false, Ask, "p/f", HOPS).unwrap();
        assert_eq!(cap(&f), (Some(Ask), Some("p/f".into())));
        assert_eq!(
            cap(&next_chain(Some(f), false, AllowAll, "p/g", HOPS).unwrap()),
            (Some(Ask), Some("p/f".into()))
        );
        // T40: a buffered Auto cap lowers a person's input (no cap of its own) and an input
        // capped to Allow all, but not one capped to Ask.
        let buffered = || Some((Auto, "p/c".to_string()));
        let (s, i) = (Uuid::now_v7(), Uuid::now_v7());
        assert_eq!(
            cap(&input_chain(s, i, None, buffered())),
            (Some(Auto), Some("p/c".into()))
        );
        let own = serde_json::to_value(&a).unwrap();
        assert_eq!(
            cap(&input_chain(s, i, Some(own), buffered())),
            (Some(Auto), Some("p/c".into()))
        );
        let asked = next_chain(None, true, Ask, "p/x", HOPS).unwrap();
        let own = serde_json::to_value(&asked).unwrap();
        assert_eq!(
            cap(&input_chain(s, i, Some(own), buffered())),
            (Some(Ask), Some("p/x".into()))
        );
    }

    #[test]
    fn message_ids_are_per_caller_and_call() {
        let (a, b) = (Uuid::now_v7(), Uuid::now_v7());
        assert_eq!(message_id(a, "r1"), message_id(a, "r1"));
        assert_ne!(message_id(a, "r1"), message_id(a, "r2"));
        assert_ne!(message_id(a, "r1"), message_id(b, "r1"));
    }
}
