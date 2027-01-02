//! A session moves to another worker: the same conversation of Claude Code goes on, on another
//! machine of the owner's (SPEC §5.3, §6, §7, §17.6).
//!
//! `POST /api/sessions/{id}/move` with a `worker_id` of another worker and `hqc_move` with a
//! `worker` ([`begin`]) start a [`MoveJob`], which the hub drives from here, kept in memory
//! only ([`AppState::moving`]). The machines know only the hub, so the conversation file goes
//! through it, in parts ([`put_part`], [`get_part`]), and the steps are the hub's:
//!
//! 1. The session is paused ([`crate::pause`]), which holds its input on the hub, and the agent
//!    on the old worker stops: a turn the owner's window cuts is stopped at once, a turn of an
//!    agent that asked for the move ends by itself; then the hub's `session.kill` is answered.
//! 2. The old worker puts the file up in parts (`session.export`).
//! 3. The new worker takes it down and puts it where Claude Code looks for the conversation of
//!    its folder (`session.import`).
//! 4. One transaction switches the session to the new worker ([`switch`]), with its folder and
//!    project there when they are new; its feed gets the line `session_moved` and the agent a
//!    note that it was moved.
//! 5. The old worker deletes the copy it handed out (`session.drop_transcript`); when it cannot,
//!    the feed says where it is (`transcript_not_dropped`) and the hub does not try again.
//! 6. The agent starts on the new worker; the move ends with its answer to `session.start`. A
//!    session that was paused before the move, or is archived, starts none: the move ends after
//!    step 5.
//!
//! Before the switch a move that fails leaves the session on the old worker, paused, with a line
//! `session_not_moved`; the new worker is told to delete what it put down. After the switch
//! nothing undoes it: the old worker's events are dropped as another worker's. A failed move is
//! shown in the session's `move` until the client clears it ([`clear`]) or a new move starts; a
//! hub that restarts forgets every move.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use axum::{
    body::Body,
    extract::{Path as UrlPath, State},
    http::{header, HeaderMap, StatusCode},
    response::Response,
    Json,
};
use chrono::Utc;
use futures_util::StreamExt;
use hqc_proto::{
    api::{MoveStep, SessionMove},
    disk::free_bytes,
    event::{Chain, EventKind},
    frame::{
        transfer_parts, Exported, HubFrame, ResultBody, TranscriptDrop, TranscriptExport,
        TranscriptImport, TranscriptSize, TranscriptSizeRequest, WireError, MAX_TRANSFER_BYTES,
        TRANSFER_BYTES_HEADER, TRANSFER_PART_BYTES,
    },
};
use serde_json::{json, Value};
use tokio::{io::AsyncWriteExt, sync::Notify};
use uuid::Uuid;

use crate::{
    api,
    app::AppState,
    artifacts::worker_of,
    auth::CurrentUser,
    db::{self, NewEvent, SessionRow, WorkerRow},
    error::{ApiError, ApiResult},
    events::{self, Source},
    mcp::once_id,
    moves,
    security::ClientIp,
    worker_ws::{Reply, RequestError, StartState},
};

/// `system.code` of the line that says a move did not happen, and why.
pub const NOT_MOVED: &str = "session_not_moved";
/// `system.code` of the line that says the old copy of the conversation is still on the old
/// worker, and where.
pub const NOT_DROPPED: &str = "transcript_not_dropped";
/// What [`once_id`] derives the id of the note to the agent from.
const NOTE: &str = "hqc_move_across wake";
/// How often a waiting move looks whether it is to go on.
const TICK: Duration = Duration::from_millis(250);

/// The place of a session in [`AppState::moving`].
pub enum Slot {
    /// A move is being set up: checked and about to start.
    Reserved,
    Job(Arc<MoveJob>),
}

/// A move of a session to another worker.
pub struct MoveJob {
    pub session_id: Uuid,
    pub from_worker: Uuid,
    pub from_name: String,
    /// The connection of the old worker the move began on: another one is a restart.
    from_conn: Uuid,
    pub to_worker: Uuid,
    pub to_name: String,
    to_conn: Uuid,
    /// Names the move in the frames, in the hub's route of the parts and on the workers.
    pub transfer_id: Uuid,
    /// The folder on the new worker, and the project the session lands in (a slug, an id or
    /// nothing for a new project).
    pub path: String,
    pub project: Option<String>,
    /// What the result of `hqc_move` and the lines of the feed call the project.
    pub project_label: String,
    /// Where the conversation file was on the old worker.
    old_copy: String,
    old_path: String,
    runtime_session_id: String,
    /// The agent asked for the move itself (`hqc_move`).
    from_agent: bool,
    /// The session was paused before the move began.
    was_paused: bool,
    /// The pause the move set cut a turn. A session that was paused already was cut, if at all,
    /// by that pause, whose resume note says so.
    cut_turn: bool,
    /// Subagents or background tasks ran when it began.
    background: bool,
    /// The chain of the turn of the `hqc_move` call, which the note to the agent continues.
    turn: Option<Chain>,
    /// What a turn that ended wakes ([`turn_ended`]).
    turn_ended: Notify,
    /// What an answer to `session.start` wakes ([`started`], [`start_failed`]).
    started: Notify,
    st: Mutex<JobState>,
}

struct JobState {
    step: MoveStep,
    /// Twice the size of the file, as far as it is known.
    bytes_total: u64,
    /// Bytes of each part that came up to the hub and that went down to the new worker; a part
    /// put again counts from its start.
    up: HashMap<u64, u64>,
    down: HashMap<u64, u64>,
    error: Option<String>,
    failed_at: Option<MoveStep>,
    /// The last time a part moved or a worker answered.
    active: Instant,
    told: Instant,
    /// The old worker may put parts up; the new worker may take them down.
    takes_parts: bool,
    serves_parts: bool,
    /// The size of the whole file, from the first part.
    file_bytes: Option<u64>,
    /// Why the move must end now; the step that waits reads it.
    abort: Option<String>,
    /// The answer to the start on the new worker.
    start: Option<Result<(), String>>,
}

impl MoveJob {
    fn state(&self) -> std::sync::MutexGuard<'_, JobState> {
        self.st.lock().unwrap()
    }

    /// The session is held in its move until the move comes to the start of its agent: a pause, a
    /// resume, a restart, a fork and another move would meet an agent that is not where they think.
    fn blocks(&self) -> bool {
        matches!(self.state().step, MoveStep::Waiting | MoveStep::Copying)
    }

    /// `move` of the session object.
    fn view(&self) -> SessionMove {
        let st = self.state();
        let copying = st.step == MoveStep::Copying;
        let failed = st.step == MoveStep::Failed;
        SessionMove {
            to_worker_id: self.to_worker,
            to_worker: self.to_name.clone(),
            path: self.path.clone(),
            step: st.step,
            bytes_done: copying
                .then(|| st.up.values().sum::<u64>() + st.down.values().sum::<u64>()),
            bytes_total: copying.then_some(st.bytes_total),
            error: if failed { st.error.clone() } else { None },
            failed_at: if failed { st.failed_at } else { None },
        }
    }

    fn set_step(&self, app: &AppState, step: MoveStep) {
        self.state().step = step;
        app.session_changed(self.session_id);
    }

    fn touch(&self) {
        self.state().active = Instant::now();
    }

    fn idle(&self) -> Duration {
        self.state().active.elapsed()
    }

    fn aborted(&self) -> Option<String> {
        self.state().abort.clone()
    }

    /// The move ends at its next look, with `why`.
    fn abort(&self, why: String) {
        self.state().abort.get_or_insert(why);
    }

    /// Tells the clients how far the parts have got, at most once a second.
    fn progress(&self, app: &AppState) {
        let due = {
            let mut st = self.state();
            let due = st.told.elapsed() >= Duration::from_secs(1);
            if due {
                st.told = Instant::now();
            }
            due
        };
        if due {
            app.session_changed(self.session_id);
        }
    }
}

