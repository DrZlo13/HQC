//! Sessions of Claude Code mirrored from a worker, and who drives them (SPEC §9).
//!
//! - `mirror.event` ([`ingest`]): the event is stored in the session of its transcript
//!   (`runtime_session_id` on that worker), which follows the transcript into the event's
//!   workspace ([`follow`]), into another environment only once the owner allows it (a
//!   PendingRequest of kind [`FOLLOW`]); an unknown transcript becomes a session in the
//!   workspace's project with `cwd` from the record, the `ai-title` as title, and
//!   `locked_by: vscode` if the worker saw the file written within 30 s, else `none`
//!   (SPEC §9.1). A new event marked `recent` makes the session `locked_by: vscode`; if hqc
//!   had it, that is a release ([`released`]). With registry data (`held_by` in the frame,
//!   T20) the holder decides instead of `recent`.
//! - `locked_by` from the worker's `session.state` ([`next_lock`]): `vscode` wins, and a
//!   stopped process does not end a VS Code lock.
//! - Holders ([`holder`], T20): a live process outside hqc that holds the transcript open
//!   (the worker reads Claude Code's registry of live sessions) makes the session
//!   `locked_by: vscode` whatever is written to the file; from hqc that is a release with
//!   reason `vscode_open`. When it goes away the session is `none` at once, unless a process
//!   of hqc still runs it.
//! - `POST /takeover` ([`takeover`]): refused while a holder lives (`409 vscode_open`);
//!   without registry data, after 30 s of silence. The session becomes `locked_by: hqc` and
//!   the worker gets `session.start` with `mode: resume`.
//! - After `hello` the worker gets `mirror.set` for every mirrored workspace of its own, with
//!   the hub's sessions of the workspace and the time of their last event (T21): the
//!   worker's first pass over those transcripts skips what the hub already has.

use std::path::Path;

use chrono::Utc;
use hqc_proto::{
    event::EventKind,
    frame::{
        worker_approval, Ack, HeldBy, HubFrame, MirrorEvent, MirrorSet, MirrorSince,
        MIRROR_RECENT_S,
    },
};
use serde_json::{json, Value};

use crate::{
    app::AppState,
    db::{self, Inserted, NewEvent, PendingRow, SessionRow},
    delivery,
    error::{ApiError, ApiResult},
    events,
    worker_ws::{StartState, WorkerConn},
};

/// `kind` of the PendingRequest of a move after the transcript that waits for the owner
/// (SPEC §3, §9.2, §10.1).
pub const FOLLOW: &str = "follow";
/// `tool` of its `approval.request` (SPEC §10.1).
pub const FOLLOW_TOOL: &str = "session.follow";
/// What [`crate::mcp::once_id`] derives a follow's `request_id` from, with the session, the
/// workspace it is in now and the target: one request, and one answer, per move from here to
/// there.
const FOLLOW_ID: &str = "mirror follow";
/// What stands for "no workspace" in a follow's `request_id`.
const NO_WORKSPACE: &str = "none";
/// `system.code` written when a move after the transcript the owner allowed is refused (SPEC
/// §4, §9.2).
pub const NOT_MOVED: &str = "session_not_moved";

/// `system.code` written when hqc takes a session over from VS Code (SPEC §4, §9.3).
pub const TAKEN_OVER: &str = "session_taken_over";
/// `system.code` written when the session goes back to VS Code (SPEC §9.3).
pub const RELEASED: &str = "session_released";

const TAKEN_OVER_TEXT: &str = "hqc took over the session. If it is open in VS Code, its context \
    there is stale: reopen the session in VS Code after you switch back.";
const RELEASED_TEXT: &str = "The session was continued in VS Code: hqc stopped the agent, \
    interrupting a turn in progress. To drive it from here, take it over again.";
const RELEASED_OPEN_TEXT: &str = "The session was opened in VS Code: hqc stopped the agent, \
    interrupting a turn in progress. To drive it from here, close it in VS Code and take it \
    over again.";

