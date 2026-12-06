//! Live cards (SPEC 0.313 `hqc_card`, §4, §6): a page of the agent that a script the worker runs
//! keeps up to date without the agent.
//!
//! - [`tool`]: `hqc_card` is refused at once without a domain for attachments, in a session
//!   without a working folder, of a user who does not own the worker, of a room's agent, or not
//!   of Claude Code. The mode is the session's ([`crate::peers::session_mode`]) lowered to the cap
//!   of the turn's chain: in `ask`, and in a session with an approver, the owner is asked (a
//!   request of kind [`KIND`], one at a time per session, deferred as `hqc_publish` is); in `auto`
//!   and `allow_all` the request is written closed and allowed at once. Either way the call gets
//!   `{card, run: true, page, cap}`, `page` being the agent's page wrapped into a document with the
//!   card kit ([`document`]) and `cap` the cap of the turn's chain, `null` for none; the worker
//!   runs the script on it and holds its MCP calls to that cap. Deny: `{denied: true}`.
//! - The worker then stores `card` ([`on_event`]): the hub checks it against the allowed request,
//!   writes the event and the row of `cards` in one transaction, and keeps the card's values in
//!   memory ([`Slot`]). `card.state` ([`on_state`]) only changes those values and tells clients;
//!   it never reaches the turn watchdog.
//! - A card ends once ([`end`]): the first `UPDATE` of a live (or hub-`lost`) row wins and writes
//!   the `card.ended` event, and the message that wakes the agent when the worker says `failed`,
//!   in its transaction. The hub ends cards itself as `lost` (the worker restarted or was
//!   revoked) and `stopped` (archive, ■ while the worker is offline).
//! - Clients get `cards` whole and `card.state` coalesced by their socket ([`live_of`]); `POST
//!   /api/cards/{id}/press` and `/stop` ([`press`], [`stop`]).

use std::time::Duration;

use axum::{
    extract::{Path, State},
    Extension, Json,
};
use chrono::{DateTime, Utc};
use hqc_proto::{
    api::CardPressRequest,
    client_frame::LiveCard,
    event::{CancelReason, CardState, Event, EventKind, CARD_MAX_VALUES},
    frame::{worker_approval, Ack, HubFrame, McpCall, McpError, McpResult, PermissionMode},
    mcp::{error_code, CardCall, CARD},
};
use serde_json::{json, Map, Value};
use sqlx::FromRow;
use uuid::Uuid;

use crate::{
    api::{self, Action},
    app::{AppState, Notice},
    artifacts::{self, ArtifactRow},
    auth::{AgentCaller, CurrentUser},
    db::{self, NewEvent, PendingRow, SessionRow},
    error::{ApiError, ApiResult},
    events::{self, Ingested, Source},
    mcp::{args, internal, once_id, Answer},
    requests,
    worker_ws::WorkerConn,
};

/// `kind` of the PendingRequest of an `hqc_card` (SPEC §3).
pub const KIND: &str = "card";
/// Longest title, in characters.
const MAX_TITLE: usize = 80;

/// A title of 1-[`MAX_TITLE`] characters on one line, with no control character and none that
/// turns the direction of the text, so it cannot break or reorder the permission card it stands
/// on. The joiners and variation selectors of emoji ("⚠️", "🌡️") are allowed.
fn title_fits(title: &str) -> bool {
    !title.is_empty()
        && title.chars().count() <= MAX_TITLE
        && !title.chars().any(|c| {
            c.is_control()
                || matches!(
                    c,
                    '\u{061C}'
                        | '\u{200E}'
                        | '\u{200F}'
                        | '\u{202A}'..='\u{202E}'
                        | '\u{2066}'..='\u{2069}'
                        | '\u{2028}'
                        | '\u{2029}'
                )
        })
}
/// Largest page the agent may give, in bytes.
const MAX_PAGE: i64 = 256 * 1024;
/// A `data:` string of the values over this is a mark in the stored `card.ended`.
const MAX_STORED_IMAGE: usize = 32 * 1024;
/// What [`cut`] keeps of a string, and of an array's items together.
const CUT_STRING: usize = 1024;
const CUT_ARRAY: usize = 4 * 1024;
/// What `cards` of `hqc_read` takes of the 64 KiB of its answer.
pub const READ_BUDGET: usize = 16 * 1024;
/// Longest button id of `POST /api/cards/{id}/press`, in bytes.
const MAX_PRESS_ID: usize = 256;
/// The longest pause before the result of an allowed card is stored again.
const MAX_STORE_PAUSE: Duration = Duration::from_secs(60);

/// The card kit: the styles and the binder the hub puts before the agent's page (SPEC 0.313).
const KIT_CSS: &str = include_str!("card_kit.css");
const KIT_JS: &str = include_str!("card_kit.js");

/// What the hub keeps of a live card in memory: the latest values and the tail of the script's
/// errors, as its worker sent them. Present only while the card lives and the hub has heard
/// of it.
#[derive(Debug, Clone)]
pub struct Slot {
    pub owner_id: Uuid,
    pub worker_id: Uuid,
    pub values: Map<String, Value>,
    pub error_tail: String,
}

fn unavailable(m: impl Into<String>) -> McpError {
    McpError::new(error_code::UNAVAILABLE, m)
}

fn invalid(m: impl Into<String>) -> McpError {
    McpError::new(error_code::INVALID_ARGS, m)
}

/// The page of a card: the kit's styles, then its binder, then the agent's page, which may bring
/// its own styles and scripts; those come after the kit's and override them.
pub fn document(page: &str) -> String {
    format!(
        "<!doctype html>\n<html><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
         <style>\n{KIT_CSS}</style></head><body>\n<script>\n{KIT_JS}</script>\n{page}\n</body></html>\n"
    )
}

// ---------------------------------------------------------------- the tool