/// `move` of every session whose move is under way or failed, as it is now. A view of sessions
/// takes it before it reads their rows ([`crate::state::views`]): the switch writes the new worker
/// into the row before the move ends, so the row read first and `move` read after a move that
/// ends in between would show the old worker with no `move`.
pub fn moves(app: &AppState) -> crate::state::Moves {
    app.moving
        .lock()
        .unwrap()
        .iter()
        .filter_map(|(id, slot)| match slot {
            Slot::Job(j) => Some((*id, j.view())),
            Slot::Reserved => None,
        })
        .collect()
}

/// Whether a move holds the session and has not come to the start of its agent yet. Asked after the
/// session's row was read: a row of the new worker with no move holding it is past that point.
pub fn switching(app: &AppState, session_id: Uuid) -> bool {
    matches!(app.moving.lock().unwrap().get(&session_id), Some(Slot::Job(j)) if j.blocks())
}

/// `409 moving` while the session is in a move that has not come to the start of its agent yet.
pub fn refuse_if_moving(app: &AppState, session_id: Uuid) -> ApiResult<()> {
    let busy = match app.moving.lock().unwrap().get(&session_id) {
        Some(Slot::Reserved) => true,
        Some(Slot::Job(j)) => j.blocks(),
        None => false,
    };
    if busy {
        return Err(moving());
    }
    Ok(())
}

fn moving() -> ApiError {
    ApiError::Conflict(
        "moving",
        "the session is moving to another machine: wait until its agent starts there, or until \
         the move fails"
            .into(),
    )
}

/// A place in [`AppState::moving`] kept for a move being set up; given up when it is dropped
/// without [`Reservation::job`].
struct Reservation<'a> {
    app: &'a AppState,
    id: Uuid,
    held: bool,
}

impl<'a> Reservation<'a> {
    /// `409 moving` when the session is in a move that has not come to the start of its agent yet.
    /// A failed move and one that starts the agent do not hold it.
    fn new(app: &'a AppState, id: Uuid) -> ApiResult<Self> {
        let mut m = app.moving.lock().unwrap();
        match m.get(&id) {
            Some(Slot::Reserved) => return Err(moving()),
            Some(Slot::Job(j)) if j.blocks() => return Err(moving()),
            _ => {}
        }
        m.insert(id, Slot::Reserved);
        Ok(Self {
            app,
            id,
            held: true,
        })
    }

    fn job(mut self, job: Arc<MoveJob>) {
        self.held = false;
        self.app
            .moving
            .lock()
            .unwrap()
            .insert(self.id, Slot::Job(job));
    }
}

impl Drop for Reservation<'_> {
    fn drop(&mut self) {
        if self.held {
            let mut m = self.app.moving.lock().unwrap();
            if matches!(m.get(&self.id), Some(Slot::Reserved)) {
                m.remove(&self.id);
            }
        }
    }
}

/// What a move asks for.
pub struct Request {
    pub to_worker: Uuid,
    /// The folder on the new worker, which must be there.
    pub path: String,
    pub project: Option<String>,
    pub from_agent: bool,
    /// The chain of the turn of the agent's `hqc_move` call.
    pub turn: Option<Chain>,
    /// The folder on the owner's card for the agent's move, as the new worker named it then;
    /// `None` from the window, where the owner names the folder as the move starts.
    pub decided: Option<String>,
}

/// What [`check`] found: the move is possible, and where it lands.
pub struct Plan {
    pub from: WorkerRow,
    pub to: WorkerRow,
    /// The folder as the new worker names it.
    pub path: String,
    /// `in project <name>` or `in a new project <name>`.
    pub lands: String,
    /// The folder becomes a mirrored workspace of the owner's.
    pub mirrored: bool,
    pub project_label: String,
    pub size: TranscriptSize,
    pub runtime_session_id: String,
}

/// A worker that may take part in a move of a session of `owner`: the owner's, not revoked, on
/// line, and new enough to move a conversation.
fn worker_in(app: &AppState, owner: Uuid, w: Option<WorkerRow>) -> ApiResult<WorkerRow> {
    let w = w
        .filter(|w| w.owner_id == owner && w.revoked_at.is_none())
        .ok_or_else(|| moves::unavailable("no such worker of the owner's"))?;
    if !app.workers.is_online(w.id) {
        return Err(ApiError::Conflict(
            "worker_offline",
            format!("the worker {} is offline", w.name),
        ));
    }
    if w.capabilities["claude_code"]["transfers"] != true {
        return Err(moves::unavailable(&format!(
            "the worker {} cannot move a conversation to or from another machine; update it",
            w.name
        )));
    }
    Ok(w)
}

/// What refuses a move of session `s` to another worker before anything is asked of a worker:
/// the session is not one that can move, or has no conversation to take along.
fn movable_across(s: &SessionRow) -> ApiResult<String> {
    // Only a Claude Code transcript is carried; another runtime's conversation (a Codex
    // rollout in ~/.codex/sessions) stays on the old machine, even where it moves within one.
    if s.runtime != "claude_code" {
        return Err(moves::unavailable(
            "only a Claude Code session moves to another machine",
        ));
    }
    moves::may_move_across(s)?;
    if s.workspace_id.is_none() {
        return Err(moves::unavailable("the session has no folder to move from"));
    }
    if s.locked_by == "vscode" || s.held_by.is_some() {
        return Err(moves::unavailable(
            "the session is driven or open outside hqc (VS Code): close it there first",
        ));
    }
    s.runtime_session_id
        .clone()
        .filter(|r| !r.is_empty())
        .ok_or_else(|| {
            ApiError::Conflict(
                "no_conversation",
                "the session has no conversation yet: nothing to move".into(),
            )
        })
}

/// A worker's refusal of a frame of a move as the API's.
fn refusal(who: &str, e: &WireError) -> ApiError {
    use hqc_proto::frame::error_code as c;
    let code = match e.code.as_str() {
        c::STILL_RUNNING => "still_running",
        c::OUTBOX_BUSY => "outbox_busy",
        c::NOT_FOUND => "not_found",
        c::OUTSIDE_ROOTS => "outside_roots",
        c::HELD => "held",
        c::TOO_LARGE => "too_large",
        c::NO_SPACE => "no_space",
        c::TRANSFER_MISMATCH => "transfer_mismatch",
        c::COPY_EXISTS => {
            let mut extra = serde_json::Map::new();
            if let Some(p) = e.details.as_ref().and_then(|d| d.get("path")) {
                extra.insert("path".into(), p.clone());
            }
            return ApiError::ConflictWith("copy_exists", format!("{who}: {}", e.message), extra);
        }
        _ => "unavailable",
    };
    ApiError::Conflict(code, format!("{who}: {}", e.message))
}

/// `session.transcript_size` to `worker` for the conversation `runtime_session_id`.
async fn size_of(
    app: &AppState,
    worker: &WorkerRow,
    runtime_session_id: &str,
) -> ApiResult<TranscriptSize> {
    let offline = || {
        ApiError::Conflict(
            "worker_offline",
            format!("the worker {} is offline", worker.name),
        )
    };
    let conn = app.workers.get(worker.id).ok_or_else(offline)?;
    let Ok(_slot) = conn.fs_slots.try_acquire() else {
        return Err(ApiError::Limited(
            "worker_busy",
            "too many requests to this worker in flight, retry later".into(),
        ));
    };
    let runtime_session_id = runtime_session_id.to_string();
    match conn
        .request(
            |request_id| {
                HubFrame::SessionTranscriptSize(TranscriptSizeRequest {
                    request_id,
                    runtime_session_id,
                })
            },
            app.config.timing.move_answer_wait,
        )
        .await
    {
        Ok(ResultBody::TranscriptSize(r)) => Ok(r.transcript_size),
        Ok(other) => Err(anyhow::anyhow!("session.transcript_size answered with {other:?}").into()),
        Err(RequestError::Offline) => Err(offline()),
        Err(RequestError::Timeout) => Err(ApiError::WorkerTimeout),
        Err(RequestError::Worker(e)) => Err(refusal(&worker.name, &e)),
    }
}