/// `reason` of `session_released` and `error` of the takeover refusal: a live process
/// outside hqc holds the transcript (SPEC §4, §9.3).
pub const VSCODE_OPEN: &str = "vscode_open";
/// `reason` of `session_released`: someone else wrote to the transcript (SPEC §4, §9.3).
pub const FOREIGN_WRITE: &str = "foreign_write";

/// Why the session went to VS Code: its transcript is held, or was written from outside.
pub fn release_reason(s: &SessionRow) -> &'static str {
    if s.held_by.is_some() {
        VSCODE_OPEN
    } else {
        FOREIGN_WRITE
    }
}

/// Longest `cwd` of a mirrored record, in bytes (SPEC §20).
const MAX_CWD: usize = 4096;

/// A transcript's id as Claude Code writes it: a lowercase hyphenated uuid (SPEC §9.2, §20).
fn is_transcript_id(s: &str) -> bool {
    uuid::Uuid::try_parse(s).is_ok_and(|u| u.hyphenated().to_string() == s)
}

/// `cwd` of the record relative to the workspace, `.` for the workspace itself; `None`
/// when it lies outside.
fn relative_cwd(workspace: &str, cwd: &str) -> Option<String> {
    let rel = Path::new(cwd).strip_prefix(workspace).ok()?;
    let s = rel.to_string_lossy().into_owned();
    if s.split('/').any(|c| c == "..") {
        return None;
    }
    Some(if s.is_empty() { ".".into() } else { s })
}

/// What the hub answers a `mirror.event`.
#[derive(Debug, PartialEq)]
pub enum Ingested {
    Ack(Ack),
    /// A new transcript over the worker's daily limit (SPEC §20): `error mirror_quota`,
    /// retryable; the worker reads the transcript again at most once an hour (SPEC §9.1).
    Quota,
}

impl From<Ack> for Ingested {
    fn from(a: Ack) -> Self {
        Self::Ack(a)
    }
}