/// `hqc_card(title, command, page_file, replaces?)` as the worker sends it (SPEC 0.313 §7): the
/// page is uploaded as an artifact of the session already. Refused at once ([`McpError`]); a
/// repeat finds the request it opened.
pub async fn tool(app: &AppState, caller: &SessionRow, c: &McpCall) -> Result<Answer, McpError> {
    let a: CardCall = args(c.args.clone())?;
    if let Some(p) = db::request_by_id(&app.db, caller.id, KIND, &c.request_id)
        .await
        .map_err(internal)?
    {
        // A repeat of a call that asked the owner or ran at once (SPEC §5.2).
        return match p.result {
            None => Ok(Answer::Later),
            Some(frame) => {
                crate::peers::result_acked(app, p.id)
                    .await
                    .map_err(internal)?;
                let r: McpResult =
                    serde_json::from_value(frame["payload"].clone()).map_err(internal)?;
                r.outcome().map(Answer::Now)
            }
        };
    }
    if app.config.artifacts.public_base.is_none() {
        return Err(unavailable(
            "live cards are not set up on this hub (HQC_ARTIFACT_PUBLIC_BASE is not set)",
        ));
    }
    if caller.restricted || caller.workspace_id.is_none() {
        return Err(unavailable(
            "the session has no working folder to run a script in",
        ));
    }
    if caller.room_mode.is_some() || caller.room_id.is_some() {
        return Err(unavailable(
            "a room's agent has no card: the user reads the room, not its agent's session",
        ));
    }
    if caller.runtime != "claude_code" {
        return Err(unavailable("a live card is for a Claude Code session"));
    }
    let worker = match caller.worker_id {
        Some(w) => db::worker(&app.db, w).await.map_err(internal)?,
        None => None,
    };
    if worker.map(|w| w.owner_id) != Some(caller.owner_id) {
        return Err(unavailable(
            "only the owner of the worker may run a script on it",
        ));
    }
    if !title_fits(&a.title) {
        return Err(invalid(format!(
            "title must be 1-{MAX_TITLE} characters on one line, without control or text-direction characters"
        )));
    }
    if a.command.trim().is_empty() || a.command.contains('\0') {
        return Err(invalid("command must not be empty"));
    }
    let page = artifacts::artifact(&app.db, a.artifact_id)
        .await
        .map_err(internal)?
        .filter(|r| r.owner_id == caller.owner_id && r.size <= MAX_PAGE);
    let linked = match &page {
        Some(r) => artifacts::of_session(&app.db, caller.id, r.id)
            .await
            .map_err(internal)?,
        None => false,
    };
    let page = page.filter(|_| linked).ok_or_else(|| {
        McpError::new(
            error_code::NOT_FOUND,
            format!(
                "no page of up to {} KiB {} uploaded for this session",
                MAX_PAGE / 1024,
                a.artifact_id
            ),
        )
    })?;
    // What the turn's chain allows: a turn a session's message began runs under its cap.
    let turn = crate::peers::call_chain(app, caller, c)
        .await
        .map_err(internal)?;
    let ask = crate::peers::asks_owner(caller, turn.as_ref());
    let mode = crate::peers::turn_mode(caller, turn.as_ref());
    let replaces = match a.replaces.as_deref().map(Uuid::parse_str) {
        None => None,
        Some(Ok(id)) => Some(id),
        Some(Err(_)) => return Err(invalid("replaces is the id of a card of this session")),
    };
    let replaces_title = match replaces {
        Some(id) => row_of(&app.db, id)
            .await
            .map_err(internal)?
            .filter(|r| r.session_id == caller.id && r.state == "live")
            .map(|r| r.title),
        None => None,
    };
    let mut stored = json!({
        "request_id": c.request_id,
        "tool": CARD,
        "description": a.command,
        "options": [
            {"id": worker_approval::ONCE, "label": "Run", "canonical": "once"},
            {"id": worker_approval::DENY, "label": "Deny", "canonical": "deny"},
        ],
        "card": {"title": a.title, "command": a.command, "replaces": replaces,
                 "replaces_title": replaces_title},
    });
    let event_payload = stored.clone();
    stored["card"]["artifact_id"] = json!(page.id);
    // An agent's turn made the card (a human's own turn has no cap): its failure wakes the agent
    // in that chain, under its cap and counted in its limits (T39, T40). Not in the event the
    // owner sees.
    if let Some(t) = turn.filter(|t| t.permission_cap.is_some()) {
        stored["card"]["chain"] = serde_json::to_value(t).map_err(internal)?;
    }
    hqc_proto::replace_nul_json(&mut stored);
    if ask {
        ask_owner(app, caller, &c.request_id, &stored, event_payload).await?;
        Ok(Answer::Later)
    } else {
        run_at_once(app, caller, &c.request_id, &stored, mode)
            .await
            .map(Answer::Now)
    }
}

/// The owner is asked (SPEC 0.313): an `approval.request` of the hub in the feed with the
/// command and the options `once` ("Run") / `deny`, and an open request of kind [`KIND`] that
/// keeps what the run needs. A repeat opens none. One card per session: while a request of
/// another call waits, the call is `unavailable`.
async fn ask_owner(
    app: &AppState,
    s: &SessionRow,
    request_id: &str,
    stored: &Value,
    mut payload: Value,
) -> Result<(), McpError> {
    {
        // Held until the request is stored: parallel calls of one session open one card.
        let _lock = app.owner_lock("card request", s.owner_id).await;
        let open = db::open_requests_of_session(&app.db, s.id)
            .await
            .map_err(internal)?;
        if open
            .iter()
            .any(|p| p.kind == KIND && p.request_id != request_id)
        {
            return Err(unavailable(
                "a live card already waits for the user's answer",
            ));
        }
        match db::open_request_as(&app.db, KIND, s.id, request_id, stored, None, s.worker_id)
            .await
            .map_err(internal)?
        {
            db::Opened::New => {}
            db::Opened::Repeat => return Ok(()),
            db::Opened::Taken => return Err(unavailable(db::REQUEST_ID_TAKEN)),
        }
    }
    tracing::info!(session_id = %s.id, %request_id, "hqc_card asks the owner");
    hqc_proto::replace_nul_json(&mut payload);
    events::store_hub_event(
        app,
        s,
        json!({"kind": "system"}),
        "approval.request",
        payload,
        None,
        None,
    )
    .await
    .map_err(internal)?;
    Ok(())
}