/// `GET /api/sessions/{id}/move/size`: what a move would carry, `{transcript_bytes,
/// folder_bytes}`: the conversation file, which goes, and the folder next to it, which does not
/// and is deleted on the old worker.
pub async fn size(
    State(app): State<AppState>,
    user: CurrentUser,
    UrlPath(id): UrlPath<Uuid>,
) -> ApiResult<Json<Value>> {
    let s = api::session_for(&app, &user, id).await?;
    let runtime = movable_across(&s)?;
    let worker = worker_in(
        &app,
        s.owner_id,
        match s.worker_id {
            Some(w) => db::worker(&app.db, w).await?,
            None => None,
        },
    )?;
    let size = size_of(&app, &worker, &runtime).await?;
    if size.path.is_none() {
        return Err(ApiError::Conflict(
            "not_found",
            format!("{} has no copy of the conversation", worker.name),
        ));
    }
    Ok(Json(json!({
        "transcript_bytes": size.transcript_bytes,
        "folder_bytes": size.folder_bytes,
    })))
}

/// `DELETE /api/sessions/{id}/move`: the client has read why the move failed, and the session
/// shows none any more. A move under way is not cancelled: `409 moving`.
pub async fn clear(
    State(app): State<AppState>,
    user: CurrentUser,
    UrlPath(id): UrlPath<Uuid>,
) -> ApiResult<StatusCode> {
    api::session_for(&app, &user, id).await?;
    {
        let mut m = app.moving.lock().unwrap();
        match m.get(&id) {
            Some(Slot::Reserved) => return Err(moving()),
            Some(Slot::Job(j)) if j.state().step != MoveStep::Failed => return Err(moving()),
            Some(Slot::Job(_)) => {
                m.remove(&id);
            }
            None => {}
        }
    }
    app.session_changed(id);
    Ok(StatusCode::NO_CONTENT)
}

/// Whether moving session `s` to worker `to`, into folder `path` and `project`, would work, the
/// checks that change nothing: both workers on line and able, the conversation file on the old
/// one, still and small enough, no copy on the new one and room for it, the folder there, no
/// session of this conversation on either worker, the provider the session runs on runnable
/// there.
/// Checked again when a move begins ([`begin`]).
pub async fn check(
    app: &AppState,
    s: &SessionRow,
    to: Uuid,
    path: &str,
    project: Option<&str>,
) -> ApiResult<Plan> {
    let runtime = movable_across(s)?;
    if moves::unshowable(path) {
        return Err(ApiError::BadRequest(
            "path must not contain control characters or bidirectional controls".into(),
        ));
    }
    let from = worker_in(
        app,
        s.owner_id,
        match s.worker_id {
            Some(w) => db::worker(&app.db, w).await?,
            None => None,
        },
    )?;
    let to = worker_in(app, s.owner_id, db::worker(&app.db, to).await?)?;
    if from.id == to.id {
        return Err(ApiError::BadRequest(
            "the session is on that worker already".into(),
        ));
    }
    // A worker from before SPEC 0.370 would start the agent on its own endpoint after the old
    // copy is gone.
    if let Some(p) = s.provider_id {
        crate::providers::check(app, s.owner_id, &to, p).await?;
    }
    let (a, b) = tokio::join!(size_of(app, &from, &runtime), size_of(app, &to, &runtime));
    let (a, b) = (a?, b?);
    if a.path.is_none() {
        return Err(ApiError::Conflict(
            "not_found",
            format!("{} has no copy of the conversation", from.name),
        ));
    }
    if a.held {
        return Err(ApiError::Conflict(
            "held",
            format!(
                "the conversation is open in a Claude Code process outside hqc on {}",
                from.name
            ),
        ));
    }
    if a.transcript_bytes > MAX_TRANSFER_BYTES {
        return Err(ApiError::Conflict(
            "too_large",
            format!(
                "the conversation file is {} bytes, more than the {MAX_TRANSFER_BYTES} a move carries",
                a.transcript_bytes
            ),
        ));
    }
    if let Some(p) = &b.path {
        let mut extra = serde_json::Map::new();
        extra.insert("path".into(), json!(p));
        return Err(ApiError::ConflictWith(
            "copy_exists",
            format!(
                "a copy of this conversation is already at {p} on {}: delete it, or take it for the \
                 conversation's own and move nothing",
                to.name
            ),
            extra,
        ));
    }
    if b.free_bytes < a.transcript_bytes {
        return Err(ApiError::Conflict(
            "no_space",
            format!(
                "{} has {} bytes free for the {} bytes of the conversation",
                to.name, b.free_bytes, a.transcript_bytes
            ),
        ));
    }
    if let Some(other) = db::session_by_runtime(&app.db, to.id, &runtime).await? {
        return Err(exists(app, &to, &other).await?);
    }
    if let Some(other) = db::other_session_by_runtime(&app.db, from.id, &runtime, s.id).await? {
        return Err(exists(app, &from, &other).await?);
    }
    let st = api::fs_stat(app, to.id, path, false).await?;
    let canonical = match api::folder(path, &st) {
        Err(ApiError::Invalid("path_not_found", _)) => {
            return Err(ApiError::Invalid(
                "path_not_found",
                format!("the folder does not exist on {}", to.name),
            ))
        }
        other => other?,
    };
    if moves::unshowable(&canonical) {
        return Err(ApiError::BadRequest(
            "the folder's canonical path contains control characters or bidirectional controls"
                .into(),
        ));
    }
    let (lands, mirrored) = moves::refused_on(app, to.id, s, &canonical, project).await?;
    let project_label = match lands.strip_prefix("in project ") {
        Some(name) => name.to_string(),
        None => moves::folder_name(&canonical),
    };
    Ok(Plan {
        from,
        to,
        path: canonical,
        lands,
        mirrored,
        project_label,
        size: a,
        runtime_session_id: runtime,
    })
}

/// `409 exists`: `other`, a session of this conversation, runs on `worker`.
async fn exists(app: &AppState, worker: &WorkerRow, other: &SessionRow) -> ApiResult<ApiError> {
    let address = crate::peers::address(app, other).await?;
    Ok(ApiError::Conflict(
        "exists",
        format!(
            "this conversation already runs as the session {address} on {}",
            worker.name
        ),
    ))
}

