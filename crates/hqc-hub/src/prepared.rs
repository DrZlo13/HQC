//! The agent of a new session started ahead (SPEC §6): while the client's New session window is
//! open, a session with the window's choices exists, marked `prepared` and hidden, with its agent
//! started; the create of the first message takes it over. One per owner, in memory: whoever
//! holds the lock of [`PreparedSessions`] (claim, leave, a new prepare) decides what becomes of
//! the session. The database work is done under the lock and the entry removed after it, so that a
//! dropped request or a failed query leaves the entry for the next one.

use std::collections::HashMap;

use hqc_proto::{api::CreateSessionRequest, frame::Runtime};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::{
    api::{self, project_for},
    app::AppState,
    auth::CurrentUser,
    db::{self, SessionRow},
    delivery,
    error::{ApiError, ApiResult},
};

/// Owner -> their prepared session.
pub type PreparedSessions = tokio::sync::Mutex<HashMap<Uuid, Prepared>>;

pub struct Prepared {
    session_id: Uuid,
    project_id: Uuid,
    request: CreateSessionRequest,
    /// What its agent was started with that `request` does not say ([`settings`]).
    settings: Option<Value>,
    /// The client connection whose window it is.
    conn: Uuid,
}

/// `prepare_session` of connection `conn`: a hidden session of `request` in `project_id` with its
/// agent started. No answer: a prepare that cannot be done is only logged, and the create of the
/// first message says why.
pub async fn prepare(
    app: &AppState,
    user: &CurrentUser,
    conn: Uuid,
    project_id: Uuid,
    request: CreateSessionRequest,
) {
    if let Err(e) = try_prepare(app, user, conn, project_id, request).await {
        tracing::debug!(%project_id, error = %e, "session not prepared");
    }
}

async fn try_prepare(
    app: &AppState,
    user: &CurrentUser,
    conn: Uuid,
    project_id: Uuid,
    request: CreateSessionRequest,
) -> ApiResult<()> {
    // A title, an approver, a worktree and auto-approval each act before the first message, and
    // only Claude Code is started ahead.
    if request.title.is_some()
        || request.approver.is_some()
        || request.isolation.is_some()
        || request.auto_approve
        || !matches!(
            (request.runtime, request.acp_agent.as_deref()),
            (None | Some(Runtime::ClaudeCode), None)
        )
    {
        return Ok(());
    }
    let project = project_for(app, user, project_id).await?;
    let mut prepared = app.prepared.lock().await;
    if let Some(p) = prepared.get_mut(&user.id) {
        if p.project_id == project_id && p.request == request {
            p.conn = conn;
            return Ok(());
        }
    }
    let place = api::session_place(app, user.id, &project, &request).await?;
    if !app.workers.is_online(place.1.id) {
        return Ok(());
    }
    if let Some(old) = prepared.get(&user.id).map(|p| p.session_id) {
        end(app, old).await?;
        prepared.remove(&user.id);
    }
    let session_id = api::store_session(
        app,
        user.id,
        &project,
        place,
        &request,
        api::Stored::Prepared,
    )
    .await?;
    prepared.insert(
        user.id,
        Prepared {
            session_id,
            project_id,
            request,
            settings: None,
            conn,
        },
    );
    let started_with = settings(app, session_id).await?;
    if let Some(p) = prepared.get_mut(&user.id) {
        p.settings = started_with;
    }
    drop(prepared);
    delivery::kick_no_wait(app, session_id).await;
    Ok(())
}

/// The create of `request` in `project_id`: the owner's prepared session of the same project and
/// choices becomes that session, its agent started if it does not run; `None` when there is none,
/// or when a setting its agent was started with has changed since.
pub async fn claim(
    app: &AppState,
    owner: Uuid,
    project_id: Uuid,
    request: &CreateSessionRequest,
) -> ApiResult<Option<SessionRow>> {
    let mut prepared = app.prepared.lock().await;
    let Some(p) = prepared
        .get(&owner)
        .filter(|p| p.project_id == project_id && p.request == *request)
    else {
        return Ok(None);
    };
    let id = p.session_id;
    if settings(app, id).await? != p.settings {
        return Ok(None);
    }
    // `false`: deleted meanwhile, with its project.
    let claimed = db::claim_prepared_session(&app.db, id, project_id).await?;
    prepared.remove(&owner);
    drop(prepared);
    if !claimed {
        return Ok(None);
    }
    api::announce_session(app, owner, id).await?;
    // A request its agent made before the first message is listed from now on.
    app.requests_changed(owner);
    delivery::forget_untaken_start(app, id).await?;
    delivery::kick(app, id, true).await;
    db::session(&app.db, id)
        .await?
        .map(Some)
        .ok_or(ApiError::NotFound)
}