/// A `mirror.event` (SPEC §5.4): `ack {event_id, seq}`; without `seq` when the workspace is
/// not mirrored (any more) on this worker or the record lies outside it; `error
/// mirror_quota` for a new transcript over the daily limit.
pub async fn ingest(
    app: &AppState,
    conn: &WorkerConn,
    raw: &Value,
    m: &MirrorEvent,
) -> anyhow::Result<Ingested> {
    let event_id = m.event.event_id;
    let dropped = Ack {
        event_id: Some(event_id),
        seq: None,
        ..Ack::default()
    };
    let ws = match db::workspace_by_path(&app.db, conn.worker_id, &m.workspace_path).await? {
        Some(w) if w.mirror_enabled => w,
        _ => {
            tracing::debug!(worker_id = %conn.worker_id, path = %m.workspace_path, "mirror.event for a workspace that is not mirrored, dropped");
            return Ok(dropped.into());
        }
    };
    if !is_transcript_id(&m.runtime_session_id) {
        tracing::warn!(worker_id = %conn.worker_id, runtime_session_id = %m.runtime_session_id, "mirror.event with a runtime_session_id that is not a uuid, dropped");
        return Ok(dropped.into());
    }
    if m.cwd.len() > MAX_CWD {
        tracing::warn!(worker_id = %conn.worker_id, len = m.cwd.len(), "mirror.event with a cwd over {MAX_CWD} bytes, dropped");
        return Ok(dropped.into());
    }
    let Some(cwd) = relative_cwd(&ws.path, &m.cwd) else {
        tracing::warn!(worker_id = %conn.worker_id, cwd = %m.cwd, workspace = %ws.path, "mirror.event outside its workspace, dropped");
        return Ok(dropped.into());
    };
    if matches!(
        m.event.kind,
        EventKind::AgentDelta { .. }
            | EventKind::SubagentsLive { .. }
            | EventKind::TokensRate { .. }
            | EventKind::SchedulesLive { .. }
            // The adapter's alone (SPEC §4): stored only through the worker's `event`, which
            // keeps of its ids the agent's own output.
            | EventKind::Retraction { .. }
            // A live card is the worker's own (SPEC 0.313): taken only through `event`, where
            // the hub checks the card against the request that allowed it.
            | EventKind::Card { .. }
            | EventKind::CardEnded { .. }
            | EventKind::CardState { .. }
    ) {
        return Ok(dropped.into());
    }
    let title = m.title.as_deref().and_then(crate::worker_ws::runtime_title);
    let held = m.held_by.as_ref().and_then(|h| h.as_ref());
    let mut s = match db::session_by_runtime(&app.db, conn.worker_id, &m.runtime_session_id).await?
    {
        Some(s) => match &m.held_by {
            Some(h) => {
                holder(app, &s, h.clone()).await?;
                db::session(&app.db, s.id).await?.unwrap_or(s)
            }
            None => s,
        },
        None => {
            let limits = &app.config.limits;
            let (today, in_workspace) = db::imported_counts(&app.db, conn.worker_id, ws.id).await?;
            if in_workspace >= limits.mirror_sessions_per_workspace {
                tracing::warn!(worker_id = %conn.worker_id, workspace = %ws.path, in_workspace, runtime_session_id = %m.runtime_session_id, "mirror: too many imported sessions in the workspace, event dropped");
                return Ok(dropped.into());
            }
            // The first import after the mirror went on everywhere (T21) may bring more
            // transcripts than a day allows: they wait, they are not lost (SPEC §9.1, §20).
            if today >= limits.mirror_sessions_per_day {
                tracing::warn!(worker_id = %conn.worker_id, workspace = %ws.path, today, runtime_session_id = %m.runtime_session_id, "mirror: daily limit of imported sessions reached, the worker retries later");
                return Ok(Ingested::Quota);
            }
            let id = db::create_session(
                &app.db,
                db::NewSession {
                    project_id: ws.project_id,
                    owner_id: ws.owner_id,
                    workspace_id: Some(ws.id),
                    worker_id: Some(conn.worker_id),
                    cwd: &cwd,
                    title: None,
                    model: None,
                    auto_approve: false,
                    permission_mode: None,
                },
            )
            .await?;
            // With registry data only a holder makes it VS Code's (SPEC §9.3).
            let lock = match &m.held_by {
                Some(h) if h.is_some() => "vscode",
                None if m.recent => "vscode",
                _ => "none",
            };
            db::adopt_transcript(&app.db, id, &m.runtime_session_id, lock).await?;
            if let Some(h) = held {
                db::set_holder(&app.db, id, Some(&serde_json::to_value(h)?)).await?;
            }
            if let Some(t) = &title {
                db::set_runtime_title(&app.db, id, t).await?;
            }
            let s = db::session(&app.db, id)
                .await?
                .ok_or_else(|| anyhow::anyhow!("session {id} vanished"))?;
            tracing::info!(session_id = %id, runtime_session_id = %m.runtime_session_id, workspace = %ws.path, %cwd, locked_by = lock, "session imported from Claude Code");
            let created = events::system(
                app,
                &s,
                "session_created",
                "Session imported from Claude Code",
            )
            .await?;
            // An imported session comes in read (SPEC §9.1).
            db::set_read_cursor(&app.db, s.owner_id, id, created.seq).await?;
            s
        }
    };

    let kind_name = raw
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let author = match m.event.kind {
        // A prompt, and the answers to a question card (SPEC §9.1).
        EventKind::UserMessage { .. } | EventKind::ClarifyResponse { .. } => {
            events::user_author(s.owner_id)
        }
        // `session_forked` (SPEC §9.3).
        EventKind::System { .. } => json!({"kind": "system"}),
        _ => json!({"kind": "agent", "id": s.id}),
    };
    let mut payload = raw.get("payload").cloned().unwrap_or(Value::Null);
    // Only the owner's `POST /input` makes a message a reaction (SPEC 0.303), and only the hub
    // writes its notes that the user stopped a live card (SPEC 0.313); the worker's mirror never
    // sends either.
    if matches!(m.event.kind, EventKind::UserMessage { .. }) {
        if let Some(p) = payload.as_object_mut() {
            for key in ["reaction", "card_stopped", "told_in"] {
                if p.remove(key).is_some() {
                    tracing::warn!(session_id = %s.id, key, "a mirrored user.message carried a hub's field: dropped");
                }
            }
        }
    }
    // Only the hub says that the agent shared a secret (SPEC 0.346).
    if matches!(m.event.kind, EventKind::System { .. }) {
        if let Some(p) = payload.as_object_mut() {
            if p.remove("shared_secret").is_some() {
                tracing::warn!(session_id = %s.id, "a mirrored system event carried `shared_secret`: dropped");
            }
        }
    }
    let new = NewEvent {
        event_id,
        session_id: s.id,
        ts: m.event.ts,
        author,
        kind: kind_name,
        payload,
        chain: None,
        client_op_id: None,
        // A typed prompt is input that reached its agent (SPEC §9.2); nothing mirrored is
        // pending input for the hub to deliver (SPEC §20).
        delivery: matches!(m.event.kind, EventKind::UserMessage { .. })
            .then(|| "delivered".to_string()),
        delivered_at: m.event.delivered_at,
    };
    // A record written before the hub had the session is taken as history the owner has seen
    // in VS Code: read; what is written after it is unread (SPEC §9.1).
    let inserted = if m.event.ts < s.created_at {
        db::insert_event_read(&app.db, &new, s.owner_id).await?
    } else {
        db::insert_event(&app.db, &new).await?
    };
    let ack = match inserted {
        Inserted::New(row) => {
            events::after_mirror_store(app, &s, &row, &m.event.kind).await?;
            if m.recent && !s.archived {
                db::touch_vscode(&app.db, s.id).await?;
                // With registry data the holder decides ([`holder`]): a write without one
                // came from a process that has ended (SPEC §9.3).
                if s.locked_by != "vscode" && m.held_by.is_none() {
                    db::set_locked_by(&app.db, s.id, "vscode").await?;
                    if s.locked_by == "hqc" {
                        released(app, s.id, release_reason(&s)).await?;
                    }
                }
            }
            // A record the session already has says nothing about where its chat goes on: a
            // copy read from its start brings all of them again (SPEC §9.2). Last, so that a
            // failed move leaves the stored record handled.
            if s.workspace_id != Some(ws.id) {
                s = follow(app, conn, s, &ws, &cwd, m).await?;
            }
            Ack {
                event_id: Some(event_id),
                seq: Some(row.seq as u64),
                ..Ack::default()
            }
        }
        Inserted::Duplicate(seq) => Ack {
            event_id: Some(event_id),
            seq: Some(seq as u64),
            ..Ack::default()
        },
        Inserted::UnknownSession => dropped,
    };
    if let Some(t) = &title {
        if db::set_runtime_title(&app.db, s.id, t).await? {
            crate::approver::related_changed(app, s.id).await;
        }
    }
    app.session_changed(s.id);
    Ok(ack.into())
}

