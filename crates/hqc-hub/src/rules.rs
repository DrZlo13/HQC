//! hqc's allow rules of a workspace (T48, SPEC §3 Workspace, §5.3, §6, §14).
//!
//! Stored on the hub, owner only, and handed to the worker with `session.start` and as
//! `workspace.rules` whenever the list changes, once a folder is ready and after every `hello`;
//! the worker applies them itself in `can_use_tool`, after its `deny`. `GET .../permissions` passes the
//! worker's `permissions.inspect` through for the rules screen.
//!
//! The answer to `workspace.rules` also tells whether the folder is there (SPEC 0.282): an
//! `error` `workspace_missing` marks the workspace `missing`, an `ack` clears the mark and
//! names the folder's repository page. A
//! missing workspace gets no `workspace.rules` but the one after each `hello`, so a worker
//! reports a gone folder at most once per connection.

use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    Json,
};
use hqc_proto::{
    api::{AddWorkspaceRules, WorkspacePermissions, WorkspaceRuleList},
    frame::{HubFrame, PermissionsInspect, ResultBody, WorkspaceRules, MAX_REPOSITORY},
    rules::{parse_allow_rule, MAX_RULES},
};
use serde::Deserialize;
use uuid::Uuid;

use crate::{
    api::{ask_worker, workspace_for},
    app::AppState,
    auth::CurrentUser,
    db,
    error::{ApiError, ApiResult},
    worker_ws::{Reply, WorkerConn},
};

/// Longest command or tool name `GET .../permissions` checks.
const MAX_CHECK: usize = 16 * 1024;

async fn list_of(app: &AppState, workspace_id: Uuid) -> ApiResult<Json<WorkspaceRuleList>> {
    let rules = db::workspace_rules(&app.db, workspace_id).await?;
    Ok(Json(WorkspaceRuleList {
        rules: rules.iter().map(db::RuleRow::to_api).collect(),
    }))
}

/// `GET /api/workspaces/{id}/rules`.
pub async fn list(
    State(app): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<WorkspaceRuleList>> {
    let ws = workspace_for(&app, &user, id).await?;
    list_of(&app, ws.id).await
}

/// `POST /api/workspaces/{id}/rules {rules[]}`: every rule must be a valid hqc rule
/// (`422 invalid_rule`, nothing saved), at most [`MAX_RULES`] per folder (`422
/// too_many_rules`); rules the folder has already are kept. The worker gets the new list at
/// once if it is connected, else after `hello`.
pub async fn add(
    State(app): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
    Json(b): Json<AddWorkspaceRules>,
) -> ApiResult<Json<WorkspaceRuleList>> {
    let ws = workspace_for(&app, &user, id).await?;
    if b.rules.is_empty() {
        return Err(ApiError::BadRequest("rules must not be empty".into()));
    }
    add_rules(&app, &ws, &b.rules).await?;
    list_of(&app, ws.id).await
}

/// Validate and store `rules` for the folder (rules it has already are kept) and send the
/// new list to its worker.
async fn add_rules(app: &AppState, ws: &db::WorkspaceRow, rules: &[String]) -> ApiResult<()> {
    for r in rules {
        parse_allow_rule(r)
            .map_err(|e| ApiError::Unprocessable("invalid_rule", format!("{r}: {e}")))?;
    }
    if !db::add_workspace_rules(&app.db, ws.id, rules, MAX_RULES).await? {
        return Err(ApiError::Unprocessable(
            "too_many_rules",
            format!("a folder has at most {MAX_RULES} hqc rules"),
        ));
    }
    tracing::info!(workspace_id = %ws.id, ?rules, "hqc rules added");
    send(app, ws).await?;
    Ok(())
}

/// The answer `server_always` to the approval of `tool`: the folder of the session `s` gets
/// the rule `mcp__<server>`, the server being the one of the request's tool, not the client's;
/// none for a tool name another server's tool could share, which the worker offers no such
/// answer for.
pub async fn allow_server(
    app: &AppState,
    user: &CurrentUser,
    s: &db::SessionRow,
    tool: &str,
) -> ApiResult<()> {
    let server = hqc_proto::rules::unambiguous_mcp_server(tool).ok_or_else(|| {
        ApiError::BadRequest("the request is not for a tool of one MCP server".into())
    })?;
    let id = s
        .workspace_id
        .ok_or_else(|| ApiError::BadRequest("the session has no folder".into()))?;
    let ws = workspace_for(app, user, id).await?;
    add_rules(app, &ws, &[format!("mcp__{server}")]).await
}

/// `DELETE /api/workspaces/{id}/rules/{rule_id}`.
pub async fn delete(
    State(app): State<AppState>,
    user: CurrentUser,
    Path((id, rule_id)): Path<(Uuid, Uuid)>,
) -> ApiResult<StatusCode> {
    let ws = workspace_for(&app, &user, id).await?;
    if !db::delete_workspace_rule(&app.db, ws.id, rule_id).await? {
        return Err(ApiError::NotFound);
    }
    tracing::info!(workspace_id = %ws.id, %rule_id, "hqc rule removed");
    send(&app, &ws).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Deserialize)]