/// What a start of session `id` takes from outside its create's request: its folder's path and the
/// owner's provider, MCP servers, skills, agents and switches; `None`: there is no such session.
async fn settings(app: &AppState, id: Uuid) -> anyhow::Result<Option<Value>> {
    let Some(s) = db::session(&app.db, id).await? else {
        return Ok(None);
    };
    let s = delivery::start_settings(app, &s).await?;
    Ok(Some(json!([
        s.workspace_path,
        s.provider,
        s.mcp_servers,
        s.skills,
        s.agents,
        s.task_tools,
        s.agent_api
    ])))
}

/// The window of connection `conn` was left (`unprepare_session`, or the connection ended): its
/// prepared session, if it is still this connection's, is ended.
pub async fn leave(app: &AppState, owner: Uuid, conn: Uuid) {
    let mut prepared = app.prepared.lock().await;
    let Some(id) = prepared
        .get(&owner)
        .filter(|p| p.conn == conn)
        .map(|p| p.session_id)
    else {
        return;
    };
    match end(app, id).await {
        Ok(()) => {
            prepared.remove(&owner);
        }
        Err(e) => tracing::error!(session_id = %id, error = %e, "prepared session not ended"),
    }
}

/// `waiting` waits for a slot on its worker: a prepared session on that worker is ended, so that
/// no process nobody sees holds a slot.
pub async fn free_slot(app: &AppState, waiting: &SessionRow) -> anyhow::Result<()> {
    let mut prepared = app.prepared.lock().await;
    let Some(id) = prepared.get(&waiting.owner_id).map(|p| p.session_id) else {
        return Ok(());
    };
    if db::session(&app.db, id)
        .await?
        .is_some_and(|s| s.worker_id == waiting.worker_id)
    {
        end(app, id).await?;
        prepared.remove(&waiting.owner_id);
    }
    Ok(())
}

/// The start of session `id` failed: a prepared one is ended, so that the create of the first
/// message makes another session and its own start says why. `false`: `id` is no prepared session.
pub async fn start_failed(app: &AppState, id: Uuid) -> anyhow::Result<bool> {
    let mut prepared = app.prepared.lock().await;
    let Some(owner) = prepared
        .iter()
        .find_map(|(owner, p)| (p.session_id == id).then_some(*owner))
    else {
        return Ok(false);
    };
    end(app, id).await?;
    prepared.remove(&owner);
    Ok(true)
}

/// The prepared session of `owner`, if any, is ended: a workspace, a worker or a provider of
/// theirs is being deleted, which a session that nobody sees must not keep from it.
pub async fn forget(app: &AppState, owner: Uuid) -> anyhow::Result<()> {
    let mut prepared = app.prepared.lock().await;
    if let Some(id) = prepared.get(&owner).map(|p| p.session_id) {
        end(app, id).await?;
        prepared.remove(&owner);
    }
    Ok(())
}

/// The prepared session `id` killed and deleted; one claimed meanwhile stays.
async fn end(app: &AppState, id: Uuid) -> anyhow::Result<()> {
    if let Some(s) = db::session(&app.db, id).await?.filter(|s| s.prepared) {
        api::remove_session(app, &s).await?;
    }
    Ok(())
}

/// The prepared sessions of the previous hub process, whose entries went with it, are deleted; a
/// worker that still runs one is told to kill it when it reports it.
pub async fn left_on_start(app: &AppState) {
    if let Err(e) = db::delete_prepared_sessions(&app.db).await {
        tracing::error!(error = %e, "prepared sessions not deleted");
    }
}