/// The new record `m` of session `s`'s transcript, just stored, comes from workspace `ws`, not
/// the session's (SPEC §9.2): a chat continued in another folder from a copy of its
/// transcript. Unless `ws` is another owner's, the session [`stays`] or the record is older
/// than the session's newest one, the session follows it into `ws` and its project, with `cwd`
/// as an import there would get it ([`moved`]). Into a workspace in another environment than
/// the session's folder now (or from no folder) only once the owner allows it: the first such
/// record asks ([`ask_owner`]) and an allowed move is made by the answer ([`allowed`]), never
/// by a record. A request for that move, open or answered, means records ask nothing more: one
/// answer per move from here to there.
async fn follow(
    app: &AppState,
    conn: &WorkerConn,
    s: SessionRow,
    ws: &db::WorkspaceRow,
    cwd: &str,
    m: &MirrorEvent,
) -> anyhow::Result<SessionRow> {
    // As a move (SPEC §3 Session): only into a workspace of the session's owner.
    if ws.owner_id != s.owner_id || stays(&s) {
        return Ok(s);
    }
    // The old window writes into the old file for a while, and both files may be read
    // again from the start: the session ends where the newest record was written. The newest
    // only grows while the connection lasts, so a record older than the one last seen needs
    // no query: a copy with no `since` (its old folder not mirrored) comes whole.
    let seen = conn
        .st
        .lock()
        .await
        .sessions
        .get(&s.id)
        .and_then(|c| c.newest);
    if seen.is_some_and(|t| m.event.ts < t) {
        return Ok(s);
    }
    let newest = db::newest_record_ts(&app.db, s.id).await?;
    conn.st
        .lock()
        .await
        .sessions
        .entry(s.id)
        .or_default()
        .newest = newest;
    if newest.is_some_and(|t| m.event.ts < t) {
        return Ok(s);
    }
    // As the hub has them from the worker's `hello`: a query to the worker would wait on this
    // connection's own loop.
    let here = match s.workspace_id {
        Some(w) => db::workspace(&app.db, w).await?,
        None => None,
    };
    if !here
        .as_ref()
        .is_some_and(|h| h.environment == ws.environment)
    {
        let from = s
            .workspace_id
            .map_or_else(|| NO_WORKSPACE.to_string(), |w| w.to_string());
        let request_id =
            crate::mcp::once_id(FOLLOW_ID, s.id, &format!("{from}\n{}", ws.id)).to_string();
        // Open, it waits; answered, the answer is used up: only the answer moves the session.
        if db::request_by_id(&app.db, s.id, FOLLOW, &request_id)
            .await?
            .is_none()
        {
            // The folder the agent starts in; `cwd` is the agent's text, and the card may not
            // show it with its own lines or reordered (as for `hqc_move`, SPEC §7).
            let folder = match cwd {
                "." => ws.path.clone(),
                c => Path::new(&ws.path).join(c).to_string_lossy().into_owned(),
            };
            if crate::moves::unshowable(&folder) {
                tracing::warn!(session_id = %s.id, workspace = %ws.path, folder = ?folder, "a follow of the transcript into a folder with control characters or bidirectional controls, not asked");
                return Ok(s);
            }
            ask_owner(app, &s, ws, here.as_ref(), &folder, cwd, &request_id).await?;
        }
        return Ok(s);
    }
    moved(app, &s, ws, cwd).await?;
    Ok(db::session(&app.db, s.id).await?.unwrap_or(s))
}