/// Starts the move of `s` to another worker: the checks of [`check`] once more, then the pause
/// that holds its input, and the steps, which go on by themselves. The place of the session in
/// [`AppState::moving`] is taken first: two requests at once make one move.
pub async fn begin(app: &AppState, s: &SessionRow, r: Request) -> ApiResult<Arc<MoveJob>> {
    let reserved = Reservation::new(app, s.id)?;
    // The row as it is now.
    let s = db::session(&app.db, s.id)
        .await?
        .ok_or_else(|| moves::unavailable("the session was deleted"))?;
    let plan = check(app, &s, r.to_worker, &r.path, r.project.as_deref()).await?;
    // The folder may have been swapped for a symlink since the owner allowed the agent's move.
    if let Some(d) = r
        .decided
        .as_deref()
        .filter(|d| std::path::Path::new(d) != std::path::Path::new(&plan.path))
    {
        return Err(ApiError::BadRequest(format!(
            "{d} is {} now, not the folder the move was decided on; nothing moved: \
             call again with the canonical path",
            plan.path
        )));
    }
    let from_conn = app.workers.get(plan.from.id).map(|c| c.conn_id);
    let to_conn = app.workers.get(plan.to.id).map(|c| c.conn_id);
    let (Some(from_conn), Some(to_conn)) = (from_conn, to_conn) else {
        return Err(ApiError::Conflict(
            "worker_offline",
            "a worker of the move went offline".into(),
        ));
    };
    let old_path = match s.workspace_id {
        Some(w) => db::workspace(&app.db, w).await?.map(|w| w.path),
        None => None,
    }
    .unwrap_or_default();
    // Paused now, unless it was: its input waits on the hub from here. The turn that runs is
    // cut by the move of the window, not by the move of the agent, whose turn ends itself.
    // Whether a turn runs is read with the pause: the checks above take as long as the workers
    // answer, and a turn that opened meanwhile is stopped like any other. Under the row's lock,
    // which a resume takes before it looks at `moving` (`pause::resume`): a resume either has
    // ended before this reads the row, or sees this move and is refused, so none clears this
    // pause, nor the one the session had.
    let mut tx = app.db.begin().await?;
    let (was_paused, turn_open): (bool, bool) = sqlx::query_as(
        "SELECT paused_at IS NOT NULL, turn_open FROM sessions WHERE id = $1 FOR UPDATE",
    )
    .bind(s.id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| moves::unavailable("the session was deleted"))?;
    let cut_turn = if was_paused {
        false
    } else {
        sqlx::query_scalar(
            "UPDATE sessions SET paused_at = now(), pause_cut_turn = (turn_open AND NOT $2),
                 updated_at = now()
             WHERE id = $1 RETURNING pause_cut_turn",
        )
        .bind(s.id)
        .bind(r.from_agent)
        .fetch_one(&mut *tx)
        .await?
    };
    tx.commit().await?;
    let transfer_id = Uuid::now_v7();
    let job = Arc::new(MoveJob {
        session_id: s.id,
        from_worker: plan.from.id,
        from_name: plan.from.name.clone(),
        from_conn,
        to_worker: plan.to.id,
        to_name: plan.to.name.clone(),
        to_conn,
        transfer_id,
        path: plan.path.clone(),
        project: r.project,
        project_label: plan.project_label.clone(),
        old_copy: plan.size.path.clone().unwrap_or_default(),
        old_path,
        runtime_session_id: plan.runtime_session_id.clone(),
        from_agent: r.from_agent,
        was_paused,
        cut_turn,
        background: s.subagents > 0 || s.background_tasks > 0,
        turn: r.turn,
        turn_ended: Notify::new(),
        started: Notify::new(),
        st: Mutex::new(JobState {
            step: MoveStep::Waiting,
            bytes_total: plan.size.transcript_bytes.saturating_mul(2),
            up: HashMap::new(),
            down: HashMap::new(),
            error: None,
            failed_at: None,
            active: Instant::now(),
            told: Instant::now(),
            takes_parts: false,
            serves_parts: false,
            file_bytes: None,
            abort: None,
            start: None,
        }),
    });
    reserved.job(job.clone());
    tracing::info!(session_id = %s.id, transfer_id = %transfer_id, from = %plan.from.name, to = %plan.to.name, path = %plan.path, agent = r.from_agent, "move to another worker begins");
    app.session_changed(s.id);
    tokio::spawn(run(app.clone(), job.clone(), turn_open));
    Ok(job)
}

// ---------------------------------------------------------------- the steps

/// How far a move had got when it failed, for its cleanup.
#[derive(Default)]
struct Progress {
    /// `session.import` went to the new worker.
    import_sent: bool,
    /// Where the new worker put the file.
    imported: Option<String>,
}

/// Why a step failed.
struct Fail {
    at: MoveStep,
    why: String,
}

fn fail_at(at: MoveStep) -> impl Fn(String) -> Fail {
    move |why| Fail { at, why }
}

async fn run(app: AppState, job: Arc<MoveJob>, turn_open: bool) {
    let mut progress = Progress::default();
    match steps(&app, &job, turn_open, &mut progress).await {
        Ok(()) => {}
        Err(f) => failed(&app, &job, &progress, f).await,
    }
}

async fn steps(
    app: &AppState,
    job: &Arc<MoveJob>,
    turn_open: bool,
    progress: &mut Progress,
) -> Result<(), Fail> {
    stop_agent(app, job, turn_open)
        .await
        .map_err(fail_at(MoveStep::Waiting))?;
    job.set_step(app, MoveStep::Copying);
    let exported = export(app, job).await.map_err(fail_at(MoveStep::Copying))?;
    let imported = import(app, job, &exported, progress)
        .await
        .map_err(fail_at(MoveStep::Copying))?;
    remove_parts(app, job.transfer_id).await;
    progress.imported = Some(imported.clone());
    let switched = switch(app, job, &exported)
        .await
        .map_err(fail_at(MoveStep::Copying))?;
    // The session is on the new worker: nothing from here fails the move before its start.
    after_switch(app, job, switched).await;
    Ok(())
}

/// Whether the worker is still on the connection the move began with.
fn connected(app: &AppState, worker: Uuid, conn: Uuid) -> bool {
    app.workers.get(worker).is_some_and(|c| c.conn_id == conn)
}

/// Waits for `fut`, an answer of a worker, and looks every [`TICK`] whether the move is to go on:
/// not aborted, the worker still connected, and, with `stall`, something has moved lately.
async fn watched<T>(
    app: &AppState,
    job: &MoveJob,
    worker: (&str, Uuid, Uuid),
    stall: bool,
    fut: impl std::future::Future<Output = T>,
) -> Result<T, String> {
    tokio::pin!(fut);
    loop {
        tokio::select! {
            r = &mut fut => return Ok(r),
            _ = tokio::time::sleep(TICK) => {
                if let Some(why) = job.aborted() {
                    return Err(why);
                }
                if !connected(app, worker.1, worker.2) {
                    return Err(format!("{} disconnected", worker.0));
                }
                if stall && job.idle() > app.config.timing.move_stall {
                    return Err(format!(
                        "nothing came from {} for {} s",
                        worker.0,
                        app.config.timing.move_stall.as_secs()
                    ));
                }
            }
        }
    }
}

/// Step 1: the agent on the old worker is gone. A turn the owner's window cuts is stopped now;
/// the turn of an agent that asked for the move is waited for. Then `session.kill`, answered.
async fn stop_agent(app: &AppState, job: &Arc<MoveJob>, turn_open: bool) -> Result<(), String> {
    let from = (job.from_name.as_str(), job.from_worker, job.from_conn);
    if turn_open && !job.from_agent {
        let s = db::session(&app.db, job.session_id)
            .await
            .map_err(|e| e.to_string())?
            .ok_or("the session was deleted")?;
        api::stop_session(app, &s, false)
            .await
            .map_err(|e| e.to_string())?;
    }
    // The end of the turn, which the places that close a turn tell ([`turn_ended`]); looked at
    // every tick too.
    loop {
        let s = db::session(&app.db, job.session_id)
            .await
            .map_err(|e| e.to_string())?
            .ok_or("the session was deleted")?;
        if !s.turn_open {
            break;
        }
        watched(app, job, from, false, async {
            let _ = tokio::time::timeout(TICK, job.turn_ended.notified()).await;
        })
        .await?;
    }
    let conn = app
        .workers
        .get(job.from_worker)
        .filter(|c| c.conn_id == job.from_conn)
        .ok_or_else(|| format!("{} disconnected", job.from_name))?;
    let done = Arc::new(Notify::new());
    {
        // Under the lock, as a restart sends its kill: the connection's view of the session goes
        // back to "not started" with it, so no input goes to the agent before it is gone.
        let mut st = conn.st.lock().await;
        let id = conn.send(HubFrame::SessionKill {
            session_id: job.session_id,
            forget: false,
        });
        st.replies.insert(id, Reply::Kill { done: done.clone() });
        if let Some(sc) = st.sessions.get_mut(&job.session_id) {
            sc.start = StartState::NotStarted;
            sc.inflight.clear();
        }
    }
    tracing::info!(session_id = %job.session_id, transfer_id = %job.transfer_id, "move: the agent on {} is killed", job.from_name);
    job.touch();
    let started = Instant::now();
    loop {
        let answered = watched(app, job, from, false, async {
            tokio::time::timeout(TICK, done.notified()).await.is_ok()
        })
        .await?;
        if answered {
            return Ok(());
        }
        if started.elapsed() > app.config.timing.move_stall {
            return Err(format!(
                "{} did not answer the kill of the agent",
                job.from_name
            ));
        }
    }
}