/// A card that needs no answer (`auto`, `allow_all`): the request is written closed, marked as
/// allowed by the `mode` the call runs in (not by the owner, who was not asked), in one statement
/// (a failure cannot leave it open with nobody to answer), so a repeat, the event check and
/// `replaces` read the one record, and its result is the call's answer; no event of the request
/// is written.
async fn run_at_once(
    app: &AppState,
    s: &SessionRow,
    request_id: &str,
    stored: &Value,
    mode: PermissionMode,
) -> Result<Value, McpError> {
    match db::open_request_allowed(&app.db, KIND, s.id, request_id, stored, s.worker_id, mode)
        .await
        .map_err(internal)?
    {
        db::Opened::New => {}
        db::Opened::Repeat => return Err(unavailable("the card request was cancelled")),
        db::Opened::Taken => return Err(unavailable(db::REQUEST_ID_TAKEN)),
    }
    let p = db::request_by_id(&app.db, s.id, KIND, request_id)
        .await
        .map_err(internal)?
        .ok_or_else(|| internal("the card's request vanished"))?;
    let r = carry_out(app, &p).await;
    let frame = json!({"type": "mcp.result", "payload": match &r {
        Ok(v) => McpResult::ok(request_id, v.clone()),
        Err(e) => McpResult::err(request_id, &e.code, e.message.clone()),
    }});
    db::set_request_result(&app.db, p.id, &frame)
        .await
        .map_err(internal)?;
    db::result_delivered(&app.db, p.id)
        .await
        .map_err(internal)?;
    r
}

/// The owner or the session's mode allowed the request `p` (closed already, without a result):
/// the page is wrapped ([`carry_out`]) off the answer's HTTP request, and the call gets `{card,
/// run: true, page, cap}` as an `mcp.result` of its own, kept in the request until the worker
/// acknowledges it; one that is not stored is stored again after a pause.
pub fn allowed(app: &AppState, p: PendingRow) {
    let app = app.clone();
    tokio::spawn(async move {
        let r = match carry_out(&app, &p).await {
            Ok(v) => McpResult::ok(&p.request_id, v),
            Err(e) => McpResult::err(&p.request_id, &e.code, e.message),
        };
        tracing::info!(session_id = %p.session_id, request_id = %p.request_id, ok = r.error.is_none(), "allowed hqc_card carried out");
        let frame = json!({"type": "mcp.result", "payload": r});
        let mut pause = Duration::from_secs(1);
        while let Err(e) = db::set_request_result(&app.db, p.id, &frame).await {
            tracing::error!(request_id = %p.request_id, error = %e, retry_in_s = pause.as_secs(), "the result of an allowed card not stored; storing it again");
            tokio::time::sleep(pause).await;
            pause = (pause * 2).min(MAX_STORE_PAUSE);
        }
        requests::deliver_result(
            &app,
            &PendingRow {
                result: Some(frame),
                ..p
            },
        )
        .await;
    });
}

/// On hub start, before it serves anything: the cards the owner or the session's mode allowed
/// whose result the previous process did not store are carried out again ([`allowed`]); one done
/// before the stop answers as a repeat.
pub async fn left_on_start(app: &AppState) {
    let rows = match db::allowed_without_result(&app.db, KIND).await {
        Ok(rows) => rows,
        Err(e) => {
            tracing::error!(error = %e, "allowed cards without a result");
            return;
        }
    };
    for p in rows {
        tracing::info!(session_id = %p.session_id, request_id = %p.request_id, "an allowed hqc_card carried out after the hub restarted");
        allowed(app, p);
    }
}

/// The page of the allowed request `p` wrapped into the document and stored as an `html`
/// artifact of the session: `{card, run: true, page, cap}`. The card's id is [`once_id`] of the
/// call, so a repeat gets the same one.
async fn carry_out(app: &AppState, p: &PendingRow) -> Result<Value, McpError> {
    let artifact_id: Uuid =
        serde_json::from_value(p.payload["card"]["artifact_id"].clone()).map_err(internal)?;
    let s = db::session(&app.db, p.session_id)
        .await
        .map_err(internal)?
        .ok_or_else(|| unavailable("the session is gone"))?;
    let raw: ArtifactRow = artifacts::artifact(&app.db, artifact_id)
        .await
        .map_err(internal)?
        .ok_or_else(|| unavailable("the page of the card is gone"))?;
    let bytes = tokio::fs::read(artifacts::blob_path(
        &app.config.artifacts,
        &raw.storage_key,
    ))
    .await
    .map_err(internal)?;
    let page = String::from_utf8(bytes).map_err(|_| invalid("the page is not UTF-8 text"))?;
    let wrapped = artifacts::store_for_session(
        app,
        s.owner_id,
        s.id,
        "card.html",
        "text/html",
        hqc_proto::event::ArtifactKind::Html,
        document(&page).into_bytes(),
    )
    .await
    .map_err(internal)?;
    // The cap of the agent's turn that made the card: the worker holds the script's MCP calls
    // to it. Always sent, `null` for a turn with no cap: a worker holds an answer without the
    // key, an older hub's, as capped at Ask.
    let cap = p.payload["card"]["chain"]["permission_cap"]
        .as_str()
        .filter(|c| !c.is_empty());
    Ok(json!({
        "card": once_id(CARD, s.id, &p.request_id),
        "run": true,
        "page": wrapped.id,
        "cap": cap,
    }))
}

/// The result of a card the owner denied: nothing runs.
pub fn denied(request_id: &str) -> Value {
    json!({"type": "mcp.result", "payload": McpResult::ok(request_id, json!({"denied": true}))})
}

/// The `mcp.result` of a card whose request the hub cancelled (SPEC §10.1).
pub fn cancelled(request_id: &str, reason: CancelReason) -> Value {
    let why = serde_json::to_value(reason).unwrap_or_default();
    json!({"type": "mcp.result", "payload": McpResult::err(
        request_id,
        error_code::UNAVAILABLE,
        format!(
            "the request to the user to run the live card was cancelled ({}); nothing runs",
            why.as_str().unwrap_or("cancelled")
        ),
    )})
}

// ---------------------------------------------------------------- rows

#[derive(Debug, Clone, FromRow)]
struct CardRow {
    id: Uuid,
    session_id: Uuid,
    title: String,
    artifact_id: Uuid,
    state: String,
    started_at: DateTime<Utc>,
}

const CARD_COLS: &str = "id, session_id, title, artifact_id, state, started_at";

async fn row_of(db: &sqlx::PgPool, id: Uuid) -> sqlx::Result<Option<CardRow>> {
    sqlx::query_as(&format!("SELECT {CARD_COLS} FROM cards WHERE id = $1"))
        .bind(id)
        .fetch_optional(db)
        .await
}