/// Why session `s` does not follow its transcript (SPEC §9.2): hqc runs it (`locked_by: hqc`),
/// or any move refuses it ([`crate::moves::may_move`]); `None` when it may follow.
fn refusal(s: &SessionRow) -> Option<String> {
    if s.locked_by == "hqc" {
        return Some("hqc runs the session".into());
    }
    crate::moves::may_move(s).err().map(|e| e.to_string())
}

/// A session that does not follow its transcript ([`refusal`]). The record stays stored.
fn stays(s: &SessionRow) -> bool {
    refusal(s).is_some()
}

/// Session `s` moves into `ws` after its transcript, `cwd` as the record's (SPEC §9.2), and
/// its feed gets `system session_moved` as after a move; the connection's start state goes
/// back to "not started", so the next start runs the agent in the new folder.
async fn moved(
    app: &AppState,
    s: &SessionRow,
    ws: &db::WorkspaceRow,
    cwd: &str,
) -> anyhow::Result<()> {
    let name = |p: Option<db::ProjectRow>| p.map_or_else(|| "?".to_string(), |p| p.name);
    let from = name(db::project(&app.db, s.project_id).await?);
    let to = name(db::project(&app.db, ws.project_id).await?);
    db::move_session(&app.db, s, ws.project_id, ws.id, cwd).await?;
    if let Some(conn) = s.worker_id.and_then(|w| app.workers.get(w)) {
        conn.st.lock().await.sessions.entry(s.id).or_default().start = StartState::NotStarted;
    }
    let moved = db::session(&app.db, s.id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("session {} vanished", s.id))?;
    events::system(
        app,
        &moved,
        crate::moves::MOVED,
        &format!("The session moved from {from} to {to} ({})", ws.path),
    )
    .await?;
    tracing::info!(session_id = %s.id, runtime_session_id = ?s.runtime_session_id, from = ?s.workspace_id, workspace = %ws.path, %cwd, "session follows its transcript into another workspace");
    app.session_changed(s.id);
    // A moved approver has another address: the headers of the sessions it decides for.
    crate::approver::related_changed(app, s.id).await;
    Ok(())
}