/// The error a worker's `error` becomes in the line of the feed.
fn worker_says(who: &str, e: &WireError) -> String {
    format!("{who}: {}", e.message)
}

/// The hub's directory of the parts of move `transfer_id`.
fn parts_dir(app: &AppState, transfer_id: Uuid) -> PathBuf {
    app.config
        .artifacts
        .dir
        .join("transfers")
        .join(transfer_id.to_string())
}

async fn remove_parts(app: &AppState, transfer_id: Uuid) {
    let dir = parts_dir(app, transfer_id);
    if let Err(e) = tokio::fs::remove_dir_all(&dir).await {
        if e.kind() != std::io::ErrorKind::NotFound {
            tracing::warn!(%transfer_id, path = %dir.display(), error = %e, "the parts of a move not removed");
        }
    }
}

/// On start: what the moves of the process before were carrying is not wanted any more.
pub async fn clean_on_start(app: &AppState) {
    let dir = app.config.artifacts.dir.join("transfers");
    if let Err(e) = tokio::fs::remove_dir_all(&dir).await {
        if e.kind() != std::io::ErrorKind::NotFound {
            tracing::warn!(path = %dir.display(), error = %e, "the parts of earlier moves not removed");
        }
    }
}

/// Step 2: the old worker puts the file up, part by part ([`put_part`]), and answers when every
/// part is up. What the hub holds is then checked against what the worker says it put.
async fn export(app: &AppState, job: &Arc<MoveJob>) -> Result<Exported, String> {
    let conn = app
        .workers
        .get(job.from_worker)
        .filter(|c| c.conn_id == job.from_conn)
        .ok_or_else(|| format!("{} disconnected", job.from_name))?;
    job.touch();
    job.state().takes_parts = true;
    tracing::info!(session_id = %job.session_id, transfer_id = %job.transfer_id, "move: {} puts the file up", job.from_name);
    let (session_id, transfer_id, runtime) = (
        job.session_id,
        job.transfer_id,
        job.runtime_session_id.clone(),
    );
    let answer = conn.request(
        |request_id| {
            HubFrame::SessionExport(TranscriptExport {
                session_id,
                request_id,
                transfer_id,
                runtime_session_id: runtime,
                part_bytes: TRANSFER_PART_BYTES,
            })
        },
        Duration::from_secs(7 * 86_400),
    );
    let from = (job.from_name.as_str(), job.from_worker, job.from_conn);
    let answer = watched(app, job, from, true, answer).await;
    job.state().takes_parts = false;
    let exported = match answer? {
        Ok(ResultBody::Exported(r)) => r.exported,
        Ok(other) => return Err(format!("session.export answered with {other:?}")),
        Err(RequestError::Worker(e)) => return Err(worker_says(&job.from_name, &e)),
        Err(RequestError::Offline) => return Err(format!("{} disconnected", job.from_name)),
        Err(RequestError::Timeout) => return Err(format!("{} did not answer", job.from_name)),
    };
    if exported.bytes > MAX_TRANSFER_BYTES {
        return Err(format!(
            "the conversation file is {} bytes, more than the {MAX_TRANSFER_BYTES} a move carries",
            exported.bytes
        ));
    }
    // Every part, whole.
    let dir = parts_dir(app, job.transfer_id);
    let parts = transfer_parts(exported.bytes, TRANSFER_PART_BYTES);
    let mut held = 0;
    for n in 0..parts {
        let len = tokio::fs::metadata(dir.join(n.to_string()))
            .await
            .map(|m| m.len())
            .map_err(|_| format!("the hub holds no part {n} of the file"))?;
        held += len;
    }
    if held != exported.bytes {
        return Err(format!(
            "the hub holds {held} bytes of the file, {} said the worker",
            exported.bytes
        ));
    }
    job.state().bytes_total = exported.bytes.saturating_mul(2);
    Ok(exported)
}

/// Step 3: the new worker takes the file down ([`get_part`]), checks it and puts it down for the
/// folder; the path it answers with is where it lies.
async fn import(
    app: &AppState,
    job: &Arc<MoveJob>,
    exported: &Exported,
    progress: &mut Progress,
) -> Result<String, String> {
    let conn = app
        .workers
        .get(job.to_worker)
        .filter(|c| c.conn_id == job.to_conn)
        .ok_or_else(|| format!("{} disconnected", job.to_name))?;
    job.touch();
    job.state().serves_parts = true;
    tracing::info!(session_id = %job.session_id, transfer_id = %job.transfer_id, "move: {} takes the file down", job.to_name);
    let (session_id, transfer_id, runtime, path, e) = (
        job.session_id,
        job.transfer_id,
        job.runtime_session_id.clone(),
        job.path.clone(),
        exported.clone(),
    );
    progress.import_sent = true;
    let answer = conn.request(
        |request_id| {
            HubFrame::SessionImport(TranscriptImport {
                session_id,
                request_id,
                transfer_id,
                runtime_session_id: runtime,
                workspace_path: path,
                bytes: e.bytes,
                sha256: e.sha256,
                part_bytes: TRANSFER_PART_BYTES,
                title: e.title,
                custom_title: e.custom_title,
                last_prompt: e.last_prompt,
            })
        },
        Duration::from_secs(7 * 86_400),
    );
    let to = (job.to_name.as_str(), job.to_worker, job.to_conn);
    let answer = watched(app, job, to, true, answer).await;
    job.state().serves_parts = false;
    match answer? {
        Ok(ResultBody::Imported(r)) => Ok(r.imported.path),
        Ok(other) => Err(format!("session.import answered with {other:?}")),
        Err(RequestError::Worker(e)) => Err(worker_says(&job.to_name, &e)),
        Err(RequestError::Offline) => Err(format!("{} disconnected", job.to_name)),
        Err(RequestError::Timeout) => Err(format!("{} did not answer", job.to_name)),
    }
}

/// The text of the note that tells the agent it was moved.
fn note_text(
    job: &MoveJob,
    project: &str,
    address: &str,
    exported: &Exported,
    wake: bool,
) -> String {
    let mut t = format!(
        "[hqc] This session was moved from the machine {} to the machine {}; you now work in {} \
         there, project {project}; your address is now {address}. Only this conversation came \
         along: files and paths named above that are outside {} — your old folder {}, /tmp, \
         saved tool outputs, subagent transcripts — are not on this machine, and {} may not be \
         in the state you last saw: check it (for example `git status`) before you go on.",
        job.from_name, job.to_name, job.path, job.path, job.old_path, job.path,
    );
    if job.background {
        t.push_str(
            " Your background commands and subagents were stopped by the move; they are not \
             running here.",
        );
    }
    if exported.task_list {
        t.push_str(&format!(
            " Your task list stayed on the machine {}; it is not here.",
            job.from_name
        ));
    }
    t.push_str(
        " If this conversation set scheduled tasks, they came along and run here now: check that \
         their commands fit this machine.",
    );
    if wake {
        t.push_str(
            " If the move cut a step of your work (it shows as a tool use the user rejected or \
             interrupted), that was the move, not the user: go on with the task from where it \
             stopped. Continue the task.",
        );
    }
    t
}

/// An event of the transaction of [`switch`], and what [`events::after_store`] needs of it later.
struct Written {
    row: db::EventRow,
    kind: EventKind,
}

fn new_event(
    session_id: Uuid,
    author: Value,
    kind: &str,
    payload: Value,
    chain: Option<Value>,
    delivery: Option<&str>,
    event_id: Option<Uuid>,
) -> NewEvent {
    let mut payload = payload;
    hqc_proto::replace_nul_json(&mut payload);
    NewEvent {
        event_id: event_id.unwrap_or_else(db::new_id),
        session_id,
        ts: Utc::now(),
        author,
        kind: kind.to_string(),
        payload,
        chain,
        client_op_id: None,
        delivery: delivery.map(str::to_string),
        delivered_at: None,
    }
}