/// The chain of the agent's turn that made card `id` (none for a human's own turn).
async fn chain_of(db: &sqlx::PgPool, id: Uuid) -> sqlx::Result<Option<Value>> {
    sqlx::query_scalar("SELECT chain FROM cards WHERE id = $1")
        .bind(id)
        .fetch_optional(db)
        .await
        .map(Option::flatten)
}

async fn live_of_session(db: &sqlx::PgPool, session_id: Uuid) -> sqlx::Result<Vec<CardRow>> {
    sqlx::query_as(&format!(
        "SELECT {CARD_COLS} FROM cards WHERE session_id = $1 AND state = 'live' ORDER BY started_at"
    ))
    .bind(session_id)
    .fetch_all(db)
    .await
}

fn tell_clients(app: &AppState, owner_id: Uuid) {
    app.notify(Notice::CardsChanged { owner_id });
}

/// What the hub keeps of live card `id` in memory; empty when it has heard nothing yet.
fn mem_of(app: &AppState, id: Uuid) -> (Map<String, Value>, String) {
    app.cards
        .lock()
        .unwrap()
        .get(&id)
        .map(|s| (s.values.clone(), s.error_tail.clone()))
        .unwrap_or_default()
}

fn forget(app: &AppState, id: Uuid) {
    app.cards.lock().unwrap().remove(&id);
}

/// The live cards of the sessions of user `owner`, with their values now (`cards`, SPEC 0.313).
pub async fn live_of(app: &AppState, owner: Uuid) -> sqlx::Result<Vec<LiveCard>> {
    let rows: Vec<CardRow> = sqlx::query_as(
        "SELECT c.id, c.session_id, c.title, c.artifact_id, c.state, c.started_at
         FROM cards c JOIN sessions s ON s.id = c.session_id
         WHERE c.state = 'live' AND s.owner_id = $1 ORDER BY c.started_at",
    )
    .bind(owner)
    .fetch_all(&app.db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| LiveCard {
            values: mem_of(app, r.id).0,
            card_id: r.id,
            session_id: r.session_id,
            title: r.title,
            artifact_id: r.artifact_id,
            started_at: r.started_at,
        })
        .collect())
}

/// The values of card `card_id` for a `card.state` frame to a client, at this moment: the keys
/// that changed (`null` for one the card dropped), or all of them.
pub fn values_for(
    app: &AppState,
    card_id: Uuid,
    keys: &[String],
    full: bool,
) -> Map<String, Value> {
    let (values, _) = mem_of(app, card_id);
    if full {
        return values;
    }
    keys.iter()
        .map(|k| (k.clone(), values.get(k).cloned().unwrap_or(Value::Null)))
        .collect()
}

// ---------------------------------------------------------------- the worker's events

/// `card` and `card.ended` from worker `conn` for session `s` (SPEC 0.313 §4). Before the
/// archived-session filter and the watchdog of [`events::ingest_worker_event`].
pub async fn on_event(
    app: &AppState,
    conn: &WorkerConn,
    s: &SessionRow,
    ev: &Event,
    raw: &Value,
) -> anyhow::Result<Ingested> {
    let dropped = Ingested::Ack(Ack {
        event_id: Some(ev.event_id),
        seq: None,
        ..Ack::default()
    });
    let seq = |seq: i64| {
        Ingested::Ack(Ack {
            event_id: Some(ev.event_id),
            seq: Some(seq as u64),
            ..Ack::default()
        })
    };
    let payload = raw.get("payload").cloned().unwrap_or(Value::Null);
    match &ev.kind {
        EventKind::Card {
            card_id,
            request_id,
            title,
            command,
            artifact_id,
            boot_id,
        } => {
            let Some(p) = db::request_by_id(&app.db, s.id, KIND, request_id).await? else {
                tracing::warn!(session_id = %s.id, %card_id, "a card of no hqc_card request dropped");
                return Ok(dropped);
            };
            let result = p
                .result
                .as_ref()
                .map(|f| f["payload"]["result"].clone())
                .unwrap_or(Value::Null);
            let c = &p.payload["card"];
            if p.closed_at.is_none()
                || p.payload.get("allowed_by").is_none()
                || result["card"] != json!(card_id)
                || result["page"] != json!(artifact_id)
                || c["title"] != json!(title)
                || c["command"] != json!(command)
            {
                tracing::warn!(session_id = %s.id, %card_id, "a card nobody allowed dropped");
                return Ok(dropped);
            }
            let new = NewEvent {
                event_id: ev.event_id,
                session_id: s.id,
                ts: ev.ts,
                author: raw.get("author").cloned().unwrap_or(Value::Null),
                kind: "card".into(),
                payload,
                chain: None,
                client_op_id: None,
                delivery: None,
                delivered_at: None,
            };
            let mut tx = app.db.begin().await?;
            let row = match db::insert_event_in(&mut tx, &new).await? {
                db::InsertedIn::New(row) => row,
                db::InsertedIn::UnknownSession => return Ok(dropped),
                db::InsertedIn::Duplicate => {
                    tx.rollback().await?;
                    return Ok(match db::existing_seq(&app.db, ev.event_id).await? {
                        Some(n) => seq(n),
                        None => dropped,
                    });
                }
            };
            let created = sqlx::query(
                "INSERT INTO cards (id, session_id, title, artifact_id, chain)
                 VALUES ($1, $2, $3, $4, $5) ON CONFLICT (id) DO NOTHING",
            )
            .bind(card_id)
            .bind(s.id)
            .bind(title)
            .bind(artifact_id)
            .bind(c.get("chain").filter(|v| !v.is_null()))
            .execute(&mut *tx)
            .await?
            .rows_affected();
            if created == 0 {
                // The card has a row already (it may have ended): this is no new card, and no
                // slot is made for it.
                tx.rollback().await?;
                tracing::warn!(session_id = %s.id, %card_id, "a second `card` of one card dropped");
                return Ok(dropped);
            }
            tx.commit().await?;
            events::after_store(app, s, &row, &ev.kind, Source::Worker).await?;
            let boot: Option<Uuid> =
                sqlx::query_scalar("SELECT boot_id FROM workers WHERE id = $1")
                    .bind(conn.worker_id)
                    .fetch_one(&app.db)
                    .await?;
            let n = row.seq;
            if s.archived {
                end_by_hub(app, *card_id, CardState::Stopped).await?;
                conn.send(HubFrame::CardStop { card_id: *card_id });
            } else if boot != Some(*boot_id) {
                // It came out of the queue of a worker that is gone: its script died with it.
                end_by_hub(app, *card_id, CardState::Lost).await?;
            } else {
                app.cards.lock().unwrap().insert(
                    *card_id,
                    Slot {
                        owner_id: s.owner_id,
                        worker_id: conn.worker_id,
                        values: Map::new(),
                        error_tail: String::new(),
                    },
                );
                tell_clients(app, s.owner_id);
                if let Some(old) = c["replaces"].as_str().and_then(|i| Uuid::parse_str(i).ok()) {
                    // Only a live card of this session: the new one is running already.
                    if let Some(r) = row_of(&app.db, old).await? {
                        if r.session_id == s.id && r.state == "live" && r.id != *card_id {
                            stop_one(app, s, r.id).await?;
                        }
                    }
                }
            }
            Ok(seq(n))
        }
        EventKind::CardEnded {
            card_id,
            state,
            code,
            signal,
            error_tail,
            values,
            ..
        } => {
            if !matches!(
                state,
                CardState::Done | CardState::Stopped | CardState::Failed | CardState::Lost
            ) {
                return Ok(dropped);
            }
            let e = End {
                state: *state,
                code: *code,
                signal: signal.clone(),
                error_tail: error_tail.clone(),
                values: values.clone(),
                by: "worker",
                event_id: ev.event_id,
                author: raw.get("author").cloned().unwrap_or(Value::Null),
                ts: ev.ts,
            };
            match end(app, s, *card_id, e).await? {
                Ended::Now(n) | Ended::Repeat(n) => Ok(seq(n)),
                Ended::Taken => {
                    tracing::info!(session_id = %s.id, %card_id, "a second end of a card dropped");
                    Ok(dropped)
                }
            }
        }
        _ => Ok(dropped),
    }
}