/// The owner is asked whether session `s` follows its transcript into `ws`, from its folder
/// `here` now (SPEC §9.2, §10.1): an `approval.request` of the hub in the session's feed naming
/// the folder the agent starts in (`folder`, showable), the project it lands in and both
/// environments, with the options `once` / `deny`, and an open request of kind [`FOLLOW`] keyed
/// by `request_id`, which keeps what the move needs (`follow`: the workspace, the record's
/// `cwd`). No expiry and no worker: nobody's call waits on it, so neither the agent's process
/// stopping nor a worker restart cancels it. One card per session: while one waits, a record
/// from anywhere else asks nothing.
async fn ask_owner(
    app: &AppState,
    s: &SessionRow,
    ws: &db::WorkspaceRow,
    here: Option<&db::WorkspaceRow>,
    folder: &str,
    cwd: &str,
    request_id: &str,
) -> anyhow::Result<()> {
    let project = db::project(&app.db, ws.project_id)
        .await?
        .map_or_else(|| "?".to_string(), |p| p.name);
    let now = match here {
        Some(h) => format!(
            "its folder now, {}, is in environment {}",
            h.path, h.environment
        ),
        None => "it has no folder now".to_string(),
    };
    let description = format!(
        "The transcript of this session is continued in {folder}, of project {project}, in \
         environment {} ({now}). Allowed, the session moves there, and its next start runs \
         the agent there.",
        ws.environment
    );
    let payload = json!({
        "request_id": request_id,
        "tool": FOLLOW_TOOL,
        "description": description,
        "options": [
            {"id": worker_approval::ONCE, "label": "Allow", "canonical": "once"},
            {"id": worker_approval::DENY, "label": "Deny", "canonical": "deny"},
        ],
    });
    let mut stored = payload.clone();
    stored["follow"] = json!({"workspace_id": ws.id, "cwd": cwd});
    hqc_proto::replace_nul_json(&mut stored);
    {
        // Held until the request is stored, as for an `hqc_move` that asks.
        let _lock = app.owner_lock("follow request", s.owner_id).await;
        if db::has_open_request(&app.db, s.id, FOLLOW).await?
            || !db::open_request(&app.db, FOLLOW, s.id, request_id, &stored, None, None).await?
        {
            return Ok(());
        }
    }
    tracing::info!(session_id = %s.id, %request_id, workspace = %ws.path, from = ?here.map(|h| &h.environment), to = %ws.environment, "a follow of the transcript asks the owner");
    events::store_hub_event(
        app,
        s,
        json!({"kind": "system"}),
        "approval.request",
        payload,
        None,
        None,
    )
    .await?;
    Ok(())
}

/// The owner allowed request `p` of kind [`FOLLOW`] (closed already): the session moves as
/// [`follow_allowed`] says. Off the answer's HTTP request, so that a client that goes away does
/// not cut the move short; an error is logged.
pub fn allowed(app: &AppState, p: PendingRow) {
    let app = app.clone();
    tokio::spawn(async move {
        if let Err(e) = follow_allowed(&app, &p).await {
            tracing::error!(session_id = %p.session_id, request_id = %p.request_id, error = %e, "an allowed follow of the transcript failed");
        }
    });
}

/// The session of the allowed request `p`, read anew, moves into the workspace the request
/// names, as [`follow`] moves it. Already there, or the workspace gone, nothing moves; one that
/// does not follow now ([`refusal`]) stays, and its feed says why.
async fn follow_allowed(app: &AppState, p: &PendingRow) -> anyhow::Result<()> {
    let f = &p.payload["follow"];
    let (Some(ws), Some(cwd)) = (
        f["workspace_id"]
            .as_str()
            .and_then(|w| w.parse::<uuid::Uuid>().ok()),
        f["cwd"].as_str(),
    ) else {
        anyhow::bail!("a follow request without its workspace or cwd");
    };
    let (Some(s), Some(ws)) = (
        db::session(&app.db, p.session_id).await?,
        db::workspace(&app.db, ws).await?,
    ) else {
        return Ok(());
    };
    if s.workspace_id == Some(ws.id) {
        return Ok(());
    }
    if let Some(why) = refusal(&s) {
        tracing::info!(session_id = %s.id, request_id = %p.request_id, %why, "an allowed follow of the transcript refused");
        events::system(
            app,
            &s,
            NOT_MOVED,
            // The answer is used up: no record moves the session later.
            &format!(
                "The session did not move to {}: {why}. The answer is used up; move the session \
                 by hand",
                ws.path
            ),
        )
        .await?;
        return Ok(());
    }
    moved(app, &s, &ws, cwd).await
}