async fn write(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    e: NewEvent,
) -> Result<Written, String> {
    let kind: EventKind = serde_json::from_value(json!({"type": e.kind, "payload": e.payload}))
        .map_err(|e| e.to_string())?;
    match db::insert_event_in(tx, &e)
        .await
        .map_err(|e| e.to_string())?
    {
        db::InsertedIn::New(row) => Ok(Written { row: *row, kind }),
        db::InsertedIn::Duplicate => Err("an event of the move is stored already".into()),
        db::InsertedIn::UnknownSession => Err("the session was deleted".into()),
    }
}

/// What [`switch`] leaves to the steps after it.
struct Switched {
    /// The worker the session left.
    from: Uuid,
    /// No agent starts on the new worker, and the move ends with the drop of the old copy: the
    /// session was paused before the move, or is archived.
    idle: bool,
}

/// Step 4: the session is the new worker's, in one transaction, with the folder and the project
/// there when they are new, the line in its feed and the note to its agent. Nothing after the
/// commit fails the move: from there the new worker holds the only working copy.
async fn switch(
    app: &AppState,
    job: &Arc<MoveJob>,
    exported: &Exported,
) -> Result<Switched, String> {
    let s = db::session(&app.db, job.session_id)
        .await
        .map_err(|e| e.to_string())?
        .ok_or("the session was deleted")?;
    let opened = |s: &SessionRow| s.locked_by == "vscode" || s.held_by.is_some();
    let in_vscode = format!(
        "the conversation was opened in VS Code on {}",
        job.from_name
    );
    if opened(&s) {
        return Err(in_vscode);
    }
    // The agent is gone: what it still had open is over, and would start it again over there.
    for p in db::open_requests_of_session(&app.db, s.id)
        .await
        .map_err(|e| e.to_string())?
    {
        if matches!(p.kind.as_str(), "approval" | "clarify") {
            crate::requests::cancel_without_frame(app, &p, hqc_proto::event::CancelReason::Stopped)
                .await
                .map_err(|e| e.to_string())?;
        }
    }
    let wake = job.from_agent || job.cut_turn || job.background;
    let mut tx = app.db.begin().await.map_err(|e| e.to_string())?;
    let s = db::lock_session_in(&mut tx, job.session_id)
        .await
        .map_err(|e| e.to_string())?
        .ok_or("the session was deleted")?;
    if opened(&s) {
        return Err(in_vscode);
    }
    // The hub does not start an archived session's agent.
    let idle = job.was_paused || s.archived;
    let (ws, project) = moves::folder_on(
        app,
        &mut tx,
        job.to_worker,
        &s,
        &job.path,
        job.project.as_deref(),
    )
    .await
    .map_err(|e| e.to_string())?;
    let from_project = db::project(&mut *tx, s.project_id)
        .await
        .map_err(|e| e.to_string())?
        .map_or_else(|| "?".to_string(), |p| p.name);
    let slug = db::move_session_in(&mut tx, &s, project.id, ws.id, ".")
        .await
        .map_err(|e| e.to_string())?;
    db::switch_worker_in(&mut tx, s.id, job.to_worker, !job.was_paused)
        .await
        .map_err(|e| e.to_string())?;
    db::drop_session_undelivered_results_in(&mut tx, s.id)
        .await
        .map_err(|e| e.to_string())?;
    let system = json!({"kind": "system"});
    let mut written = vec![
        write(
            &mut tx,
            new_event(
                s.id,
                system.clone(),
                "system",
                json!({
                    "text": format!(
                        "The session moved from {}:{} to {}:{}, project {}",
                        job.from_name, job.old_path, job.to_name, ws.path, project.name
                    ),
                    "code": moves::MOVED,
                    "from_project": from_project,
                }),
                None,
                None,
                None,
            ),
        )
        .await?,
    ];
    if exported.task_list {
        // The list is on the old worker: the line over the input goes.
        written.push(
            write(
                &mut tx,
                new_event(
                    s.id,
                    system,
                    "tasks",
                    json!({"items": []}),
                    None,
                    None,
                    None,
                ),
            )
            .await?,
        );
    }
    let address = format!("{}/{slug}", project.slug);
    let chain = if job.from_agent {
        // The chain of the agent's call, continued as for a message it sends from that turn.
        let c = crate::peers::moved_on(job.turn.clone(), false);
        Some(serde_json::to_value(c).map_err(|e| e.to_string())?)
    } else {
        None
    };
    written.push(
        write(
            &mut tx,
            new_event(
                s.id,
                events::user_author(s.owner_id),
                "user.message",
                json!({
                    "text": note_text(job, &project.name, &address, exported, wake),
                    "artifact_ids": [],
                    "moved": {"wake": wake},
                }),
                chain,
                Some("pending"),
                Some(once_id(NOTE, s.id, &job.transfer_id.to_string())),
            ),
        )
        .await?,
    );
    // The row as the switch leaves it, read before the commit: what is read after it can fail.
    let moved = db::lock_session_in(&mut tx, s.id)
        .await
        .map_err(|e| e.to_string())?
        .ok_or("the session was deleted")?;
    tx.commit().await.map_err(|e| e.to_string())?;
    for w in &written {
        if let Err(e) = events::after_store(app, &moved, &w.row, &w.kind, Source::Hub).await {
            tracing::error!(session_id = %s.id, error = %e, "an event of a move not announced");
        }
    }
    tracing::info!(session_id = %s.id, transfer_id = %job.transfer_id, project_id = %project.id, workspace_id = %ws.id, "move: the session is {}'s", job.to_name);
    // What the hub kept of the old agent.
    app.drop_live_agents(s.id);
    app.drop_foreground_calls(s.id);
    app.drop_background_quiet(s.id);
    app.drop_activity(s.id);
    app.end_live_text(s.id);
    app.token_rate_changed(s.id, 0);
    app.set_agent_cwd(s.id, None);
    app.set_agent_options(s.id, vec![]);
    if let Some(conn) = app.workers.get(job.from_worker) {
        conn.st.lock().await.sessions.remove(&s.id);
    }
    if let Some(conn) = app.workers.get(job.to_worker) {
        conn.st.lock().await.sessions.entry(s.id).or_default().start = StartState::NotStarted;
        if ws.mirror_enabled {
            if let Err(e) = crate::mirror::enable(app, &conn, &ws).await {
                tracing::warn!(session_id = %s.id, error = %e, "the folder of a moved session not mirrored");
            }
        }
        if let Err(e) = crate::rules::send_to(app, &conn, &ws).await {
            tracing::warn!(session_id = %s.id, error = %e, "no workspace.rules for the folder of a moved session");
        }
    }
    crate::approver::related_changed(app, s.id).await;
    app.requests_changed(s.owner_id);
    if let Err(e) = crate::cards::session_moved(app, &moved, job.from_worker).await {
        tracing::error!(session_id = %s.id, error = %e, "the live cards of a moved session not ended");
    }
    job.set_step(app, MoveStep::Starting);
    // Also when idle: a delivery that came since the commit left its input to this one.
    crate::delivery::kick(app, s.id, !idle).await;
    Ok(Switched {
        from: job.from_worker,
        idle,
    })
}

/// Steps 5 and 6: the old copy is dropped, and the move ends with the answer of the new worker to
/// the start of the agent.
async fn after_switch(app: &AppState, job: &Arc<MoveJob>, switched: Switched) {
    drop_old_copy(app, job, switched.from).await;
    if switched.idle {
        finish(app, job);
        return;
    }
    let wait = app.config.timing.move_start_wait;
    let answer = tokio::time::timeout(wait, async {
        loop {
            if let Some(r) = job.state().start.clone() {
                return r;
            }
            job.started.notified().await;
        }
    })
    .await;
    match answer {
        Ok(Ok(())) => finish(app, job),
        Ok(Err(why)) => {
            tracing::warn!(session_id = %job.session_id, "move: the agent did not start: {why}")
        }
        Err(_) => {
            let why = format!("{} did not answer the start of the agent", job.to_name);
            fail_start(app, job, why);
        }
    }
}