/// `card.state` from worker `conn` (SPEC 0.313 §4), looked at before the session is: a live card
/// of this worker takes it; any other card, a deleted one included, is told to stop.
pub async fn on_state(app: &AppState, conn: &WorkerConn, ev: &Event) -> anyhow::Result<Ingested> {
    let dropped = Ingested::Ack(Ack {
        event_id: Some(ev.event_id),
        seq: None,
        ..Ack::default()
    });
    let EventKind::CardState {
        card_id,
        values,
        full,
        error_tail,
    } = &ev.kind
    else {
        return Ok(dropped);
    };
    let known = app.cards.lock().unwrap().get(card_id).map(|s| s.worker_id);
    if known.is_none() {
        // After a restart of the hub, or a card that ended.
        let row: Option<(Uuid, Option<Uuid>, String)> = sqlx::query_as(
            "SELECT s.owner_id, s.worker_id, c.state FROM cards c
             JOIN sessions s ON s.id = c.session_id WHERE c.id = $1",
        )
        .bind(card_id)
        .fetch_optional(&app.db)
        .await?;
        match row {
            Some((owner_id, Some(worker_id), state))
                if state == "live" && worker_id == conn.worker_id =>
            {
                app.cards.lock().unwrap().entry(*card_id).or_insert(Slot {
                    owner_id,
                    worker_id,
                    values: Map::new(),
                    error_tail: String::new(),
                });
            }
            _ => {
                tracing::info!(worker_id = %conn.worker_id, %card_id, "card.state of a card not live here: stop");
                conn.send(HubFrame::CardStop { card_id: *card_id });
                return Ok(dropped);
            }
        }
    } else if known != Some(conn.worker_id) {
        return Ok(dropped);
    }
    let (owner_id, keys) = {
        let mut cards = app.cards.lock().unwrap();
        let Some(slot) = cards.get_mut(card_id) else {
            return Ok(dropped);
        };
        // The frame's values on top of the card's, built aside: a worker of someone else's that
        // sends more than a worker's own limits allow is not kept, its frame is dropped whole.
        let mut merged = if *full {
            Map::new()
        } else {
            slot.values.clone()
        };
        for (k, v) in values {
            if v.is_null() {
                merged.remove(k);
            } else {
                merged.insert(k.clone(), v.clone());
            }
        }
        if serde_json::to_vec(&merged).map_or(usize::MAX, |b| b.len()) > CARD_MAX_VALUES + 2 {
            tracing::warn!(worker_id = %conn.worker_id, %card_id, "card.state over the values' limit: dropped");
            return Ok(dropped);
        }
        let mut keys: Vec<String> = Vec::new();
        if *full {
            keys.extend(slot.values.keys().cloned());
        }
        keys.extend(values.keys().cloned());
        slot.values = merged;
        if let Some(t) = error_tail {
            slot.error_tail = t.clone();
        }
        (slot.owner_id, keys)
    };
    if !keys.is_empty() || *full {
        app.notify(Notice::CardValues {
            card_id: *card_id,
            owner_id,
            keys,
            full: *full,
        });
    }
    Ok(dropped)
}

// ---------------------------------------------------------------- the end

struct End {
    state: CardState,
    code: Option<i32>,
    signal: Option<String>,
    error_tail: String,
    values: Map<String, Value>,
    /// `hub` or `worker`.
    by: &'static str,
    event_id: Uuid,
    author: Value,
    ts: DateTime<Utc>,
}

enum Ended {
    /// This end won: the `seq` of its `card.ended` event.
    Now(i64),
    /// The event is stored already (the worker sent it again).
    Repeat(i64),
    /// Another end got there first.
    Taken,
}