/// The new `locked_by` when the worker reports `reported` for a session that has `prev`
/// (SPEC §9.3): the worker's `vscode` (it stopped its agent for another writer) always wins;
/// a VS Code lock is not ended by the worker's process stopping or by a process the hub
/// did not start for a takeover.
pub fn next_lock<'a>(prev: &'a str, reported: &'a str) -> &'a str {
    match (prev, reported) {
        (_, "vscode") | ("vscode", _) => "vscode",
        (_, r) => r,
    }
}

/// The session went from hqc to VS Code: `system session_released` with `reason`
/// ([`VSCODE_OPEN`] or [`FOREIGN_WRITE`]), pending input fails (it would otherwise wait for
/// a takeover nobody asked for).
pub async fn released(app: &AppState, session_id: uuid::Uuid, reason: &str) -> anyhow::Result<()> {
    let Some(s) = db::session(&app.db, session_id).await? else {
        return Ok(());
    };
    tracing::info!(%session_id, reason, "session continued in VS Code");
    for row in db::move_inputs(&app.db, session_id, "pending", "failed").await? {
        delivery::notify_delivery(app, &row);
        // An ask it carried is answered at once, not at its timeout.
        crate::peers::input_failed(app, &s, &row, "the session continues in VS Code").await?;
    }
    let text = if reason == VSCODE_OPEN {
        RELEASED_OPEN_TEXT
    } else {
        RELEASED_TEXT
    };
    events::system_with(
        app,
        &s,
        json!({"text": text, "code": RELEASED, "reason": reason}),
    )
    .await?;
    app.session_changed(session_id);
    Ok(())
}

/// A holder report for session `s` (SPEC §9.3): `Some` — a live process outside hqc holds
/// the transcript, the session is VS Code's (from hqc: a release, reason `vscode_open`);
/// `None` — nobody holds it, a VS Code lock ends at once unless a process of hqc still runs
/// the session.
pub async fn holder(app: &AppState, s: &SessionRow, held_by: Option<HeldBy>) -> anyhow::Result<()> {
    let new = held_by.as_ref().map(serde_json::to_value).transpose()?;
    if s.held_by == new {
        return Ok(());
    }
    tracing::info!(session_id = %s.id, held_by = ?held_by, locked_by = %s.locked_by, "holder of the session changed");
    db::set_holder(&app.db, s.id, new.as_ref()).await?;
    match held_by {
        Some(_) if !s.archived && s.locked_by != "vscode" => {
            db::set_locked_by(&app.db, s.id, "vscode").await?;
            if s.locked_by == "hqc" {
                released(app, s.id, VSCODE_OPEN).await?;
            }
        }
        None if s.locked_by == "vscode" && s.process_state == "stopped" => {
            db::set_locked_by(&app.db, s.id, "none").await?;
        }
        _ => {}
    }
    app.session_changed(s.id);
    Ok(())
}