fn finish(app: &AppState, job: &Arc<MoveJob>) {
    {
        let mut m = app.moving.lock().unwrap();
        if matches!(m.get(&job.session_id), Some(Slot::Job(j)) if Arc::ptr_eq(j, job)) {
            m.remove(&job.session_id);
        }
    }
    tracing::info!(session_id = %job.session_id, transfer_id = %job.transfer_id, "move: done");
    app.session_changed(job.session_id);
}

/// The agent did not start on the new worker: the session stays there, the move shows why.
fn fail_start(app: &AppState, job: &Arc<MoveJob>, why: String) {
    {
        let mut st = job.state();
        if st.step != MoveStep::Starting {
            return;
        }
        st.step = MoveStep::Failed;
        st.failed_at = Some(MoveStep::Starting);
        st.error = Some(why);
    }
    app.session_changed(job.session_id);
}

/// The worker `worker` answered `session.start` of session `session_id`: the move that waits for
/// it is done.
pub fn started(app: &AppState, worker: Uuid, session_id: Uuid) {
    let job = match app.moving.lock().unwrap().get(&session_id) {
        Some(Slot::Job(j)) if j.to_worker == worker && j.state().step == MoveStep::Starting => {
            j.clone()
        }
        _ => return,
    };
    job.state().start = Some(Ok(()));
    job.started.notify_one();
}

/// The start of the agent of session `session_id` failed for good (`reason`, the line
/// `agent_start_failed`): a move waiting for it fails with it.
pub fn start_failed(app: &AppState, session_id: Uuid, reason: &str) {
    let job = match app.moving.lock().unwrap().get(&session_id) {
        Some(Slot::Job(j)) if j.state().step == MoveStep::Starting => j.clone(),
        _ => return,
    };
    let why = format!(
        "the agent did not start on {}: {reason}; fix it and press Retry",
        job.to_name
    );
    fail_start(app, &job, why.clone());
    job.state().start = Some(Err(why));
    job.started.notify_one();
}

/// Step 5: the old worker deletes what it handed out. Not done, the feed says where the copy is.
async fn drop_old_copy(app: &AppState, job: &Arc<MoveJob>, from: Uuid) {
    let answer = match app.workers.get(from) {
        None => Err(format!("{} is offline", job.from_name)),
        Some(conn) => {
            let (transfer_id, runtime) = (job.transfer_id, job.runtime_session_id.clone());
            match conn
                .request(
                    |request_id| {
                        HubFrame::SessionDropTranscript(TranscriptDrop {
                            request_id,
                            transfer_id,
                            runtime_session_id: runtime,
                        })
                    },
                    app.config.timing.move_answer_wait,
                )
                .await
            {
                Ok(ResultBody::Dropped(_)) => Ok(()),
                Ok(other) => Err(format!("session.drop_transcript answered with {other:?}")),
                Err(RequestError::Worker(e)) => Err(worker_says(&job.from_name, &e)),
                Err(RequestError::Offline) => Err(format!("{} went offline", job.from_name)),
                Err(RequestError::Timeout) => Err(format!("{} did not answer", job.from_name)),
            }
        }
    };
    match answer {
        Ok(()) => {
            tracing::info!(session_id = %job.session_id, transfer_id = %job.transfer_id, "move: the old copy on {} is deleted", job.from_name);
        }
        Err(why) => {
            tracing::warn!(session_id = %job.session_id, transfer_id = %job.transfer_id, "move: the old copy not deleted: {why}");
            not_dropped(app, job, &job.from_name, &job.old_copy, &why).await;
        }
    }
}

/// The line that says where a copy of the conversation is left, and why.
async fn not_dropped(app: &AppState, job: &MoveJob, worker: &str, path: &str, why: &str) {
    let Ok(Some(s)) = db::session(&app.db, job.session_id).await else {
        return;
    };
    let text = format!("The conversation's old copy on {worker} was not removed ({path}): {why}");
    if let Err(e) = events::system(app, &s, NOT_DROPPED, &text).await {
        tracing::error!(session_id = %job.session_id, error = %e, "a line of a move not stored");
    }
}

/// A move that did not get through before the switch: the session stays on the old worker,
/// paused, with the line that says why; the new worker deletes what it put down.
async fn failed(app: &AppState, job: &Arc<MoveJob>, progress: &Progress, f: Fail) {
    tracing::warn!(session_id = %job.session_id, transfer_id = %job.transfer_id, at = ?f.at, "move failed: {}", f.why);
    {
        let mut st = job.state();
        st.takes_parts = false;
        st.serves_parts = false;
    }
    remove_parts(app, job.transfer_id).await;
    if progress.import_sent {
        let answer = match app.workers.get(job.to_worker) {
            None => Err(format!("{} is offline", job.to_name)),
            Some(conn) => {
                let (transfer_id, runtime) = (job.transfer_id, job.runtime_session_id.clone());
                match conn
                    .request(
                        |request_id| {
                            HubFrame::SessionDropTranscript(TranscriptDrop {
                                request_id,
                                transfer_id,
                                runtime_session_id: runtime,
                            })
                        },
                        app.config.timing.move_answer_wait,
                    )
                    .await
                {
                    Ok(_) => Ok(()),
                    Err(RequestError::Worker(e)) => Err(worker_says(&job.to_name, &e)),
                    Err(RequestError::Offline) => Err(format!("{} went offline", job.to_name)),
                    Err(RequestError::Timeout) => Err(format!("{} did not answer", job.to_name)),
                }
            }
        };
        // Where it put the file is known only from its answer to the import.
        if let (Err(why), Some(path)) = (answer, &progress.imported) {
            not_dropped(app, job, &job.to_name, path, &why).await;
        }
    }
    if let Ok(Some(s)) = db::session(&app.db, job.session_id).await {
        let text = format!(
            "The session did not move to {} ({}): {}",
            job.to_name, job.path, f.why
        );
        if let Err(e) = events::system(app, &s, NOT_MOVED, &text).await {
            tracing::error!(session_id = %job.session_id, error = %e, "a line of a move not stored");
        }
        // The agent that waited for the move, or whose turn it cut, is told where it is: it reads
        // this with the note of the resume, and the resume wakes it.
        if job.from_agent || job.cut_turn {
            let text = format!(
                "[hqc] The move to {} failed: {}; you are still on {} in {}.",
                job.to_name, f.why, job.from_name, job.old_path
            );
            if let Err(e) = events::store_hub_event(
                app,
                &s,
                events::user_author(s.owner_id),
                "user.message",
                json!({"text": text, "artifact_ids": [], "moved": {"wake": false}}),
                None,
                Some("pending"),
            )
            .await
            {
                tracing::error!(session_id = %job.session_id, error = %e, "the note of a failed move not stored");
            }
        }
    }
    // Shown as failed once its lines are in the feed, and the session is held until then.
    {
        let mut st = job.state();
        st.step = MoveStep::Failed;
        st.failed_at = Some(f.at);
        st.error = Some(f.why);
    }
    app.session_changed(job.session_id);
}

/// A turn of session `session_id` ended (any of the places that close one): a move that waits
/// for it goes on.
pub fn turn_ended(app: &AppState, session_id: Uuid) {
    if let Some(Slot::Job(j)) = app.moving.lock().unwrap().get(&session_id) {
        j.turn_ended.notify_one();
    }
}

// ---------------------------------------------------------------- the parts

/// The job of move `transfer_id`, whatever its step; the caller checks the worker.
fn job_of(app: &AppState, transfer_id: Uuid) -> Option<Arc<MoveJob>> {
    app.moving.lock().unwrap().values().find_map(|s| match s {
        Slot::Job(j) if j.transfer_id == transfer_id => Some(j.clone()),
        _ => None,
    })
}