pub struct CheckQuery {
    pub command: Option<String>,
    pub tool: Option<String>,
}

/// `GET /api/workspaces/{id}/permissions?command=|tool=`: the worker's `permissions.inspect`
/// for the folder; the worker must be online (`409 worker_offline`, `504 worker_timeout`).
pub async fn inspect(
    State(app): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
    Query(q): Query<CheckQuery>,
) -> ApiResult<Json<WorkspacePermissions>> {
    let ws = workspace_for(&app, &user, id).await?;
    let clean = |s: Option<String>| -> ApiResult<Option<String>> {
        match s.filter(|s| !s.trim().is_empty()) {
            Some(s) if s.len() > MAX_CHECK || s.contains('\0') => Err(ApiError::BadRequest(
                format!("the check is longer than {MAX_CHECK} bytes or has NUL"),
            )),
            s => Ok(s),
        }
    };
    let (command, tool) = (clean(q.command)?, clean(q.tool)?);
    let path = ws.path.clone();
    match ask_worker(&app, ws.worker_id, |request_id| {
        HubFrame::PermissionsInspect(PermissionsInspect {
            request_id,
            path,
            command,
            tool,
        })
    })
    .await?
    {
        ResultBody::Inspect(r) => Ok(Json(r)),
        other => Err(anyhow::anyhow!("permissions.inspect answered with {other:?}").into()),
    }
}

/// `workspace.rules` with the folder's current list, sent when the list changes and when the
/// folder becomes ready, if its worker is connected and has not reported the folder missing
/// (the next `hello` asks again).
pub async fn send(app: &AppState, ws: &db::WorkspaceRow) -> anyhow::Result<()> {
    if ws.missing {
        return Ok(());
    }
    if let Some(conn) = app.workers.get(ws.worker_id) {
        send_to(app, &conn, ws).await?;
    }
    Ok(())
}

pub(crate) async fn send_to(
    app: &AppState,
    conn: &WorkerConn,
    ws: &db::WorkspaceRow,
) -> anyhow::Result<()> {
    let allow_rules = db::workspace_rule_texts(&app.db, ws.id).await?;
    // Noted before the frame goes, so its answer finds it.
    let mut st = conn.st.lock().await;
    let id = conn.send(HubFrame::WorkspaceRules(WorkspaceRules {
        workspace_path: ws.path.clone(),
        allow_rules,
    }));
    st.replies.insert(
        id,
        Reply::Rules {
            workspace_id: ws.id,
        },
    );
    Ok(())
}

/// After `hello`: every workspace of the worker, also one without rules, so a list emptied
/// while the worker was away is emptied there too, and one marked missing, so a folder that
/// came back is seen again.
pub async fn after_hello(app: &AppState, conn: &WorkerConn) -> anyhow::Result<()> {
    for ws in db::workspaces_of_worker(&app.db, conn.worker_id).await? {
        send_to(app, conn, &ws).await?;
    }
    Ok(())
}

/// Why no session starts in a workspace marked missing (SPEC 0.282).
pub async fn missing_message(app: &AppState, ws: &db::WorkspaceRow) -> anyhow::Result<String> {
    let worker = db::worker(&app.db, ws.worker_id)
        .await?
        .map(|w| w.name)
        .unwrap_or_else(|| "its worker".into());
    Ok(format!("the folder {} is gone from {worker}", ws.path))
}

/// Whether the client may make links of `page`, a repository page a worker named: an `http` or
/// `https` address without a user or a password (`https://github.com@evil.example/a/b` reads as
/// another host) and with nothing after the path. The hub does not trust a worker's text in a
/// link.
fn is_repository_page(page: &str) -> bool {
    page.len() <= MAX_REPOSITORY
        && reqwest::Url::parse(page).is_ok_and(|u| {
            matches!(u.scheme(), "http" | "https")
                && u.username().is_empty()
                && u.password().is_none()
                && u.query().is_none()
                && u.fragment().is_none()
        })
}

/// What the worker said about a workspace's folder: `missing` when it answered `workspace.rules`
/// with `error` `workspace_missing`, else the folder is there (SPEC 0.282); another `error`
/// changes nothing. `repository` is what an `ack` says of the folder's repository page (`None`
/// inside: it has none) and is `None` where nothing was said, which keeps the stored one.
pub async fn answered(
    app: &AppState,
    workspace_id: Uuid,
    missing: bool,
    repository: Option<Option<&str>>,
) -> anyhow::Result<()> {
    let repository = repository.map(|r| r.filter(|r| is_repository_page(r)));
    if db::set_workspace_folder(&app.db, workspace_id, missing, repository).await? {
        tracing::info!(%workspace_id, missing, "workspace folder state changed");
    }
    Ok(())
}