/// `POST /api/sessions/{id}/takeover` (SPEC §9.3).
pub async fn takeover(app: &AppState, s: &SessionRow) -> ApiResult<()> {
    if s.archived {
        return Err(ApiError::Conflict(
            "archived",
            "the session is archived".into(),
        ));
    }
    if s.locked_by == "hqc" {
        return Ok(());
    }
    if let Some(h) = &s.held_by {
        let mut extra = serde_json::Map::new();
        extra.insert("held_by".into(), h.clone());
        return Err(ApiError::ConflictWith(
            VSCODE_OPEN,
            "the session is open in VS Code: close it there and take it over again".into(),
            extra,
        ));
    }
    // With the registry, nobody holding the transcript is enough; the 30 s of silence are
    // for workers that cannot tell (SPEC §9.3).
    let registry = match s.worker_id {
        Some(w) => db::worker_has_registry(&app.db, w).await?,
        None => false,
    };
    // A VS Code lock without a time counts as written just now (T22): the lock is set with
    // one, so a missing time is no proof of silence.
    if s.locked_by == "vscode" && !registry {
        let quiet = s
            .vscode_active_at
            .map_or(0, |at| (Utc::now() - at).num_seconds());
        if quiet < MIRROR_RECENT_S as i64 {
            return Err(ApiError::Conflict(
                "vscode_active",
                format!(
                    "VS Code wrote to the session {quiet} s ago; take it over after {MIRROR_RECENT_S} s of silence"
                ),
            ));
        }
    }
    if !s.worker_id.is_some_and(|w| app.workers.is_online(w)) {
        return Err(ApiError::Conflict(
            "worker_offline",
            "the session's worker is offline".into(),
        ));
    }
    db::set_locked_by(&app.db, s.id, "hqc").await?;
    // `mode: resume` with the transcript's uuid: the adapter continues it with `--resume`.
    db::mark_start_sent(&app.db, s.id).await?;
    events::system(app, s, TAKEN_OVER, TAKEN_OVER_TEXT).await?;
    tracing::info!(session_id = %s.id, runtime_session_id = ?s.runtime_session_id, "session taken over from VS Code");
    delivery::kick(app, s.id, true).await;
    app.session_changed(s.id);
    Ok(())
}

/// After `hello`: the worker learns which of its folders are mirrored.
pub async fn after_hello(app: &AppState, conn: &WorkerConn) -> anyhow::Result<()> {
    for ws in db::mirrored_workspaces(&app.db, conn.worker_id).await? {
        enable(app, conn, &ws).await?;
    }
    Ok(())
}

/// `mirror.set` with `enabled: true` for `ws` and the hub's sessions in it (SPEC §9.1, T21).
pub async fn enable(
    app: &AppState,
    conn: &WorkerConn,
    ws: &db::WorkspaceRow,
) -> anyhow::Result<()> {
    let sessions = db::mirror_since(&app.db, ws.id)
        .await?
        .into_iter()
        .map(|(runtime_session_id, since_ts)| MirrorSince {
            runtime_session_id,
            since_ts,
        })
        .collect();
    conn.send(HubFrame::MirrorSet(MirrorSet {
        workspace_path: ws.path.clone(),
        enabled: true,
        sessions,
    }));
    Ok(())
}

pub fn disable(conn: &WorkerConn, path: &str) {
    conn.send(HubFrame::MirrorSet(MirrorSet {
        workspace_path: path.to_string(),
        enabled: false,
        sessions: vec![],
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cwd_inside_the_workspace() {
        assert_eq!(relative_cwd("/a/b", "/a/b").as_deref(), Some("."));
        assert_eq!(relative_cwd("/a/b", "/a/b/c/d").as_deref(), Some("c/d"));
        assert_eq!(relative_cwd("/a/b", "/a/bc"), None);
        assert_eq!(relative_cwd("/a/b", "/x"), None);
    }

    #[test]
    fn transcript_ids() {
        assert!(is_transcript_id("0f6a3c1e-8a59-4bb4-9a51-3f0f6c3c2b11"));
        assert!(!is_transcript_id("0F6A3C1E-8A59-4BB4-9A51-3F0F6C3C2B11"));
        assert!(!is_transcript_id("0f6a3c1e8a594bb49a513f0f6c3c2b11"));
        assert!(!is_transcript_id("../../x"));
        assert!(!is_transcript_id(""));
    }

    #[test]
    fn lock_transitions() {
        assert_eq!(next_lock("hqc", "vscode"), "vscode");
        assert_eq!(next_lock("vscode", "none"), "vscode");
        assert_eq!(next_lock("vscode", "hqc"), "vscode");
        assert_eq!(next_lock("none", "hqc"), "hqc");
        assert_eq!(next_lock("hqc", "none"), "none");
    }
}