/// How long part `n` of a file of `total` bytes is.
fn part_len(total: u64, n: u64) -> Option<u64> {
    let off = n.checked_mul(TRANSFER_PART_BYTES)?;
    (n < transfer_parts(total, TRANSFER_PART_BYTES))
        .then(|| total.saturating_sub(off).min(TRANSFER_PART_BYTES))
}

/// The file a part is written to, removed when dropped unless it was renamed into place.
struct PartFile {
    path: PathBuf,
    kept: bool,
}

impl Drop for PartFile {
    fn drop(&mut self) {
        if !self.kept {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// `PUT /worker/transfers/{transfer_id}/parts/{n}`: the old worker of the move puts up part `n`
/// of the file, as the body, with its `Content-Length` and the size of the whole file in
/// `x-hqc-bytes`. `404` unless the worker is the old one of a move that takes parts, also when
/// the move stops taking them while the part comes. A part that stops for
/// [`crate::config::Timing::move_part_stall`] between two pieces of its body is dropped; a part put
/// again replaces the first. The first part checks that the disk has room.
pub async fn put_part(
    State(app): State<AppState>,
    ClientIp(ip): ClientIp,
    UrlPath((transfer_id, n)): UrlPath<(Uuid, u64)>,
    headers: HeaderMap,
    body: Body,
) -> ApiResult<StatusCode> {
    let w = worker_of(&app, &ip, &headers).await?;
    let job = job_of(&app, transfer_id)
        .filter(|j| j.from_worker == w.id && j.state().takes_parts)
        .ok_or(ApiError::NotFound)?;
    let total: u64 = headers
        .get(TRANSFER_BYTES_HEADER)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse().ok())
        .ok_or_else(|| {
            ApiError::BadRequest(format!("{TRANSFER_BYTES_HEADER}: the size of the file"))
        })?;
    if total > MAX_TRANSFER_BYTES {
        return Err(ApiError::TooLarge(format!(
            "a move carries at most {MAX_TRANSFER_BYTES} bytes"
        )));
    }
    // The size the first part that got through said.
    if let Some(known) = job.state().file_bytes.filter(|k| *k != total) {
        return Err(ApiError::BadRequest(format!(
            "{TRANSFER_BYTES_HEADER} says {total}, the first part said {known}"
        )));
    }
    let expected = part_len(total, n)
        .ok_or_else(|| ApiError::BadRequest(format!("a file of {total} bytes has no part {n}")))?;
    let announced = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok());
    if announced.is_some_and(|a| a != expected) {
        return Err(ApiError::BadRequest(format!(
            "part {n} is {expected} bytes, the request says {announced:?}"
        )));
    }
    let dir = parts_dir(&app, transfer_id);
    tokio::fs::create_dir_all(&dir)
        .await
        .map_err(|e| ApiError::Internal(e.into()))?;
    let taken = take_part(&app, &job, &dir, (n, expected), total, body).await;
    // A part that did not get through for a move that no longer takes parts (it failed, or has
    // every part) leaves no folder behind: the failed move removed it ([`remove_parts`]), and this
    // request, past its check before the failure, may have made it again after that. Only an
    // empty folder goes, so the parts of a move that got them all stay.
    if taken.is_err() && !job.state().takes_parts {
        let _ = std::fs::remove_dir(&dir);
    }
    taken.map(|()| StatusCode::OK)
}

/// Part `n`, `expected` bytes long, of a file of `total` bytes, from `body` into `dir`. `404`
/// when the move stops taking parts while it comes; whatever stops it leaves no file of it.
async fn take_part(
    app: &AppState,
    job: &MoveJob,
    dir: &Path,
    (n, expected): (u64, u64),
    total: u64,
    body: Body,
) -> ApiResult<()> {
    if n == 0 {
        let free = free_bytes(dir);
        if free < total {
            let why =
                format!("the hub has {free} bytes free for the {total} bytes of the conversation");
            job.abort(why.clone());
            return Err(ApiError::Conflict("no_space", why));
        }
    }
    let part = dir.join(n.to_string());
    // One file per part, whatever the requests for it: the parts on the hub's disk stay within
    // twice the file's size (a part and its retry under way).
    let tmp = dir.join(format!("{n}.part"));
    let mut f = tokio::fs::File::create(&tmp)
        .await
        .map_err(|e| ApiError::Internal(e.into()))?;
    let mut unfinished = PartFile {
        path: tmp.clone(),
        kept: false,
    };
    job.state().up.insert(n, 0);
    let stall = app.config.timing.move_part_stall;
    let mut stream = body.into_data_stream();
    let mut got = 0u64;
    loop {
        let chunk = match tokio::time::timeout(stall, stream.next()).await {
            Ok(Some(c)) => c.map_err(|e| ApiError::BadRequest(format!("body: {e}")))?,
            Ok(None) => break,
            Err(_) => {
                return Err(ApiError::Conflict(
                    "stalled",
                    format!("part {n} stopped for {} s", stall.as_secs()),
                ));
            }
        };
        got += chunk.len() as u64;
        if got > expected {
            return Err(ApiError::BadRequest(format!(
                "part {n} is longer than {expected} bytes"
            )));
        }
        f.write_all(&chunk)
            .await
            .map_err(|e| ApiError::Internal(e.into()))?;
        let taken = {
            let mut st = job.state();
            st.up.insert(n, got);
            st.active = Instant::now();
            st.takes_parts
        };
        if !taken {
            return Err(ApiError::NotFound);
        }
        job.progress(app);
    }
    if got != expected {
        return Err(ApiError::BadRequest(format!(
            "part {n} is {got} bytes, not {expected}"
        )));
    }
    f.sync_all()
        .await
        .map_err(|e| ApiError::Internal(e.into()))?;
    drop(f);
    // Looked at once more for a part with no body, which the loop above never looks at.
    if !job.state().takes_parts {
        return Err(ApiError::NotFound);
    }
    tokio::fs::rename(&tmp, &part)
        .await
        .map_err(|e| ApiError::Internal(e.into()))?;
    unfinished.kept = true;
    {
        let mut st = job.state();
        st.file_bytes.get_or_insert(total);
        st.bytes_total = total.saturating_mul(2);
        st.active = Instant::now();
    }
    job.progress(app);
    Ok(())
}

/// `GET /worker/transfers/{transfer_id}/parts/{n}`: the new worker of the move takes part `n`
/// down, once the old one has answered. `404` unless the worker is the new one of a move that
/// serves parts.
pub async fn get_part(
    State(app): State<AppState>,
    ClientIp(ip): ClientIp,
    UrlPath((transfer_id, n)): UrlPath<(Uuid, u64)>,
    headers: HeaderMap,
) -> ApiResult<Response> {
    let w = worker_of(&app, &ip, &headers).await?;
    let job = job_of(&app, transfer_id)
        .filter(|j| j.to_worker == w.id && j.state().serves_parts)
        .ok_or(ApiError::NotFound)?;
    let part = parts_dir(&app, transfer_id).join(n.to_string());
    let file = tokio::fs::File::open(&part)
        .await
        .map_err(|_| ApiError::NotFound)?;
    let len = file
        .metadata()
        .await
        .map_err(|e| ApiError::Internal(e.into()))?
        .len();
    // A part taken again counts from its start.
    job.state().down.insert(n, 0);
    let (counted, app) = (job.clone(), app.clone());
    let mut sent = 0u64;
    let stream = tokio_util::io::ReaderStream::new(file).map(move |chunk| {
        if let Ok(c) = &chunk {
            sent += c.len() as u64;
            {
                let mut st = counted.state();
                st.down.insert(n, sent);
                st.active = Instant::now();
            }
            counted.progress(&app);
        }
        chunk
    });
    let mut resp = Response::new(Body::from_stream(stream));
    resp.headers_mut()
        .insert(header::CONTENT_LENGTH, header::HeaderValue::from(len));
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("application/octet-stream"),
    );
    Ok(resp)
}