/// Ends card `card_id` of session `s` once: the event, the `UPDATE` that only a live card (or one
/// the hub marked `lost`) takes, and when the worker says `failed` the message that wakes the
/// agent, in one transaction; clients and delivery are told after the commit.
async fn end(app: &AppState, s: &SessionRow, card_id: Uuid, e: End) -> anyhow::Result<Ended> {
    let Some(row) = row_of(&app.db, card_id)
        .await?
        .filter(|r| r.session_id == s.id)
    else {
        return Ok(Ended::Taken);
    };
    let mut payload = json!({
        "card_id": card_id,
        "state": e.state,
        "error_tail": e.error_tail,
        "values": mark_images(&Value::Object(e.values.clone())),
        "artifact_id": row.artifact_id,
    });
    if let Some(c) = e.code {
        payload["code"] = json!(c);
    }
    if let Some(sig) = &e.signal {
        payload["signal"] = json!(sig);
    }
    hqc_proto::replace_nul_json(&mut payload);
    let new = NewEvent {
        event_id: e.event_id,
        session_id: s.id,
        ts: e.ts,
        author: e.author,
        kind: "card.ended".into(),
        payload: payload.clone(),
        chain: None,
        client_op_id: None,
        delivery: None,
        delivered_at: None,
    };
    // The wake is capped as the turn that made the card, lowered to the session's mode now (T40).
    let wake_chain = if e.state == CardState::Failed && e.by == "worker" {
        match chain_of(&app.db, card_id).await? {
            Some(stored) => Some(crate::peers::capped_chain(app, &stored, Some(s)).await?),
            None => None,
        }
    } else {
        None
    };
    let mut tx = app.db.begin().await?;
    let ended = match db::insert_event_in(&mut tx, &new).await? {
        db::InsertedIn::New(r) => r,
        db::InsertedIn::UnknownSession => return Ok(Ended::Taken),
        db::InsertedIn::Duplicate => {
            tx.rollback().await?;
            return Ok(match db::existing_seq(&app.db, e.event_id).await? {
                Some(n) => Ended::Repeat(n),
                None => Ended::Taken,
            });
        }
    };
    let won: Option<Uuid> = sqlx::query_scalar(
        "UPDATE cards SET state = $2, ended_at = now(), ended_by = $3
         WHERE id = $1 AND (state = 'live' OR (state = 'lost' AND ended_by = 'hub'))
         RETURNING id",
    )
    .bind(card_id)
    .bind(serde_json::to_value(e.state)?.as_str().unwrap_or("failed"))
    .bind(e.by)
    .fetch_optional(&mut *tx)
    .await?;
    if won.is_none() {
        tx.rollback().await?;
        forget(app, card_id);
        return Ok(Ended::Taken);
    }
    let wake = if e.state == CardState::Failed && e.by == "worker" {
        let how = match (e.code, &e.signal) {
            (Some(c), _) => format!("exit {c}"),
            (None, Some(sig)) => format!("signal {sig}"),
            (None, None) => "exit unknown".to_string(),
        };
        let text = format!(
            "[hqc] Live card {} (card {card_id}) failed: {how}. The last lines of its errors, as a JSON string:\n{}",
            crate::leftovers::quoted(&row.title),
            crate::leftovers::quoted(&e.error_tail),
        );
        let wake = NewEvent {
            event_id: db::new_id(),
            session_id: s.id,
            ts: Utc::now(),
            author: events::user_author(s.owner_id),
            kind: "user.message".into(),
            payload: json!({"text": text, "artifact_ids": []}),
            chain: wake_chain,
            client_op_id: None,
            delivery: Some("pending".into()),
            delivered_at: None,
        };
        match db::insert_event_in(&mut tx, &wake).await? {
            db::InsertedIn::New(r) => Some(r),
            _ => None,
        }
    } else {
        None
    };
    tx.commit().await?;
    let seq = ended.seq;
    let typed: EventKind =
        serde_json::from_value(json!({"type": "card.ended", "payload": payload}))?;
    events::after_store(app, s, &ended, &typed, Source::Hub).await?;
    if let Some(w) = wake {
        let typed: EventKind =
            serde_json::from_value(json!({"type": "user.message", "payload": w.payload}))?;
        events::after_store(app, s, &w, &typed, Source::Hub).await?;
        crate::delivery::kick(app, s.id, false).await;
    }
    forget(app, card_id);
    tell_clients(app, s.owner_id);
    tracing::info!(session_id = %s.id, %card_id, state = ?e.state, by = e.by, "card ended");
    Ok(Ended::Now(seq))
}

/// The hub ends card `card_id` itself (`lost`, `stopped`), with the values it holds.
async fn end_by_hub(app: &AppState, card_id: Uuid, state: CardState) -> anyhow::Result<()> {
    let Some(row) = row_of(&app.db, card_id).await? else {
        return Ok(());
    };
    let Some(s) = db::session(&app.db, row.session_id).await? else {
        return Ok(());
    };
    let (values, error_tail) = mem_of(app, card_id);
    end(
        app,
        &s,
        card_id,
        End {
            state,
            code: None,
            signal: None,
            error_tail,
            values,
            by: "hub",
            event_id: db::new_id(),
            author: json!({"kind": "system"}),
            ts: Utc::now(),
        },
    )
    .await?;
    Ok(())
}

/// Stops card `card_id` of `s` as the owner's ■ does: the worker is told, and ends it `stopped`;
/// with no worker on line the hub ends it itself, and the worker stops the script when it comes
/// back and its first `card.state` is answered with a stop.
async fn stop_one(app: &AppState, s: &SessionRow, card_id: Uuid) -> anyhow::Result<bool> {
    match s.worker_id.and_then(|w| app.workers.get(w)) {
        Some(conn) => {
            conn.send(HubFrame::CardStop { card_id });
            Ok(true)
        }
        None => {
            end_by_hub(app, card_id, CardState::Stopped).await?;
            Ok(false)
        }
    }
}

/// Session `s` was archived (SPEC §17.4): its live cards end `stopped`, and the worker is told.
pub async fn session_archived(app: &AppState, s: &SessionRow) -> anyhow::Result<()> {
    for r in live_of_session(&app.db, s.id).await? {
        if let Some(conn) = s.worker_id.and_then(|w| app.workers.get(w)) {
            conn.send(HubFrame::CardStop { card_id: r.id });
        }
        end_by_hub(app, r.id, CardState::Stopped).await?;
    }
    Ok(())
}

/// Session `s` moved to another worker, `from` the one it left: its live cards end `stopped`, and
/// `from`, when it is on line, is told to stop their scripts; when it is not, it is answered with a
/// stop to the first `card.state` of each after it returns.
pub async fn session_moved(app: &AppState, s: &SessionRow, from: Uuid) -> anyhow::Result<()> {
    for r in live_of_session(&app.db, s.id).await? {
        if let Some(conn) = app.workers.get(from) {
            conn.send(HubFrame::CardStop { card_id: r.id });
        }
        end_by_hub(app, r.id, CardState::Stopped).await?;
    }
    Ok(())
}

/// Session `s` is about to be deleted: its live cards go with it (the rows by cascade); the
/// worker, when it is on line, stops their scripts, and when it is not, the stop is answered to
/// the first `card.state` of each after it returns. Whether it had live cards: the caller tells
/// the clients ([`changed`]) once the rows are gone, and only then.
pub async fn session_deleted(app: &AppState, s: &SessionRow) -> anyhow::Result<bool> {
    let live = live_of_session(&app.db, s.id).await?;
    for r in &live {
        if let Some(conn) = s.worker_id.and_then(|w| app.workers.get(w)) {
            conn.send(HubFrame::CardStop { card_id: r.id });
        }
        forget(app, r.id);
    }
    Ok(!live.is_empty())
}

/// The clients of `owner` read their live cards again: after sessions with live cards are
/// deleted (the rows go by cascade, so it is after the delete); once per owner.
pub fn changed(app: &AppState, owner: Uuid) {
    tell_clients(app, owner);
}

/// The worker restarted (a new `boot_id`) or was revoked: the scripts of its live cards died
/// with it, or will never be heard of again.
pub async fn worker_gone(app: &AppState, worker_id: Uuid) -> anyhow::Result<()> {
    let ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT c.id FROM cards c JOIN sessions s ON s.id = c.session_id
         WHERE c.state = 'live' AND s.worker_id = $1",
    )
    .bind(worker_id)
    .fetch_all(&app.db)
    .await?;
    for id in ids {
        end_by_hub(app, id, CardState::Lost).await?;
    }
    Ok(())
}

// ---------------------------------------------------------------- the API

/// `POST /api/cards/{id}/press {id}` (SPEC 0.313 §6): the button's id to the card's script.
/// `409` when the card is not live or its worker is not on line; `400` for an id with a line
/// break or over 256 bytes.
pub async fn press(
    State(app): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
    Json(b): Json<CardPressRequest>,
) -> ApiResult<Json<Value>> {
    let (s, row) = card_for(&app, &user, id).await?;
    if b.id.len() > MAX_PRESS_ID || b.id.contains(['\n', '\r']) {
        return Err(ApiError::BadRequest(format!(
            "the button id is up to {MAX_PRESS_ID} bytes without a line break"
        )));
    }
    let conn = s.worker_id.and_then(|w| app.workers.get(w));
    match conn {
        Some(conn) if row.state == "live" => {
            conn.send(HubFrame::CardPress {
                card_id: id,
                id: b.id,
            });
            Ok(Json(json!({"sent": true})))
        }
        _ => Err(ApiError::Conflict(
            "card_not_live",
            "the card has ended or its worker is offline".into(),
        )),
    }
}

/// `POST /api/cards/{id}/stop` (SPEC 0.313 §6): ■. `409` when the card is not live; with the
/// worker off line the hub ends the card `stopped` itself. An agent's `hqc_api` call (SPEC 0.314)
/// stops it without the note to the card's agent: the user did not press ■.
pub async fn stop(
    State(app): State<AppState>,
    user: CurrentUser,
    by_agent: Option<Extension<AgentCaller>>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let (s, row) = card_for(&app, &user, id).await?;
    if row.state != "live" {
        return Err(ApiError::Conflict(
            "card_not_live",
            "the card has ended".into(),
        ));
    }
    let sent = stop_one(&app, &s, id).await?;
    // The card is stopped by now: a note that cannot be stored does not undo it.
    if by_agent.is_none() {
        if let Err(e) = tell_agent_user_stopped(&app, &s, &row).await {
            tracing::error!(session_id = %s.id, card_id = %id, error = ?e, "the card-stopped note was not stored");
        }
    }
    Ok(Json(json!({"sent": sent})))
}

/// A user pressed ■ on `row`: the card's agent is told so, since the card's end alone tells it
/// nothing and a card gone without a failure is a riddle to it (SPEC 0.313). The note is no input:
/// it waits in the feed with no `delivery`, and goes in front of the agent's next input
/// (`db::take_card_stop_notes`), so ■ starts no agent and no turn. Its event id is made of the
/// card's, so a second press before the card ends writes no second note.
async fn tell_agent_user_stopped(
    app: &AppState,
    s: &SessionRow,
    row: &CardRow,
) -> anyhow::Result<()> {
    let id = row.id;
    let text = format!(
        "[hqc] The user stopped your live card {} (card {id}) with its ■ button; its script is stopped.",
        crate::leftovers::quoted(&row.title),
    );
    events::store_hub_event_with_id(
        app,
        s,
        crate::mcp::once_id("card_stopped", s.id, &id.to_string()),
        events::user_author(s.owner_id),
        "user.message",
        json!({"text": text, "artifact_ids": [], "card_stopped": id}),
        None,
        None,
    )
    .await?;
    Ok(())
}

async fn card_for(
    app: &AppState,
    user: &CurrentUser,
    id: Uuid,
) -> ApiResult<(SessionRow, CardRow)> {
    let row = row_of(&app.db, id).await?.ok_or(ApiError::NotFound)?;
    let s = api::session_for(app, user, row.session_id, Action::Write).await?;
    Ok((s, row))
}

// ---------------------------------------------------------------- cutting values

/// Whether `s` is an image the card drew: `data:<mime>;base64,` and then its bytes. Any other
/// string that starts with `data:` is text.
fn is_data_image(s: &str) -> bool {
    s.strip_prefix("data:")
        .and_then(|r| r.split_once(','))
        .and_then(|(head, _)| head.strip_suffix(";base64"))
        .is_some_and(|mime| {
            mime.len() <= 100 && mime.contains('/') && !mime.contains(char::is_whitespace)
        })
}

/// A `data:` string over [`MAX_STORED_IMAGE`] as a mark, wherever it is in `v`: what the stored
/// `card.ended` keeps of an image.
fn mark_images(v: &Value) -> Value {
    match v {
        Value::String(s) if s.len() > MAX_STORED_IMAGE && is_data_image(s) => {
            json!(format!("<image {} bytes>", s.len()))
        }
        Value::Array(a) => Value::Array(a.iter().map(mark_images).collect()),
        Value::Object(o) => {
            Value::Object(o.iter().map(|(k, v)| (k.clone(), mark_images(v))).collect())
        }
        other => other.clone(),
    }
}

/// `v` as `hqc_read` shows it (SPEC 0.313): a `data:` string as `<image N bytes>`; a string over
/// 1 KiB as its first KiB and `… (N bytes)`; an array with each item cut first, then the last
/// items that fit in 4 KiB and `N earlier left out`; an object field by field.
pub fn cut(v: &Value) -> Value {
    match v {
        Value::String(s) if is_data_image(s) => json!(format!("<image {} bytes>", s.len())),
        Value::String(s) if s.len() > CUT_STRING => {
            let mut end = CUT_STRING;
            while !s.is_char_boundary(end) {
                end -= 1;
            }
            json!(format!("{}… ({} bytes)", &s[..end], s.len()))
        }
        Value::Array(a) => {
            let items: Vec<Value> = a.iter().map(cut).collect();
            let (mut size, mut from) = (0usize, items.len());
            while from > 0 {
                let n = items[from - 1].to_string().len() + 1;
                if size + n > CUT_ARRAY {
                    break;
                }
                size += n;
                from -= 1;
            }
            let mut out = Vec::new();
            if from > 0 {
                out.push(json!(format!("{from} earlier left out")));
            }
            out.extend(items.into_iter().skip(from));
            Value::Array(out)
        }
        Value::Object(o) => Value::Object(o.iter().map(|(k, v)| (k.clone(), cut(v))).collect()),
        other => other.clone(),
    }
}

/// Room kept in a card's size for its `values_left_out` note.
const LEFT_OUT_NOTE: usize = 48;

/// `values` cut ([`cut`]) to what is left of `budget`: keys in order, each charged its whole
/// serialized size, up to the first one that does not fit, and the number of keys left out (SPEC
/// 0.313).
pub fn fit_values(values: &Map<String, Value>, budget: &mut usize) -> (Map<String, Value>, usize) {
    let mut shown = Map::new();
    for (i, (k, v)) in values.iter().enumerate() {
        let v = cut(v);
        let n = Value::String(k.clone()).to_string().len() + v.to_string().len() + 2;
        if n > *budget {
            return (shown, values.len() - i);
        }
        *budget -= n;
        shown.insert(k.clone(), v);
    }
    (shown, 0)
}

/// The live cards of session `session_id` for `hqc_read` (SPEC 0.313) and how many did not fit:
/// `card`, `title`, `state`, `values` cut ([`cut`]) to [`READ_BUDGET`] together with the rest of
/// the card (each charged its whole serialized size; keys in order up to the first that does not
/// fit, then `N keys left out`), `error_tail`, `started_at`. A card whose own fields do not fit is
/// left out.
pub async fn read_of(app: &AppState, session_id: Uuid) -> sqlx::Result<(Vec<Value>, usize)> {
    let mut budget = READ_BUDGET;
    let mut out = Vec::new();
    let mut cards_left = 0usize;
    for r in live_of_session(&app.db, session_id).await? {
        let (values, error_tail) = mem_of(app, r.id);
        let mut card = json!({
            "card": r.id,
            "title": r.title,
            "state": "live",
            "values": {},
            "error_tail": error_tail,
            "started_at": r.started_at,
        });
        let base = card.to_string().len() + LEFT_OUT_NOTE;
        if base > budget {
            cards_left += 1;
            continue;
        }
        budget -= base;
        let (shown, left) = fit_values(&values, &mut budget);
        card["values"] = Value::Object(shown);
        if left > 0 {
            card["values_left_out"] = json!(format!("{left} keys left out"));
        }
        out.push(card);
    }
    Ok((out, cards_left))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_title_takes_emoji_but_no_line_break_or_direction_mark() {
        for ok in [
            "Taxi",
            "⚠️ Deploy",
            "🌡️ Bench",
            "👨\u{200d}👩\u{200d}👧 Family",
            "🇳🇱",
        ] {
            assert!(title_fits(ok), "{ok:?}");
        }
        for bad in [
            "",
            "two\nlines",
            "a\u{202e}b",
            "a\u{2066}b",
            "a\u{200f}b",
            "a\u{2028}b",
            "a\u{2029}b",
        ] {
            assert!(!title_fits(bad), "{bad:?}");
        }
        assert!(title_fits(&"x".repeat(MAX_TITLE)));
        assert!(!title_fits(&"x".repeat(MAX_TITLE + 1)));
    }

    #[test]
    fn cut_marks_images_shortens_strings_and_keeps_the_tail_of_arrays() {
        let image = format!("data:image/png;base64,{}", "A".repeat(300));
        assert_eq!(
            cut(&json!(image)),
            json!(format!("<image {} bytes>", image.len()))
        );
        let long = "é".repeat(2000);
        let c = cut(&json!(long));
        let s = c.as_str().unwrap();
        assert!(s.starts_with("éé") && s.ends_with("(4000 bytes)"), "{s}");
        let lines: Vec<Value> = (0..2000).map(|i| json!(format!("line {i}"))).collect();
        let Value::Array(c) = cut(&Value::Array(lines)) else {
            panic!("not an array")
        };
        assert!(
            c[0].as_str().unwrap().ends_with("earlier left out"),
            "{:?}",
            c[0]
        );
        assert_eq!(c.last().unwrap(), &json!("line 1999"));
        assert!(c.iter().map(|v| v.to_string().len() + 1).sum::<usize>() <= CUT_ARRAY + 40);
        // Text that only starts with `data:` is text.
        assert_eq!(cut(&json!("data: 42 apples")), json!("data: 42 apples"));
        assert_eq!(
            cut(&json!("data:text/plain,hi")),
            json!("data:text/plain,hi")
        );
        assert_eq!(
            cut(&json!({"a": {"b": "x"}, "n": 1})),
            json!({"a": {"b": "x"}, "n": 1})
        );
    }

    #[test]
    fn a_stored_image_over_32_kib_is_a_mark_and_a_smaller_one_stays() {
        let big = format!("data:image/png;base64,{}", "A".repeat(MAX_STORED_IMAGE));
        let small = "data:image/png;base64,AAAA".to_string();
        let v = mark_images(&json!({"shot": big, "n": [small.clone()]}));
        assert_eq!(v["shot"], json!(format!("<image {} bytes>", big.len())));
        assert_eq!(v["n"][0], json!(small));
    }

    #[test]
    fn the_document_has_the_kit_before_the_page() {
        let d = document("<p id=\"mine\">x</p><style>.hqc-card{}</style>");
        let kit = d.find("hqc-card").unwrap();
        let js = d.find("window.hqc").unwrap();
        let page = d.find("id=\"mine\"").unwrap();
        assert!(kit < js && js < page, "{kit} {js} {page}");
        assert!(d.starts_with("<!doctype html>"));
    }
}
