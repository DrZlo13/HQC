//! Postgres access (sqlx, runtime queries). Migrations: `crates/hqc-hub/migrations`.

use chrono::{DateTime, Utc};
use hqc_proto::api::SessionSection;
use hqc_proto::{
    api::{ProjectColor, ProjectIcon, RoomMode, WorkspaceState},
    frame::{PermissionMode, TitleSource},
};
use serde_json::{Map, Value};
use sqlx::{postgres::PgPoolOptions, FromRow, PgPool};
use uuid::Uuid;

pub static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("./migrations");

pub async fn connect(url: &str) -> anyhow::Result<PgPool> {
    let pool = PgPoolOptions::new()
        .max_connections(16)
        .connect(url)
        .await?;
    MIGRATOR.run(&pool).await?;
    Ok(pool)
}

pub fn new_id() -> Uuid {
    Uuid::now_v7()
}

// ---------------------------------------------------------------- users, projects

#[derive(Debug, Clone, FromRow)]
pub struct UserRow {
    pub id: Uuid,
    pub email: String,
    pub display_name: String,
    pub timezone: String,
    pub personal_project_id: Option<Uuid>,
    /// `warm` | `graphite` | `contrast` | `warm_light` | `graphite_light` | `contrast_light`
    /// (T49).
    pub theme: String,
    /// `compact` | `spacious` (SPEC §3 User).
    pub look: String,
    /// `separate` | `folded` (SPEC §3 User).
    pub thinking: String,
    /// `custom` | `name` | `recent`: the project bar's order (SPEC §3 User).
    pub project_sort: String,
    /// The project a new session is quick-started in (SPEC §3 User); null: not picked.
    pub new_session_project_id: Option<Uuid>,
    /// The user's own quick messages, shown in every project (SPEC §3 User).
    pub quick_messages: Vec<String>,
    /// The user's reactions (SPEC 0.306); null: the defaults.
    pub reactions: Option<sqlx::types::Json<Vec<hqc_proto::event::ReactionOption>>>,
    /// The user's agent reactions (SPEC 0.311); null: the defaults.
    pub agent_reactions: Option<sqlx::types::Json<Vec<hqc_proto::event::AgentReactionOption>>>,
    /// The user lets agents react (SPEC 0.311).
    pub agent_reactions_enabled: bool,
    /// The user's Claude Code agents get the task tools (SPEC §3 User).
    pub task_tools: bool,
    /// The user gets notices of permission requests (SPEC §16).
    pub notify_requests: bool,
    /// The user gets notices of the agent's questions (SPEC §16).
    pub notify_questions: bool,
    /// The user gets notices that an agent finished (SPEC §16).
    pub notify_finished: bool,
    /// The phrase that ends a dictation when said (SPEC §3 User); empty: off.
    pub dictation_stop_phrase: String,
    /// The model names the user keeps in the model menus, in his order (SPEC §3 User).
    pub models: Vec<String>,
}

#[derive(Debug, Clone, FromRow, serde::Serialize)]
pub struct ProjectRow {
    pub id: Uuid,
    pub owner_id: Uuid,
    pub name: String,
    pub slug: String,
    pub description: String,
    pub default_workspace_id: Option<Uuid>,
    pub is_personal: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    /// NULL: by a hash of the id (T49).
    pub color: Option<String>,
    /// `{kind: emoji|letters, value}` or `{kind: image, v}` (T49).
    pub icon: Option<Value>,
    /// Since when it is archived: off the project bar, its sessions untouched.
    pub archived_at: Option<DateTime<Utc>>,
    /// The texts the chat's quick-message button sends, in the user's order.
    pub quick_messages: Vec<String>,
}

/// Find the user by the verified email, creating it and its personal project on first login
/// (SPEC §3 User).
pub async fn ensure_user(db: &PgPool, email: &str) -> sqlx::Result<UserRow> {
    let email = email.trim().to_lowercase();
    if let Some(u) = sqlx::query_as::<_, UserRow>("SELECT * FROM users WHERE email = $1")
        .bind(&email)
        .fetch_optional(db)
        .await?
    {
        if u.personal_project_id.is_some() {
            return Ok(u);
        }
    }
    let mut tx = db.begin().await?;
    let display_name = email.split('@').next().unwrap_or(&email).to_string();
    sqlx::query(
        "INSERT INTO users (id, email, display_name) VALUES ($1, $2, $3) ON CONFLICT (email) DO NOTHING",
    )
    .bind(new_id())
    .bind(&email)
    .bind(&display_name)
    .execute(&mut *tx)
    .await?;
    let u = sqlx::query_as::<_, UserRow>("SELECT * FROM users WHERE email = $1 FOR UPDATE")
        .bind(&email)
        .fetch_one(&mut *tx)
        .await?;
    if u.personal_project_id.is_some() {
        tx.commit().await?;
        return Ok(u);
    }
    let pid = new_id();
    sqlx::query(
        "INSERT INTO projects (id, owner_id, name, slug, is_personal) VALUES ($1, $2, 'Personal', 'personal', true)",
    )
    .bind(pid)
    .bind(u.id)
    .execute(&mut *tx)
    .await?;
    let u = sqlx::query_as::<_, UserRow>(
        "UPDATE users SET personal_project_id = $2, updated_at = now() WHERE id = $1 RETURNING *",
    )
    .bind(u.id)
    .bind(pid)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(u)
}

/// The user `id`, as an agent's `hqc_api` call runs as them (SPEC 0.314).
pub async fn user_by_id(db: &PgPool, id: Uuid) -> sqlx::Result<Option<UserRow>> {
    sqlx::query_as::<_, UserRow>("SELECT * FROM users WHERE id = $1")
        .bind(id)
        .fetch_optional(db)
        .await
}

/// An OIDC sign-in (SPEC §3 User, §6): the user bound to `sub`; else the user of `email`
/// ([`ensure_user`]), bound to `sub` now if it has no subject yet. `None`: the user of `email`
/// is bound to another subject.
pub async fn ensure_oidc_user(
    db: &PgPool,
    email: &str,
    sub: &str,
) -> sqlx::Result<Option<UserRow>> {
    if let Some(u) = sqlx::query_as::<_, UserRow>("SELECT * FROM users WHERE oidc_sub = $1")
        .bind(sub)
        .fetch_optional(db)
        .await?
    {
        return Ok(Some(u));
    }
    let u = ensure_user(db, email).await?;
    // `oidc_sub = $2`: a concurrent first sign-in of the same subject bound it meanwhile.
    sqlx::query_as::<_, UserRow>(
        "UPDATE users SET oidc_sub = $2, updated_at = now()
         WHERE id = $1 AND (oidc_sub IS NULL OR oidc_sub = $2) RETURNING *",
    )
    .bind(u.id)
    .bind(sub)
    .fetch_optional(db)
    .await
}

/// In the user's order (`project_order`), the projects missing from it last, oldest first.
pub async fn projects_of(db: &PgPool, owner: Uuid) -> sqlx::Result<Vec<ProjectRow>> {
    sqlx::query_as(
        "SELECT p.* FROM projects p JOIN users u ON u.id = p.owner_id
         WHERE p.owner_id = $1
         ORDER BY array_position(u.project_order, p.id) NULLS LAST, p.created_at",
    )
    .bind(owner)
    .fetch_all(db)
    .await
}

/// Keeps the user's own projects of `ids`, each once, in their order.
pub async fn put_project_order(db: &PgPool, owner: Uuid, ids: &[Uuid]) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE users SET project_order = ARRAY(
            SELECT t.id FROM unnest($2::uuid[]) WITH ORDINALITY AS t(id, n)
            WHERE t.id IN (SELECT id FROM projects WHERE owner_id = $1)
            GROUP BY t.id ORDER BY min(t.n))
         WHERE id = $1",
    )
    .bind(owner)
    .bind(ids)
    .execute(db)
    .await?;
    Ok(())
}

pub async fn project<'e>(
    db: impl sqlx::PgExecutor<'e>,
    id: Uuid,
) -> sqlx::Result<Option<ProjectRow>> {
    sqlx::query_as("SELECT * FROM projects WHERE id = $1")
        .bind(id)
        .fetch_optional(db)
        .await
}

impl ProjectRow {
    /// `favorite_at`: the requesting user's (`project_favorites`).
    pub fn to_api(&self, favorite_at: Option<DateTime<Utc>>) -> hqc_proto::api::Project {
        hqc_proto::api::Project {
            id: self.id,
            owner_id: self.owner_id,
            name: self.name.clone(),
            slug: self.slug.clone(),
            description: self.description.clone(),
            default_workspace_id: self.default_workspace_id,
            is_personal: self.is_personal,
            color: self
                .color
                .as_deref()
                .and_then(ProjectColor::parse)
                .unwrap_or_else(|| ProjectColor::of_id(self.id)),
            icon: self.icon.as_ref().and_then(|v| self.icon_api(v)),
            created_at: self.created_at,
            updated_at: self.updated_at,
            favorite_at,
            archived_at: self.archived_at,
            quick_messages: self.quick_messages.clone(),
        }
    }

    /// The stored icon as the API gives it: an image gets the URL its `v` versions.
    fn icon_api(&self, v: &Value) -> Option<ProjectIcon> {
        let value = || v.get("value")?.as_str().map(String::from);
        match v.get("kind")?.as_str()? {
            "emoji" => Some(ProjectIcon::Emoji { value: value()? }),
            "letters" => Some(ProjectIcon::Letters { value: value()? }),
            "image" => Some(ProjectIcon::Image {
                url: format!("/api/projects/{}/icon?v={}", self.id, v.get("v")?.as_str()?),
            }),
            _ => None,
        }
    }
}

/// A new project with a slug unique for its owner (SPEC §3 Project).
pub async fn create_project(
    db: &PgPool,
    owner: Uuid,
    name: &str,
    description: &str,
) -> sqlx::Result<ProjectRow> {
    create_project_as(db, new_id(), owner, name, description).await
}

/// [`create_project`] with the id `id` (a session's move derives it, so a repeat finds it).
pub async fn create_project_as(
    db: &PgPool,
    id: Uuid,
    owner: Uuid,
    name: &str,
    description: &str,
) -> sqlx::Result<ProjectRow> {
    let mut tx = db.begin().await?;
    let row = create_project_in(&mut tx, id, owner, name, description).await?;
    tx.commit().await?;
    Ok(row)
}

/// [`create_project_as`] inside the caller's transaction.
pub async fn create_project_in(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    id: Uuid,
    owner: Uuid,
    name: &str,
    description: &str,
) -> sqlx::Result<ProjectRow> {
    let base = slugify_or(name, "project");
    for i in 1.. {
        let slug = if i == 1 {
            base.clone()
        } else {
            format!("{base}-{i}")
        };
        let row = sqlx::query_as(
            "INSERT INTO projects (id, owner_id, name, slug, description) VALUES ($1, $2, $3, $4, $5)
             ON CONFLICT (owner_id, slug) DO NOTHING RETURNING *",
        )
        .bind(id)
        .bind(owner)
        .bind(name)
        .bind(&slug)
        .bind(description)
        .fetch_optional(&mut **tx)
        .await?;
        if let Some(row) = row {
            return Ok(row);
        }
    }
    unreachable!()
}

/// The fields `PATCH /api/projects/{id}` changes; `None` keeps the stored value.
#[derive(Debug, Default)]
pub struct ProjectUpdate<'a> {
    pub name: Option<&'a str>,
    pub description: Option<&'a str>,
    pub default_workspace_id: Option<Uuid>,
    pub color: Option<ProjectColor>,
    /// An emoji or letters (stored as `{kind, value}`); a stored image goes with it.
    pub icon: Option<Value>,
    /// Replaces the whole list.
    pub quick_messages: Option<&'a [String]>,
}

/// `PATCH /api/projects/{id}`: only the given fields change; the slug stays.
pub async fn update_project(
    db: &PgPool,
    id: Uuid,
    u: ProjectUpdate<'_>,
) -> sqlx::Result<ProjectRow> {
    let mut tx = db.begin().await?;
    if u.icon.is_some() {
        sqlx::query("DELETE FROM project_icons WHERE project_id = $1")
            .bind(id)
            .execute(&mut *tx)
            .await?;
    }
    let row = sqlx::query_as(
        "UPDATE projects SET name = coalesce($2, name), description = coalesce($3, description),
            default_workspace_id = coalesce($4, default_workspace_id),
            color = coalesce($5, color), icon = coalesce($6, icon),
            quick_messages = coalesce($7, quick_messages), updated_at = now()
         WHERE id = $1 RETURNING *",
    )
    .bind(id)
    .bind(u.name)
    .bind(u.description)
    .bind(u.default_workspace_id)
    .bind(u.color.map(ProjectColor::as_str))
    .bind(u.icon)
    .bind(u.quick_messages)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(row)
}

/// Archives the project (since now, or since the time it already has) or takes it back out.
pub async fn set_project_archived(
    db: &PgPool,
    id: Uuid,
    archived: bool,
) -> sqlx::Result<ProjectRow> {
    sqlx::query_as(
        "UPDATE projects SET archived_at = CASE WHEN $2 THEN coalesce(archived_at, now()) END,
            updated_at = now()
         WHERE id = $1 RETURNING *",
    )
    .bind(id)
    .bind(archived)
    .fetch_one(db)
    .await
}

/// A project's icon image (T49): its checked type and bytes.
#[derive(Debug, Clone, FromRow)]
pub struct ProjectIconRow {
    pub mime: String,
    pub data: Vec<u8>,
    pub sha256: String,
}

/// Stores the image and makes it the project's icon.
pub async fn set_project_icon_image(
    db: &PgPool,
    id: Uuid,
    mime: &str,
    data: &[u8],
    sha256: &str,
) -> sqlx::Result<ProjectRow> {
    let mut tx = db.begin().await?;
    sqlx::query(
        "INSERT INTO project_icons (project_id, mime, data, sha256) VALUES ($1, $2, $3, $4)
         ON CONFLICT (project_id) DO UPDATE
            SET mime = $2, data = $3, sha256 = $4, updated_at = now()",
    )
    .bind(id)
    .bind(mime)
    .bind(data)
    .bind(sha256)
    .execute(&mut *tx)
    .await?;
    let row = sqlx::query_as(
        "UPDATE projects SET icon = jsonb_build_object('kind', 'image', 'v', $2::text),
            updated_at = now()
         WHERE id = $1 RETURNING *",
    )
    .bind(id)
    .bind(&sha256[..16])
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(row)
}

pub async fn project_icon_image(db: &PgPool, id: Uuid) -> sqlx::Result<Option<ProjectIconRow>> {
    sqlx::query_as("SELECT mime, data, sha256 FROM project_icons WHERE project_id = $1")
        .bind(id)
        .fetch_optional(db)
        .await
}

/// Deletes the project with its workspaces and sessions (their events, cursors and requests
/// go with them, SPEC §17.4). Returns the sessions that were on a worker, for `session.kill`.
pub async fn delete_project(db: &PgPool, id: Uuid) -> sqlx::Result<Vec<(Uuid, Uuid)>> {
    let mut tx = db.begin().await?;
    let killed: Vec<(Uuid, Uuid)> = sqlx::query_as(
        "SELECT id, worker_id FROM sessions WHERE project_id = $1 AND worker_id IS NOT NULL",
    )
    .bind(id)
    .fetch_all(&mut *tx)
    .await?;
    sqlx::query("DELETE FROM sessions WHERE project_id = $1")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM projects WHERE id = $1")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(killed)
}

// ---------------------------------------------------------------- workers

#[derive(Debug, Clone, FromRow)]
pub struct WorkerRow {
    pub id: Uuid,
    pub owner_id: Uuid,
    pub name: String,
    pub os: String,
    pub revoked_at: Option<DateTime<Utc>>,
    pub last_seen: Option<DateTime<Utc>>,
    pub protocol_version: Option<i32>,
    pub capabilities: Value,
    pub environments: Value,
    pub env_bindings: Value,
    pub allowed_roots: Value,
    pub local_models: Value,
    /// The worker's service session (SPEC §10.2); set at enrollment, by migration 0006 for
    /// older workers, and by [`ensure_system_session`] if still missing.
    pub system_session_id: Option<Uuid>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    /// The machine fingerprint of its last `hello` or enrollment (SPEC §5.1, T21).
    pub machine_hash: Option<String>,
    /// Its last `hello` had `session_secrets` (SPEC 0.147).
    pub session_secrets: bool,
    /// Its last `hello` had `browser` (SPEC 0.148).
    pub browser: bool,
}

const WORKER_COLS: &str = "id, owner_id, name, os, revoked_at, last_seen, protocol_version, \
    capabilities, environments, env_bindings, allowed_roots, local_models, \
    system_session_id, created_at, updated_at, machine_hash, \
    session_secrets, browser";

pub async fn worker(db: &PgPool, id: Uuid) -> sqlx::Result<Option<WorkerRow>> {
    sqlx::query_as(&format!("SELECT {WORKER_COLS} FROM workers WHERE id = $1"))
        .bind(id)
        .fetch_optional(db)
        .await
}

pub async fn worker_by_token_hash(db: &PgPool, hash: &str) -> sqlx::Result<Option<WorkerRow>> {
    sqlx::query_as(&format!(
        "SELECT {WORKER_COLS} FROM workers WHERE token_hash = $1 AND revoked_at IS NULL"
    ))
    .bind(hash)
    .fetch_optional(db)
    .await
}

pub async fn workers_of(db: &PgPool, owner: Uuid) -> sqlx::Result<Vec<WorkerRow>> {
    sqlx::query_as(&format!(
        "SELECT {WORKER_COLS} FROM workers WHERE owner_id = $1 AND revoked_at IS NULL ORDER BY created_at"
    ))
    .bind(owner)
    .fetch_all(db)
    .await
}

/// The worker's capabilities as the hub keeps them (an ACP agent's `config`, SPEC 0.281).
pub async fn set_worker_capabilities(db: &PgPool, id: Uuid, caps: &Value) -> sqlx::Result<()> {
    sqlx::query("UPDATE workers SET capabilities = $2 WHERE id = $1")
        .bind(id)
        .bind(caps)
        .execute(db)
        .await?;
    Ok(())
}

/// Store the copy of the worker's local config from `hello` (display only, SPEC §3 Worker)
/// and its `boot_id`; returns the `boot_id` of the previous `hello` (SPEC §5.2, §17.3).
/// `None`: the worker was revoked after its token was checked.
pub async fn worker_hello(
    db: &PgPool,
    id: Uuid,
    h: &hqc_proto::frame::Hello,
) -> sqlx::Result<Option<Option<Uuid>>> {
    sqlx::query_scalar(
        "WITH old AS (SELECT boot_id FROM workers WHERE id = $1)
         UPDATE workers SET protocol_version = $2, capabilities = $3, environments = $4,
            env_bindings = $5, allowed_roots = $6, local_models = $7, boot_id = $8,
            last_seen = now(), machine_hash = COALESCE($9, machine_hash),
            session_secrets = $10, browser = $11, worktrees = $12, hub_url = $13,
            updated_at = now()
         WHERE id = $1 AND revoked_at IS NULL
         RETURNING (SELECT boot_id FROM old)",
    )
    .bind(id)
    .bind(h.protocol_version as i32)
    .bind(&h.capabilities)
    .bind(serde_json::to_value(&h.environments).unwrap_or_default())
    .bind(serde_json::to_value(&h.env_bindings).unwrap_or_default())
    .bind(serde_json::to_value(&h.allowed_roots).unwrap_or_default())
    .bind(serde_json::to_value(&h.local_models).unwrap_or_default())
    .bind(h.boot_id)
    .bind(h.machine_id.as_deref().and_then(machine_hash))
    .bind(h.session_secrets)
    .bind(h.browser)
    .bind(serde_json::to_value(valid_worktrees(&h.worktrees)).unwrap_or_default())
    .bind(h.hub_url.as_deref().map(|u| u.trim_end_matches('/')))
    .fetch_optional(db)
    .await
}

/// The entries of `hello.worktrees` with absolute paths (SPEC §5.4): an empty prefix would
/// cover every folder, and a relative origin would not name one.
fn valid_worktrees(
    w: &[hqc_proto::frame::WorktreeOrigin],
) -> Vec<&hqc_proto::frame::WorktreeOrigin> {
    w.iter()
        .filter(|w| hqc_proto::frame::valid_worktree_origin(w))
        .collect()
}

/// The `boot_id` of the worker's last `hello`.
pub async fn worker_boot_id(db: &PgPool, worker_id: Uuid) -> sqlx::Result<Option<Uuid>> {
    sqlx::query_scalar("SELECT boot_id FROM workers WHERE id = $1")
        .bind(worker_id)
        .fetch_optional(db)
        .await
        .map(Option::flatten)
}

/// The worker's worktrees still `creating`, each with its origin's path.
pub async fn creating_worktrees(
    db: &PgPool,
    worker_id: Uuid,
) -> sqlx::Result<Vec<hqc_proto::frame::WorktreeOrigin>> {
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT w.path, o.path FROM workspaces w
         JOIN workspaces o ON o.id = w.origin_workspace_id
         WHERE w.worker_id = $1 AND w.state = 'creating'",
    )
    .bind(worker_id)
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(path, origin)| hqc_proto::frame::WorktreeOrigin { path, origin })
        .collect())
}

/// Records worktree `canonical` of `origin` (SPEC §14, 0.323) when the worker made it at
/// `path` (`canonical` may differ), then resolves the environments of the worker's workspaces
/// again, as its next `hello` would. Only for a worker with `worktree_origins`.
pub async fn worktree_made(
    db: &PgPool,
    worker_id: Uuid,
    path: &str,
    canonical: &str,
    origin: &str,
) -> sqlx::Result<()> {
    let mut tx = db.begin().await?;
    let worker: Option<(Value, Value)> =
        sqlx::query_as("SELECT env_bindings, capabilities FROM workers WHERE id = $1 FOR UPDATE")
            .bind(worker_id)
            .fetch_optional(&mut *tx)
            .await?;
    let Some((bindings, _)) = worker.filter(|(_, c)| worktree_origins(c)) else {
        return Ok(());
    };
    if path != canonical {
        set_worker_worktree(&mut *tx, worker_id, path, None).await?;
    }
    set_worker_worktree(&mut *tx, worker_id, canonical, Some(origin)).await?;
    let known: Value = sqlx::query_scalar("SELECT worktrees FROM workers WHERE id = $1")
        .bind(worker_id)
        .fetch_one(&mut *tx)
        .await?;
    tx.commit().await?;
    set_workspace_environments(
        db,
        worker_id,
        &env_bindings(bindings),
        Some(&worktrees(known)),
    )
    .await?;
    Ok(())
}

/// `workers.worktrees` as stored; anything unreadable is none.
fn worktrees(v: Value) -> Vec<hqc_proto::frame::WorktreeOrigin> {
    serde_json::from_value(v).unwrap_or_default()
}

/// Records worktree `path` of `origin` on its worker (SPEC §14, since 0.323), replacing an
/// entry of that path, so the workspaces the hub adds before the next `hello` resolve as the
/// worker does; `origin: None` forgets it (failed, or removed with its folder).
pub async fn set_worker_worktree<'e, E: sqlx::PgExecutor<'e>>(
    db: E,
    worker_id: Uuid,
    path: &str,
    origin: Option<&str>,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE workers SET worktrees =
            (SELECT COALESCE(jsonb_agg(e), '[]') FROM jsonb_array_elements(worktrees) e
             WHERE e->>'path' <> $2)
            || CASE WHEN $3::text IS NULL THEN '[]'::jsonb
                    ELSE jsonb_build_array(jsonb_build_object('path', $2, 'origin', $3)) END
         WHERE id = $1",
    )
    .bind(worker_id)
    .bind(path)
    .bind(origin)
    .execute(db)
    .await?;
    Ok(())
}

/// Creates the service session of a worker that has none (SPEC §10.2): in the owner's
/// personal project, titled with the worker's name, no workspace, `runtime: none`. Returns
/// its id; `None` if the owner has no personal project (cannot happen after login).
async fn create_system_session(
    tx: &mut sqlx::PgConnection,
    worker_id: Uuid,
) -> sqlx::Result<Option<Uuid>> {
    let row: Option<(Option<Uuid>, Uuid, String, Option<Uuid>)> = sqlx::query_as(
        "SELECT w.system_session_id, w.owner_id, w.name, u.personal_project_id
         FROM workers w JOIN users u ON u.id = w.owner_id WHERE w.id = $1 FOR UPDATE OF w",
    )
    .bind(worker_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((existing, owner, name, project)) = row else {
        return Ok(None);
    };
    if existing.is_some() {
        return Ok(existing);
    }
    let Some(project) = project else {
        return Ok(None);
    };
    let id = new_id();
    sqlx::query(
        "INSERT INTO sessions (id, project_id, owner_id, worker_id, title, title_source, slug,
            runtime, system)
         VALUES ($1, $2, $3, $4, $5, 'user', $6, 'none', true)",
    )
    .bind(id)
    .bind(project)
    .bind(owner)
    .bind(worker_id)
    .bind(&name)
    .bind(format!("worker-{worker_id}"))
    .execute(&mut *tx)
    .await?;
    sqlx::query("UPDATE workers SET system_session_id = $2, updated_at = now() WHERE id = $1")
        .bind(worker_id)
        .bind(id)
        .execute(&mut *tx)
        .await?;
    Ok(Some(id))
}

/// The worker's service session, created if it has none yet (SPEC §10.2).
pub async fn ensure_system_session(db: &PgPool, worker_id: Uuid) -> sqlx::Result<Option<Uuid>> {
    let existing: Option<Option<Uuid>> =
        sqlx::query_scalar("SELECT system_session_id FROM workers WHERE id = $1")
            .bind(worker_id)
            .fetch_optional(db)
            .await?;
    match existing {
        None => Ok(None),
        Some(Some(id)) => Ok(Some(id)),
        Some(None) => {
            let mut tx = db.begin().await?;
            let id = create_system_session(&mut tx, worker_id).await?;
            tx.commit().await?;
            Ok(id)
        }
    }
}

/// The worker restarted: none of its agents runs any more (SPEC §17.3).
pub async fn worker_restarted(db: &PgPool, worker_id: Uuid) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE sessions SET process_state = 'stopped', subagents = 0,
            background_tasks = 0,
            locked_by = CASE WHEN locked_by = 'hqc' THEN 'none' ELSE locked_by END
         WHERE worker_id = $1",
    )
    .bind(worker_id)
    .execute(db)
    .await?;
    Ok(())
}

pub async fn worker_seen(db: &PgPool, id: Uuid) -> sqlx::Result<()> {
    sqlx::query("UPDATE workers SET last_seen = now() WHERE id = $1")
        .bind(id)
        .execute(db)
        .await?;
    Ok(())
}

/// Revoke: the token stops working, the row stays for history (SPEC §5.1, §20).
pub async fn revoke_worker(db: &PgPool, id: Uuid, owner: Uuid) -> sqlx::Result<bool> {
    let r = sqlx::query(
        "UPDATE workers SET token_hash = NULL, revoked_at = now(), updated_at = now()
         WHERE id = $1 AND owner_id = $2 AND revoked_at IS NULL",
    )
    .bind(id)
    .bind(owner)
    .execute(db)
    .await?;
    Ok(r.rows_affected() > 0)
}

/// The owner's workers, revoked ones too, oldest first.
pub async fn all_workers_of(db: &PgPool, owner: Uuid) -> sqlx::Result<Vec<WorkerRow>> {
    sqlx::query_as(&format!(
        "SELECT {WORKER_COLS} FROM workers WHERE owner_id = $1 ORDER BY created_at"
    ))
    .bind(owner)
    .fetch_all(db)
    .await
}

const LIVE_SESSIONS_OF_WORKER: &str = "SELECT count(*) FROM sessions
    WHERE NOT system AND NOT archived AND (worker_id = $1
        OR workspace_id IN (SELECT id FROM workspaces WHERE worker_id = $1))";

/// Sessions on the worker that still work there: neither archived nor its service
/// session. They keep a worker from being deleted (SPEC §6).
pub async fn live_sessions_of_worker(db: &PgPool, worker_id: Uuid) -> sqlx::Result<i64> {
    sqlx::query_scalar(LIVE_SESSIONS_OF_WORKER)
        .bind(worker_id)
        .fetch_one(db)
        .await
}

pub enum WorkerPurge {
    Deleted,
    /// Sessions that are not archived still run there.
    HasSessions(i64),
}

/// Deletes a revoked worker with its service session and workspace records (SPEC §6,
/// §17.4). Refused while a session that is not archived works on it; archived ones lose
/// their worker and workspace and stay as history. A deleted default workspace is replaced
/// by the project's oldest remaining one.
pub async fn purge_worker(db: &PgPool, id: Uuid) -> sqlx::Result<WorkerPurge> {
    let mut tx = db.begin().await?;
    sqlx::query("SELECT id FROM workers WHERE id = $1 FOR UPDATE")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    let live: i64 = sqlx::query_scalar(LIVE_SESSIONS_OF_WORKER)
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
    if live > 0 {
        return Ok(WorkerPurge::HasSessions(live));
    }
    let projects: Vec<Uuid> =
        sqlx::query_scalar("SELECT DISTINCT project_id FROM workspaces WHERE worker_id = $1")
            .bind(id)
            .fetch_all(&mut *tx)
            .await?;
    sqlx::query("DELETE FROM sessions WHERE worker_id = $1 AND system")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM workspaces WHERE worker_id = $1")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM workers WHERE id = $1")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "UPDATE projects p SET default_workspace_id = (
            SELECT id FROM workspaces WHERE project_id = p.id ORDER BY created_at, id LIMIT 1),
            updated_at = now()
         WHERE p.id = ANY($1) AND p.default_workspace_id IS NULL",
    )
    .bind(&projects)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(WorkerPurge::Deleted)
}

/// Archives the service session of a revoked worker (SPEC §10.2), so the "Workers" group
/// leaves it out; its history stays.
pub async fn archive_system_session(db: &PgPool, session_id: Uuid) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE sessions SET archived = true, archived_at = now(), turn_open = false,
            updated_at = now()
         WHERE id = $1 AND system",
    )
    .bind(session_id)
    .execute(db)
    .await?;
    Ok(())
}

// ---------------------------------------------------------------- enrollment

#[derive(Debug, Clone, FromRow)]
pub struct EnrollRow {
    pub id: Uuid,
    pub code: String,
    pub name: String,
    pub os: String,
    pub expires_at: DateTime<Utc>,
    pub confirmed_by: Option<Uuid>,
    pub worker_id: Option<Uuid>,
}

pub struct NewEnroll<'a> {
    pub code: &'a str,
    pub poll_token_hash: &'a str,
    pub name: &'a str,
    pub os: &'a str,
    pub expires_at: DateTime<Utc>,
    pub country: Option<&'a str>,
    pub client_ip: &'a str,
    pub machine_hash: Option<&'a str>,
}

/// A machine fingerprint as stored: 64 lowercase hex digits (sha256), else nothing.
pub fn machine_hash(v: &str) -> Option<String> {
    let v = v.trim().to_ascii_lowercase();
    (v.len() == 64 && v.bytes().all(|b| b.is_ascii_hexdigit())).then_some(v)
}

pub async fn enroll_create(db: &PgPool, e: NewEnroll<'_>) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM enroll_codes WHERE expires_at < now()")
        .execute(db)
        .await?;
    sqlx::query(
        "INSERT INTO enroll_codes (id, code, poll_token_hash, name, os, expires_at, country,
            client_ip, machine_hash)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
    )
    .bind(new_id())
    .bind(e.code)
    .bind(e.poll_token_hash)
    .bind(e.name)
    .bind(e.os)
    .bind(e.expires_at)
    .bind(e.country)
    .bind(e.client_ip)
    .bind(e.machine_hash)
    .execute(db)
    .await?;
    Ok(())
}

/// Unconfirmed live codes: `(in total, from client_ip)`.
pub async fn enroll_active_count(db: &PgPool, client_ip: &str) -> sqlx::Result<(i64, i64)> {
    sqlx::query_as(
        "SELECT count(*), count(*) FILTER (WHERE client_ip = $1) FROM enroll_codes
         WHERE expires_at > now() AND confirmed_by IS NULL",
    )
    .bind(client_ip)
    .fetch_one(db)
    .await
}

/// A live unconfirmed code, for the confirmation screen (SPEC §6), with the machine
/// fingerprint the enrolling worker sent.
pub async fn enroll_info(
    db: &PgPool,
    code: &str,
) -> sqlx::Result<Option<(hqc_proto::api::EnrollInfo, Option<String>)>> {
    type Row = (
        String,
        String,
        DateTime<Utc>,
        Option<String>,
        Option<String>,
    );
    let row: Option<Row> = sqlx::query_as(
        "SELECT name, os, created_at, country, machine_hash FROM enroll_codes
         WHERE code = $1 AND expires_at > now() AND confirmed_by IS NULL",
    )
    .bind(code)
    .fetch_optional(db)
    .await?;
    Ok(row.map(|(name, os, created_at, country, machine)| {
        (
            hqc_proto::api::EnrollInfo {
                name,
                os,
                created_at,
                country,
                replaceable: vec![],
            },
            machine,
        )
    }))
}

pub enum EnrollConfirm {
    /// No live unconfirmed code.
    NoCode,
    /// `replace_worker_id` is not a worker of the user.
    UnknownWorker,
    /// Another confirmed code is already replacing that worker.
    ReplaceBusy,
    Confirmed {
        worker_id: Uuid,
        name: String,
        /// With a replacement: the old name and the service session (SPEC §5.1).
        replaced: Option<(String, Option<Uuid>)>,
    },
}

/// Confirm a code. Without `replace`: creates the worker row (without a token yet) owned by
/// `user`, with its service session. With `replace` (the user's worker, checked offline by
/// the caller): the code gets that worker's id; its token stops working now, the name and
/// OS become the enrolling worker's, a revocation is lifted and the service session is
/// unarchived and renamed; sessions and workspaces stay (SPEC §5.1). The new token goes to
/// the row on poll.
pub async fn enroll_confirm(
    db: &PgPool,
    code: &str,
    user: Uuid,
    name: Option<&str>,
    replace: Option<Uuid>,
) -> sqlx::Result<EnrollConfirm> {
    let mut tx = db.begin().await?;
    let Some(e) = sqlx::query_as::<_, EnrollRow>(
        "SELECT id, code, name, os, expires_at, confirmed_by, worker_id FROM enroll_codes
         WHERE code = $1 AND expires_at > now() AND confirmed_by IS NULL FOR UPDATE",
    )
    .bind(code)
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(EnrollConfirm::NoCode);
    };
    let name = name.map(str::to_string).unwrap_or(e.name);
    let (wid, replaced) = match replace {
        None => {
            let wid = new_id();
            sqlx::query(
                "INSERT INTO workers (id, owner_id, name, os, machine_hash)
                 SELECT $1, $2, $3, $4, machine_hash FROM enroll_codes WHERE id = $5",
            )
            .bind(wid)
            .bind(user)
            .bind(&name)
            .bind(&e.os)
            .bind(e.id)
            .execute(&mut *tx)
            .await?;
            create_system_session(&mut tx, wid).await?;
            (wid, None)
        }
        Some(wid) => {
            let Some(old_name) = sqlx::query_scalar::<_, String>(
                "SELECT name FROM workers WHERE id = $1 AND owner_id = $2 FOR UPDATE",
            )
            .bind(wid)
            .bind(user)
            .fetch_optional(&mut *tx)
            .await?
            else {
                return Ok(EnrollConfirm::UnknownWorker);
            };
            let busy: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM enroll_codes
                    WHERE worker_id = $1 AND confirmed_by IS NOT NULL AND expires_at > now())",
            )
            .bind(wid)
            .fetch_one(&mut *tx)
            .await?;
            if busy {
                return Ok(EnrollConfirm::ReplaceBusy);
            }
            // `boot_id` NULL: the new process's first `hello` counts as a restart (SPEC §5.2).
            sqlx::query(
                "UPDATE workers SET token_hash = NULL, name = $2, os = $3, revoked_at = NULL,
                    boot_id = NULL, updated_at = now(),
                    machine_hash = COALESCE(
                        (SELECT machine_hash FROM enroll_codes WHERE id = $4), machine_hash)
                 WHERE id = $1",
            )
            .bind(wid)
            .bind(&name)
            .bind(&e.os)
            .bind(e.id)
            .execute(&mut *tx)
            .await?;
            let system = create_system_session(&mut tx, wid).await?;
            sqlx::query(
                "UPDATE sessions SET archived = false, archived_at = NULL, title = $2,
                    updated_at = now()
                 WHERE id = $1",
            )
            .bind(system)
            .bind(&name)
            .execute(&mut *tx)
            .await?;
            (wid, Some((old_name, system)))
        }
    };
    sqlx::query(
        "UPDATE enroll_codes SET confirmed_by = $2, confirmed_at = now(), worker_id = $3,
            replaced_name = $4
         WHERE id = $1",
    )
    .bind(e.id)
    .bind(user)
    .bind(wid)
    .bind(replaced.as_ref().map(|(n, _)| n))
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(EnrollConfirm::Confirmed {
        worker_id: wid,
        name,
        replaced,
    })
}

/// The user's workers an enrolling one may replace, with their live session counts (SPEC
/// §5.1); the caller drops the online ones.
pub async fn replace_candidates(db: &PgPool, owner: Uuid) -> sqlx::Result<Vec<(WorkerRow, i64)>> {
    let mut out = vec![];
    for w in all_workers_of(db, owner).await? {
        let n = live_sessions_of_worker(db, w.id).await?;
        out.push((w, n));
    }
    Ok(out)
}

pub enum EnrollPoll {
    Pending,
    /// Token issued; the enrollment row is gone.
    Confirmed {
        worker_id: Uuid,
        /// The replaced worker's former name (SPEC §5.1).
        replaced: Option<String>,
    },
    Gone,
}

/// The worker polls with its secret; once confirmed, the hub stores `token_hash` and the
/// enrollment is consumed, so the token is handed out exactly once.
pub async fn enroll_poll(
    db: &PgPool,
    poll_token_hash: &str,
    token_hash: &str,
) -> sqlx::Result<EnrollPoll> {
    let mut tx = db.begin().await?;
    let Some(e) = sqlx::query_as::<_, EnrollRow>(
        "SELECT id, code, name, os, expires_at, confirmed_by, worker_id FROM enroll_codes
         WHERE poll_token_hash = $1 FOR UPDATE",
    )
    .bind(poll_token_hash)
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(EnrollPoll::Gone);
    };
    let Some(worker_id) = e.worker_id else {
        if e.expires_at < Utc::now() {
            sqlx::query("DELETE FROM enroll_codes WHERE id = $1")
                .bind(e.id)
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;
            return Ok(EnrollPoll::Gone);
        }
        return Ok(EnrollPoll::Pending);
    };
    let replaced: Option<String> =
        sqlx::query_scalar("SELECT replaced_name FROM enroll_codes WHERE id = $1")
            .bind(e.id)
            .fetch_one(&mut *tx)
            .await?;
    sqlx::query("UPDATE workers SET token_hash = $2, updated_at = now() WHERE id = $1")
        .bind(worker_id)
        .bind(token_hash)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM enroll_codes WHERE id = $1")
        .bind(e.id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(EnrollPoll::Confirmed {
        worker_id,
        replaced,
    })
}

// ---------------------------------------------------------------- workspaces

#[derive(Debug, Clone, FromRow)]
pub struct WorkspaceRow {
    pub id: Uuid,
    pub project_id: Uuid,
    pub owner_id: Uuid,
    pub worker_id: Uuid,
    pub path: String,
    pub label: String,
    pub environment: String,
    /// A worktree `hqc_spawn` made for its session (T47).
    pub ephemeral: bool,
    /// Ephemeral, ready and without a session that is not archived (T47): computed.
    pub marked_for_deletion: bool,
    pub created_by_hqc: bool,
    pub kind: String,
    pub mirror_enabled: bool,
    /// How many hqc rules the folder has (T48).
    pub hqc_rules: i32,
    /// `creating` | `ready` | `failed` (T45).
    pub state: String,
    /// Why the worker could not make the folder (`failed`).
    pub error: Option<String>,
    /// What `workspace.create` clones (T45), repeated after `hello` while `creating`.
    pub clone_url: Option<String>,
    /// The clone's branch, or the worktree's (T46).
    pub branch: Option<String>,
    /// A worktree's origin workspace (T46).
    pub origin_workspace_id: Option<Uuid>,
    /// The worktree creates `branch` (T46).
    pub new_branch: bool,
    /// What the new `branch` starts from instead of the origin's `HEAD` (SPEC 0.265).
    pub base: Option<String>,
    /// The worker reported the folder gone (SPEC 0.282).
    pub missing: bool,
    /// The web page of the folder's repository, as the worker last reported it.
    pub repository: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

const WORKSPACE_COLS: &str = "id, project_id, owner_id, worker_id, path, label, environment, \
    ephemeral, created_by_hqc, kind, mirror_enabled, \
    (ephemeral AND state = 'ready' AND NOT EXISTS (SELECT 1 FROM sessions s \
        WHERE s.workspace_id = workspaces.id AND NOT s.archived)) AS marked_for_deletion, \
    (SELECT count(*)::int FROM workspace_rules r WHERE r.workspace_id = workspaces.id) AS hqc_rules, \
    state, error, clone_url, branch, origin_workspace_id, new_branch, base, missing, repository, \
    created_at, updated_at";

impl WorkspaceRow {
    pub fn state(&self) -> WorkspaceState {
        WorkspaceState::parse(&self.state).unwrap_or_default()
    }

    pub fn to_api(&self) -> hqc_proto::api::Workspace {
        hqc_proto::api::Workspace {
            id: self.id,
            project_id: self.project_id,
            worker_id: self.worker_id,
            path: self.path.clone(),
            label: self.label.clone(),
            environment: self.environment.clone(),
            kind: self.kind.clone(),
            origin_workspace_id: self.origin_workspace_id,
            branch: self.branch.clone(),
            ephemeral: self.ephemeral,
            marked_for_deletion: self.marked_for_deletion,
            created_by_hqc: self.created_by_hqc,
            mirror_enabled: self.mirror_enabled,
            hqc_rules: self.hqc_rules.max(0) as u32,
            state: self.state(),
            error: self.error.clone(),
            missing: self.missing,
            repository: self.repository.clone(),
            created_at: self.created_at,
            updated_at: self.updated_at,
        }
    }
}

/// The worker's workspaces whose folder exists (`ready`), oldest first.
pub async fn workspaces_of_worker(db: &PgPool, worker_id: Uuid) -> sqlx::Result<Vec<WorkspaceRow>> {
    sqlx::query_as(&format!(
        "SELECT {WORKSPACE_COLS} FROM workspaces WHERE worker_id = $1 AND state = 'ready'
         ORDER BY created_at, id"
    ))
    .bind(worker_id)
    .fetch_all(db)
    .await
}

/// Mark the workspace's folder missing or present again (SPEC 0.282) and, with `repository`,
/// replace the repository page (`None` inside: it has none); `true` if either changed.
pub async fn set_workspace_folder(
    db: &PgPool,
    id: Uuid,
    missing: bool,
    repository: Option<Option<&str>>,
) -> sqlx::Result<bool> {
    let r = sqlx::query(
        "UPDATE workspaces SET missing = $2,
             repository = CASE WHEN $3 THEN $4 ELSE repository END, updated_at = now()
         WHERE id = $1 AND (missing <> $2 OR ($3 AND repository IS DISTINCT FROM $4))",
    )
    .bind(id)
    .bind(missing)
    .bind(repository.is_some())
    .bind(repository.flatten())
    .execute(db)
    .await?;
    Ok(r.rows_affected() > 0)
}

/// The worker's clones that wait for `workspace.created` (T45).
pub async fn creating_workspaces(db: &PgPool, worker_id: Uuid) -> sqlx::Result<Vec<WorkspaceRow>> {
    sqlx::query_as(&format!(
        "SELECT {WORKSPACE_COLS} FROM workspaces WHERE worker_id = $1 AND state = 'creating'
         ORDER BY created_at, id"
    ))
    .bind(worker_id)
    .fetch_all(db)
    .await
}

/// The folder is ready at `canonical` (`workspace.created`); `None` if the workspace is not
/// `creating` (any more).
pub async fn workspace_created(
    db: &PgPool,
    id: Uuid,
    canonical: &str,
) -> sqlx::Result<Option<WorkspaceRow>> {
    sqlx::query_as(&format!(
        "UPDATE workspaces SET state = 'ready', path = $2, error = NULL, updated_at = now()
         WHERE id = $1 AND state = 'creating' RETURNING {WORKSPACE_COLS}"
    ))
    .bind(id)
    .bind(canonical)
    .fetch_optional(db)
    .await
}

/// The worker could not make the folder; `None` if the workspace is not `creating`.
pub async fn workspace_failed(
    db: &PgPool,
    id: Uuid,
    error: &str,
) -> sqlx::Result<Option<WorkspaceRow>> {
    sqlx::query_as(&format!(
        "UPDATE workspaces SET state = 'failed', error = $2, updated_at = now()
         WHERE id = $1 AND state = 'creating' RETURNING {WORKSPACE_COLS}"
    ))
    .bind(id)
    .bind(error)
    .fetch_optional(db)
    .await
}

/// One of hqc's allow rules of a workspace (T48).
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct RuleRow {
    pub id: Uuid,
    pub rule: String,
    pub created_at: DateTime<Utc>,
}

impl RuleRow {
    pub fn to_api(&self) -> hqc_proto::api::WorkspaceRule {
        hqc_proto::api::WorkspaceRule {
            id: self.id,
            rule: self.rule.clone(),
            created_at: self.created_at,
        }
    }
}

/// The workspace's hqc rules, newest first.
pub async fn workspace_rules(db: &PgPool, workspace_id: Uuid) -> sqlx::Result<Vec<RuleRow>> {
    sqlx::query_as(
        "SELECT id, rule, created_at FROM workspace_rules WHERE workspace_id = $1
         ORDER BY created_at DESC, id DESC",
    )
    .bind(workspace_id)
    .fetch_all(db)
    .await
}

/// The rule texts in the order the worker gets them (oldest first).
pub async fn workspace_rule_texts(db: &PgPool, workspace_id: Uuid) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar(
        "SELECT rule FROM workspace_rules WHERE workspace_id = $1 ORDER BY created_at, id",
    )
    .bind(workspace_id)
    .fetch_all(db)
    .await
}

/// Add rules the workspace does not have yet; `false` (and nothing added) when the folder
/// would have more than `max`. Serialized per workspace by locking its row.
pub async fn add_workspace_rules(
    db: &PgPool,
    workspace_id: Uuid,
    rules: &[String],
    max: usize,
) -> sqlx::Result<bool> {
    let mut tx = db.begin().await?;
    sqlx::query("SELECT 1 FROM workspaces WHERE id = $1 FOR UPDATE")
        .bind(workspace_id)
        .execute(&mut *tx)
        .await?;
    let have: Vec<String> =
        sqlx::query_scalar("SELECT rule FROM workspace_rules WHERE workspace_id = $1")
            .bind(workspace_id)
            .fetch_all(&mut *tx)
            .await?;
    let mut new: Vec<&String> = Vec::new();
    for r in rules {
        if !have.contains(r) && !new.contains(&r) {
            new.push(r);
        }
    }
    if have.len() + new.len() > max {
        return Ok(false);
    }
    for r in new {
        sqlx::query("INSERT INTO workspace_rules (id, workspace_id, rule) VALUES ($1, $2, $3)")
            .bind(new_id())
            .bind(workspace_id)
            .bind(r)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(true)
}

/// `false`: the workspace has no such rule.
pub async fn delete_workspace_rule(
    db: &PgPool,
    workspace_id: Uuid,
    rule_id: Uuid,
) -> sqlx::Result<bool> {
    let r = sqlx::query("DELETE FROM workspace_rules WHERE workspace_id = $1 AND id = $2")
        .bind(workspace_id)
        .bind(rule_id)
        .execute(db)
        .await?;
    Ok(r.rows_affected() > 0)
}

pub async fn workspace(db: &PgPool, id: Uuid) -> sqlx::Result<Option<WorkspaceRow>> {
    sqlx::query_as(&format!(
        "SELECT {WORKSPACE_COLS} FROM workspaces WHERE id = $1"
    ))
    .bind(id)
    .fetch_optional(db)
    .await
}

/// Oldest first: the order the user added them in.
pub async fn workspaces_of_project(db: &PgPool, project: Uuid) -> sqlx::Result<Vec<WorkspaceRow>> {
    sqlx::query_as(&format!(
        "SELECT {WORKSPACE_COLS} FROM workspaces WHERE project_id = $1 ORDER BY created_at, id"
    ))
    .bind(project)
    .fetch_all(db)
    .await
}

pub async fn workspaces_of_owner(db: &PgPool, owner: Uuid) -> sqlx::Result<Vec<WorkspaceRow>> {
    sqlx::query_as(&format!(
        "SELECT {WORKSPACE_COLS} FROM workspaces WHERE owner_id = $1 ORDER BY created_at, id"
    ))
    .bind(owner)
    .fetch_all(db)
    .await
}

/// `workers.env_bindings` as stored from `hello`; anything unreadable is no binding.
pub fn env_bindings(v: Value) -> Vec<hqc_proto::frame::EnvBinding> {
    serde_json::from_value(v).unwrap_or_default()
}

/// Sets `environment` of the worker's workspaces from the bindings of its `hello` (SPEC §3
/// Workspace, §14: a display, which a mirror move also compares; the worker resolves sessions'
/// environments itself). `worktrees`: those the worker reported in `hello`, `None` for a worker
/// without `capabilities.worktree_origins` (before 0.323), which resolves every folder by its
/// path. Returns how many changed.
pub async fn set_workspace_environments(
    db: &PgPool,
    worker_id: Uuid,
    bindings: &[hqc_proto::frame::EnvBinding],
    worktrees: Option<&[hqc_proto::frame::WorktreeOrigin]>,
) -> sqlx::Result<usize> {
    let rows: Vec<(Uuid, String, String)> =
        sqlx::query_as("SELECT id, path, environment FROM workspaces WHERE worker_id = $1")
            .bind(worker_id)
            .fetch_all(db)
            .await?;
    let mut changed = 0;
    for (id, path, old) in rows {
        let env = match worktrees {
            Some(w) => hqc_proto::frame::resolve_environment(bindings, w, &path),
            None => hqc_proto::frame::environment_for(bindings, &path),
        };
        if env != old {
            sqlx::query("UPDATE workspaces SET environment = $2, updated_at = now() WHERE id = $1")
                .bind(id)
                .bind(env)
                .execute(db)
                .await?;
            changed += 1;
        }
    }
    Ok(changed)
}

/// `capabilities.worktree_origins` of a worker's `hello` (SPEC §5.4, since 0.323): it runs a
/// worktree's folder in its origin's environment and reports its worktrees.
pub fn worktree_origins(capabilities: &Value) -> bool {
    capabilities["worktree_origins"] == true
}

/// Two folders overlap when they are the same or one lies inside the other (compared by
/// path components, so `/a/b` and `/a/bc` do not).
pub fn paths_overlap(a: &str, b: &str) -> bool {
    let (a, b) = (std::path::Path::new(a), std::path::Path::new(b));
    a.starts_with(b) || b.starts_with(a)
}

/// The worker's workspace (any state) at `path`, else the first one that `path` lies inside
/// or contains.
pub async fn overlapping_workspace<'e>(
    db: impl sqlx::PgExecutor<'e>,
    worker_id: Uuid,
    path: &str,
) -> sqlx::Result<Option<WorkspaceRow>> {
    let all: Vec<WorkspaceRow> = sqlx::query_as(&format!(
        "SELECT {WORKSPACE_COLS} FROM workspaces WHERE worker_id = $1 ORDER BY created_at, id"
    ))
    .bind(worker_id)
    .fetch_all(db)
    .await?;
    let exact = all.iter().position(|w| w.path == path);
    Ok(match exact {
        Some(i) => all.into_iter().nth(i),
        None => all.into_iter().find(|w| paths_overlap(&w.path, path)),
    })
}

pub struct NewWorkspace<'a> {
    pub project_id: Uuid,
    pub owner_id: Uuid,
    pub worker_id: Uuid,
    /// Canonical, as the worker reported it in `fs.stat`.
    pub path: &'a str,
    pub label: &'a str,
    /// On by default since T21 (SPEC §9.2).
    pub mirror_enabled: bool,
    pub source: Source<'a>,
    /// The id of an ephemeral worktree of `hqc_spawn`, derived from the call so a repeat finds
    /// it (T47); `None` for every other workspace.
    pub ephemeral: Option<Uuid>,
}

/// What a new workspace is: an existing folder, or one hqc makes, `creating` and
/// `created_by_hqc` until the worker answers.
#[derive(Debug, Clone, Copy)]
pub enum Source<'a> {
    Dir,
    /// T45.
    Clone {
        url: &'a str,
        branch: Option<&'a str>,
    },
    /// T46.
    Worktree {
        origin: Uuid,
        branch: &'a str,
        new_branch: bool,
        /// SPEC 0.265.
        base: Option<&'a str>,
    },
}

pub enum WorkspaceInsert {
    Created(WorkspaceRow),
    /// The path equals, lies inside or contains this workspace of the same worker.
    Conflict(WorkspaceRow),
}

/// Adds a workspace unless it overlaps one of the same worker (SPEC §3 Workspace: a folder
/// belongs to one project). Additions per worker are serialized by an advisory lock, so two
/// concurrent requests cannot both pass the check. The project's first workspace becomes
/// its `default_workspace_id`.
pub async fn create_workspace(db: &PgPool, n: NewWorkspace<'_>) -> sqlx::Result<WorkspaceInsert> {
    let mut tx = db.begin().await?;
    let inserted = create_workspace_in(&mut tx, n).await?;
    if matches!(inserted, WorkspaceInsert::Created(_)) {
        tx.commit().await?;
    }
    Ok(inserted)
}

/// [`create_workspace`] inside the caller's transaction: a conflict writes nothing, a new
/// workspace is the caller's to commit.
pub async fn create_workspace_in(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    n: NewWorkspace<'_>,
) -> sqlx::Result<WorkspaceInsert> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1::text, 14))")
        .bind(n.worker_id)
        .execute(&mut **tx)
        .await?;
    let existing: Vec<WorkspaceRow> = sqlx::query_as(&format!(
        "SELECT {WORKSPACE_COLS} FROM workspaces WHERE worker_id = $1 ORDER BY created_at, id"
    ))
    .bind(n.worker_id)
    .fetch_all(&mut **tx)
    .await?;
    if let Some(w) = existing.iter().find(|w| paths_overlap(&w.path, n.path)) {
        return Ok(WorkspaceInsert::Conflict(w.clone()));
    }
    let worker: Option<(Value, Value, Value)> =
        sqlx::query_as("SELECT env_bindings, capabilities, worktrees FROM workers WHERE id = $1")
            .bind(n.worker_id)
            .fetch_optional(&mut **tx)
            .await?;
    let (bindings, capabilities, known_worktrees) = worker.unwrap_or_default();
    let bindings = env_bindings(bindings);
    let (kind, url, branch, origin, new_branch, base) = match n.source {
        Source::Dir => ("dir", None, None, None, false, None),
        Source::Clone { url, branch } => ("clone", Some(url), branch, None, false, None),
        Source::Worktree {
            origin,
            branch,
            new_branch,
            base,
        } => (
            "worktree",
            None,
            Some(branch),
            Some(origin),
            new_branch,
            base,
        ),
    };
    let made = !matches!(n.source, Source::Dir);
    // A worker that runs a worktree in its origin's environment (SPEC §14, since 0.323): every
    // new workspace resolves by its worktrees as that worker does, a folder left of a worktree
    // whose record the hub kept included, and a new worktree joins them now (the worker records
    // it before `git worktree add`). Another worker resolves every folder by its path.
    let origin_path = origin
        .and_then(|o| existing.iter().find(|w| w.id == o))
        .map(|w| w.path.clone());
    let rule = worktree_origins(&capabilities);
    let environment = if rule {
        let mut known = worktrees(known_worktrees);
        if let Some(o) = &origin_path {
            known.retain(|w| w.path != n.path);
            known.push(hqc_proto::frame::WorktreeOrigin {
                path: n.path.to_string(),
                origin: o.clone(),
            });
        }
        hqc_proto::frame::resolve_environment(&bindings, &known, n.path).to_string()
    } else {
        hqc_proto::frame::environment_for(&bindings, n.path).to_string()
    };
    let row: WorkspaceRow = sqlx::query_as(&format!(
        "INSERT INTO workspaces (id, project_id, owner_id, worker_id, path, label, mirror_enabled,
            environment, kind, created_by_hqc, state, clone_url, branch, origin_workspace_id,
            new_branch, ephemeral, base)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17)
         RETURNING {WORKSPACE_COLS}"
    ))
    .bind(n.ephemeral.unwrap_or_else(new_id))
    .bind(n.project_id)
    .bind(n.owner_id)
    .bind(n.worker_id)
    .bind(n.path)
    .bind(n.label)
    .bind(n.mirror_enabled)
    .bind(&environment)
    .bind(kind)
    .bind(made)
    .bind(
        if made {
            WorkspaceState::Creating
        } else {
            WorkspaceState::Ready
        }
        .as_str(),
    )
    .bind(url)
    .bind(branch)
    .bind(origin)
    .bind(new_branch)
    .bind(n.ephemeral.is_some())
    .bind(base)
    .fetch_one(&mut **tx)
    .await?;
    sqlx::query(
        "UPDATE projects SET default_workspace_id = $2, updated_at = now()
         WHERE id = $1 AND default_workspace_id IS NULL",
    )
    .bind(n.project_id)
    .bind(row.id)
    .execute(&mut **tx)
    .await?;
    if let (true, Some(o)) = (rule, &origin_path) {
        set_worker_worktree(&mut **tx, n.worker_id, n.path, Some(o)).await?;
    }
    Ok(WorkspaceInsert::Created(row))
}

pub async fn set_workspace_label(db: &PgPool, id: Uuid, label: &str) -> sqlx::Result<WorkspaceRow> {
    sqlx::query_as(&format!(
        "UPDATE workspaces SET label = $2, updated_at = now() WHERE id = $1 RETURNING {WORKSPACE_COLS}"
    ))
    .bind(id)
    .bind(label)
    .fetch_one(db)
    .await
}

/// Sessions that are not archived in the workspace.
pub async fn live_sessions_in_workspace(db: &PgPool, id: Uuid) -> sqlx::Result<i64> {
    sqlx::query_scalar("SELECT count(*) FROM sessions WHERE workspace_id = $1 AND NOT archived")
        .bind(id)
        .fetch_one(db)
        .await
}

/// The sessions that work in the workspace, not archived, oldest first.
pub async fn live_session_ids_in_workspace(db: &PgPool, id: Uuid) -> sqlx::Result<Vec<Uuid>> {
    sqlx::query_scalar(
        "SELECT id FROM sessions WHERE workspace_id = $1 AND NOT archived ORDER BY created_at, id",
    )
    .bind(id)
    .fetch_all(db)
    .await
}

/// Worktree records made from the workspace (T46), in any state.
pub async fn worktrees_of(db: &PgPool, id: Uuid) -> sqlx::Result<i64> {
    sqlx::query_scalar("SELECT count(*) FROM workspaces WHERE origin_workspace_id = $1")
        .bind(id)
        .fetch_one(db)
        .await
}

pub enum WorkspaceDelete {
    Deleted,
    /// Sessions that are not archived still run there.
    InUse(i64),
    /// Worktrees of it still exist (T46).
    HasWorktrees(i64),
}

/// Deletes the record only; the folder is not touched (SPEC §13.2). Refused while a
/// session that is not archived uses it (archived ones lose their workspace) and while
/// worktrees of it exist. A default workspace is replaced by the project's oldest remaining
/// one.
pub async fn delete_workspace(db: &PgPool, ws: &WorkspaceRow) -> sqlx::Result<WorkspaceDelete> {
    let mut tx = db.begin().await?;
    // Serialized with new workspaces of the worker, so no worktree of it appears meanwhile.
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1::text, 14))")
        .bind(ws.worker_id)
        .execute(&mut *tx)
        .await?;
    let live: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM sessions WHERE workspace_id = $1 AND NOT archived",
    )
    .bind(ws.id)
    .fetch_one(&mut *tx)
    .await?;
    if live > 0 {
        return Ok(WorkspaceDelete::InUse(live));
    }
    let worktrees: i64 =
        sqlx::query_scalar("SELECT count(*) FROM workspaces WHERE origin_workspace_id = $1")
            .bind(ws.id)
            .fetch_one(&mut *tx)
            .await?;
    if worktrees > 0 {
        return Ok(WorkspaceDelete::HasWorktrees(worktrees));
    }
    sqlx::query("DELETE FROM workspaces WHERE id = $1")
        .bind(ws.id)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "UPDATE projects SET default_workspace_id = (
            SELECT id FROM workspaces WHERE project_id = $1 ORDER BY created_at, id LIMIT 1),
            updated_at = now()
         WHERE id = $1 AND default_workspace_id IS NULL",
    )
    .bind(ws.project_id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(WorkspaceDelete::Deleted)
}

// ---------------------------------------------------------------- sessions

#[derive(Debug, Clone, FromRow)]
pub struct SessionRow {
    pub id: Uuid,
    pub project_id: Uuid,
    pub owner_id: Uuid,
    pub workspace_id: Option<Uuid>,
    pub worker_id: Option<Uuid>,
    pub cwd: String,
    pub title: String,
    pub title_source: String,
    pub slug: String,
    pub auto_approve: bool,
    pub wake_on_send: bool,
    pub locked_by: String,
    pub last_seq: i64,
    pub archived: bool,
    /// When it was archived (T50); null for a live session and for one archived before
    /// migration `0026`.
    pub archived_at: Option<DateTime<Utc>>,
    pub runtime: String,
    pub acp_agent: Option<String>,
    pub model: Option<String>,
    /// Settings of the agent other than its model, category -> value (SPEC 0.281): a JSON
    /// object of strings.
    pub agent_config: Value,
    pub runtime_session_id: Option<String>,
    pub process_state: String,
    pub system_prompt: Option<String>,
    pub disallowed_tools: Value,
    pub start_failures: i32,
    pub turn_open: bool,
    pub last_turn_error: bool,
    pub start_sent: bool,
    /// The service session of `worker_id` (SPEC §10.2).
    pub system: bool,
    /// The last mirrored event written while VS Code was active (SPEC §9.3).
    pub vscode_active_at: Option<DateTime<Utc>>,
    /// `{entrypoint, status}` of a live process outside hqc holding the transcript open
    /// (SPEC §9.3), and since when.
    pub held_by: Option<Value>,
    pub vscode_held_at: Option<DateTime<Utc>>,
    /// The runtime's slash commands (`session.state.commands`, SPEC §5.4): a JSON array of
    /// names, since SPEC 0.162 of `{name, description?, argument_hint?}`.
    pub commands: Option<Value>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    /// The session whose `hqc_spawn` started this one (SPEC §3 Session); null when that
    /// session was deleted.
    pub spawned_by: Option<Uuid>,
    /// `ask` | `auto`: the mode hqc asks the worker for (T38); null — the worker's default.
    pub permission_mode: Option<String>,
    /// The mode the worker last reported (`session.state.permission_mode`).
    pub effective_permission_mode: Option<String>,
    /// The subagents the agent runs now (`session.state.subagents`).
    pub subagents: i32,
    /// The background tasks the runtime lists for the agent now
    /// (`session.state.background_tasks`).
    pub background_tasks: i32,
    /// The model provider the session runs on (SPEC §3 Provider, since 0.144); `None`: the
    /// runtime's own endpoint.
    pub provider_id: Option<Uuid>,
    /// The owner gave the agent their Chrome (SPEC 0.148).
    pub browser: bool,
    /// When the session was paused, then, once the hub itself stops the agent for the pause,
    /// when it did; a process that ends another way keeps the time of the pause (SPEC §17.3).
    /// Null while it is not paused.
    pub paused_at: Option<DateTime<Utc>>,
    /// `conversation` | `council`: the session is a room (SPEC §7.1.1).
    pub room_mode: Option<String>,
    /// The room this session is an agent of (SPEC §7.1.1).
    pub room_id: Option<Uuid>,
    /// The session that decides this one's permission requests (SPEC 0.300); no foreign key: a
    /// deleted approver stays here. The mode is `ask` while it is set.
    pub approver_id: Option<Uuid>,
    /// Started ahead for an open New session window and hidden until its first message
    /// ([`crate::prepared`]).
    pub prepared: bool,
}

const SESSION_COLS: &str = "s.id, s.project_id, s.owner_id, s.workspace_id, s.worker_id, s.cwd, \
    s.title, s.title_source, s.slug, s.auto_approve, s.wake_on_send, s.locked_by, s.last_seq, s.archived, s.archived_at, \
    s.runtime, s.acp_agent, s.model, s.agent_config, s.runtime_session_id, s.process_state, s.system_prompt, \
    s.disallowed_tools, s.start_failures, s.turn_open, s.last_turn_error, \
    s.start_sent, s.system, s.vscode_active_at, s.held_by, s.vscode_held_at, s.commands, s.created_at, \
    s.updated_at, s.spawned_by, s.permission_mode, s.effective_permission_mode, \
    s.subagents, s.background_tasks, s.provider_id, s.browser, s.paused_at, \
    s.room_mode, s.room_id, s.approver_id, s.prepared";

pub async fn session<'e>(
    db: impl sqlx::PgExecutor<'e>,
    id: Uuid,
) -> sqlx::Result<Option<SessionRow>> {
    sqlx::query_as(&format!(
        "SELECT {SESSION_COLS} FROM sessions s WHERE s.id = $1"
    ))
    .bind(id)
    .fetch_optional(db)
    .await
}

pub struct NewSession<'a> {
    pub project_id: Uuid,
    pub owner_id: Uuid,
    pub workspace_id: Option<Uuid>,
    pub worker_id: Option<Uuid>,
    pub cwd: &'a str,
    /// `None`: the default title "Session N", N = the session's number in the project (the
    /// service sessions of workers do not count, SPEC §10.2).
    pub title: Option<&'a str>,
    pub model: Option<&'a str>,
    pub auto_approve: bool,
    /// `None`: the worker's `[permissions] mode` (T38).
    pub permission_mode: Option<PermissionMode>,
}

/// What `hqc_spawn` records on the session it creates.
#[derive(Debug, Clone, Copy)]
pub struct Spawn {
    /// Derived from the call (`mcp::once_id`): a repeated call finds the session.
    pub id: Uuid,
    pub by: Uuid,
}

/// What an agent of a room records on its session (SPEC §7.1.1): the room, which is also its
/// `spawned_by`, and the system prompt its runtime gets.
#[derive(Debug, Clone, Copy)]
pub struct Member<'a> {
    pub room_id: Uuid,
    pub system_prompt: Option<&'a str>,
}

/// Creates the session with a slug unique in the project (SPEC §3 Session) and a
/// hub-assigned `runtime_session_id` for Claude Code (SPEC §8.1).
pub async fn create_session(db: &PgPool, n: NewSession<'_>) -> sqlx::Result<Uuid> {
    create_spawned_session(db, n, None, None, Naming::Next).await
}

/// How a new session is named.
#[derive(Debug, Clone, Copy)]
pub enum Naming {
    /// Its title, or "Session N" with N counted now.
    Next,
    /// "Session N" with the N chosen before the session, when its worktree's branch was named
    /// after the slug (T47, SPEC 0.265), unless it has a title.
    Number(i64),
    /// A hidden prepared session: no number yet, and a title and slug that cannot collide,
    /// its id. [`claim_prepared_session`] names it. Its provider is stored with the row, so
    /// that no failure after it leaves a session nobody holds.
    Prepared { provider_id: Option<Uuid> },
}

/// The title "Session N" and the base of its slug.
fn numbered_name(num: i64) -> (String, String) {
    (format!("Session {num}"), format!("session-{num}"))
}

/// The slugs to try for `base`, in order.
fn slugs(base: &str) -> impl Iterator<Item = String> + '_ {
    std::iter::once(base.to_string()).chain((2..).map(move |i| format!("{base}-{i}")))
}

/// [`create_session`], recording `hqc_spawn`'s [`Spawn`] or a room's [`Member`] when given. A
/// session with the spawn's id already there is a unique violation.
pub async fn create_spawned_session(
    db: &PgPool,
    n: NewSession<'_>,
    spawn: Option<Spawn>,
    member: Option<Member<'_>>,
    naming: Naming,
) -> sqlx::Result<Uuid> {
    let id = spawn.map_or_else(new_id, |s| s.id);
    let (title, source, base) = match (n.title, naming) {
        (_, Naming::Prepared { .. }) => (id.to_string(), TitleSource::Default, id.to_string()),
        (Some(t), _) => (t.to_string(), TitleSource::User, slugify(t)),
        (None, naming) => {
            let num = match naming {
                Naming::Number(num) => num,
                _ => next_session_number(db, n.project_id).await?,
            };
            let (title, base) = numbered_name(num);
            (title, TitleSource::Default, base)
        }
    };
    for slug in slugs(&base) {
        let r = sqlx::query(
            "INSERT INTO sessions (id, project_id, owner_id, workspace_id, worker_id, cwd, title, slug,
                model, auto_approve, runtime, runtime_session_id, title_source, spawned_by,
                permission_mode, system_prompt, room_id, prepared, provider_id)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, 'claude_code', $11, $12, $13, $14,
                $15, $16, $17, $18)
             ON CONFLICT (project_id, slug) DO NOTHING",
        )
        .bind(id)
        .bind(n.project_id)
        .bind(n.owner_id)
        .bind(n.workspace_id)
        .bind(n.worker_id)
        .bind(n.cwd)
        .bind(&title)
        .bind(&slug)
        .bind(n.model)
        .bind(n.auto_approve)
        .bind(Uuid::new_v4().to_string())
        .bind(source.as_str())
        .bind(spawn.map(|s| s.by).or(member.map(|m| m.room_id)))
        .bind(n.permission_mode.map(PermissionMode::as_str))
        .bind(member.and_then(|m| m.system_prompt))
        .bind(member.map(|m| m.room_id))
        .bind(matches!(naming, Naming::Prepared { .. }))
        .bind(match naming {
            Naming::Prepared { provider_id } => provider_id,
            _ => None,
        })
        .execute(db)
        .await?;
        if r.rows_affected() == 1 {
            return Ok(id);
        }
    }
    unreachable!()
}

/// The prepared session `id` becomes a session of the project's lists, created now and named
/// "Session N" with the next number; `false` when it is gone.
pub async fn claim_prepared_session(db: &PgPool, id: Uuid, project_id: Uuid) -> sqlx::Result<bool> {
    let (title, base) = numbered_name(next_session_number(db, project_id).await?);
    for slug in slugs(&base) {
        let r = sqlx::query(
            "UPDATE sessions SET prepared = false, title = $2, title_source = $3, slug = $4,
                created_at = now(), updated_at = now()
             WHERE id = $1 AND prepared",
        )
        .bind(id)
        .bind(&title)
        .bind(TitleSource::Default.as_str())
        .bind(&slug)
        .execute(db)
        .await;
        match r {
            Ok(r) => return Ok(r.rows_affected() == 1),
            Err(sqlx::Error::Database(e)) if e.is_unique_violation() => {}
            Err(e) => return Err(e),
        }
    }
    unreachable!()
}

/// Deletes every prepared session (SPEC §6: at the hub's start).
pub async fn delete_prepared_sessions(db: &PgPool) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM sessions WHERE prepared")
        .execute(db)
        .await?;
    Ok(())
}

/// Creates a room (SPEC §7.1.1): a session with no workspace, no worker and no agent
/// (`runtime: none`), titled `title`, or "Room N" with N and the slug `room-N` as for "Session
/// N". `spawn`, from `hqc_room`, gives the room's id and records the session that made it
/// (`spawned_by`).
pub async fn create_room(
    db: &PgPool,
    project_id: Uuid,
    owner_id: Uuid,
    title: Option<&str>,
    mode: RoomMode,
    spawn: Option<Spawn>,
) -> sqlx::Result<Uuid> {
    let (title, source, base) = match title {
        Some(t) => (t.to_string(), TitleSource::User, slugify(t)),
        None => {
            let num = next_session_number(db, project_id).await?;
            (
                format!("Room {num}"),
                TitleSource::Default,
                format!("room-{num}"),
            )
        }
    };
    for slug in slugs(&base) {
        let id = spawn.map_or_else(new_id, |s| s.id);
        let r = sqlx::query(
            "INSERT INTO sessions (id, project_id, owner_id, title, slug, runtime, title_source,
                room_mode, spawned_by)
             VALUES ($1, $2, $3, $4, $5, 'none', $6, $7, $8)
             ON CONFLICT (project_id, slug) DO NOTHING",
        )
        .bind(id)
        .bind(project_id)
        .bind(owner_id)
        .bind(&title)
        .bind(&slug)
        .bind(source.as_str())
        .bind(mode.as_str())
        .bind(spawn.map(|s| s.by))
        .execute(db)
        .await?;
        if r.rows_affected() == 1 {
            return Ok(id);
        }
    }
    unreachable!()
}

/// The agents of room `room` that are not archived, in the order they were created.
pub async fn room_members(db: &PgPool, room: Uuid) -> sqlx::Result<Vec<SessionRow>> {
    sqlx::query_as(&format!(
        "SELECT {SESSION_COLS} FROM sessions s WHERE s.room_id = $1 AND NOT s.archived
         ORDER BY s.created_at, s.id"
    ))
    .bind(room)
    .fetch_all(db)
    .await
}

/// Every agent of room `room`, archived ones too.
pub async fn room_agents(db: &PgPool, room: Uuid) -> sqlx::Result<Vec<SessionRow>> {
    sqlx::query_as(&format!(
        "SELECT {SESSION_COLS} FROM sessions s WHERE s.room_id = $1"
    ))
    .bind(room)
    .fetch_all(db)
    .await
}

/// N of the default title "Session N": the session's number in the project, the workers'
/// service sessions and the prepared ones left out (SPEC §3 Session).
pub async fn next_session_number(db: &PgPool, project_id: Uuid) -> sqlx::Result<i64> {
    sqlx::query_scalar(
        "SELECT count(*) + 1 FROM sessions
         WHERE project_id = $1 AND NOT system AND NOT prepared",
    )
    .bind(project_id)
    .fetch_one(db)
    .await
}

pub async fn sessions_of_owner(db: &PgPool, owner: Uuid) -> sqlx::Result<Vec<SessionRow>> {
    sqlx::query_as(&format!(
        "SELECT {SESSION_COLS} FROM sessions s WHERE s.owner_id = $1 ORDER BY s.updated_at DESC"
    ))
    .bind(owner)
    .fetch_all(db)
    .await
}

pub async fn sessions_of_project(db: &PgPool, project: Uuid) -> sqlx::Result<Vec<SessionRow>> {
    sqlx::query_as(&format!(
        "SELECT {SESSION_COLS} FROM sessions s WHERE s.project_id = $1 ORDER BY s.updated_at DESC"
    ))
    .bind(project)
    .fetch_all(db)
    .await
}

/// Every session of every project `owner` owns, the newest `updated_at` first: the union of
/// [`sessions_of_project`] over the owner's projects (`GET /api/sessions`).
pub async fn sessions_of_owned_projects(db: &PgPool, owner: Uuid) -> sqlx::Result<Vec<SessionRow>> {
    sqlx::query_as(&format!(
        "SELECT {SESSION_COLS} FROM sessions s JOIN projects p ON p.id = s.project_id
         WHERE p.owner_id = $1 ORDER BY s.updated_at DESC"
    ))
    .bind(owner)
    .fetch_all(db)
    .await
}

/// The sessions a project's list shows (T50): unarchived, neither a worker's service session
/// nor a prepared one, the newest first.
pub async fn live_session_ids(db: &PgPool, project: Uuid) -> sqlx::Result<Vec<Uuid>> {
    sqlx::query_scalar(
        "SELECT id FROM sessions WHERE project_id = $1 AND NOT archived AND NOT system
           AND NOT prepared
         ORDER BY created_at DESC, id DESC",
    )
    .bind(project)
    .fetch_all(db)
    .await
}

/// The user's order record of the project's list, as stored.
#[derive(Debug, Default, FromRow)]
pub struct SessionOrderRow {
    pub mode: String,
    pub session_ids: Vec<Uuid>,
    pub sections: sqlx::types::Json<Vec<SessionSection>>,
}

pub async fn session_order(
    db: &PgPool,
    user: Uuid,
    project: Uuid,
) -> sqlx::Result<Option<SessionOrderRow>> {
    sqlx::query_as(
        "SELECT mode, session_ids, sections FROM session_orders
         WHERE user_id = $1 AND project_id = $2",
    )
    .bind(user)
    .bind(project)
    .fetch_optional(db)
    .await
}

/// The project's archived sessions (the service sessions aside): they keep their section.
pub async fn archived_session_ids(db: &PgPool, project: Uuid) -> sqlx::Result<Vec<Uuid>> {
    sqlx::query_scalar("SELECT id FROM sessions WHERE project_id = $1 AND archived AND NOT system")
        .bind(project)
        .fetch_all(db)
        .await
}

/// Sets the mode, the order, the sections or any of them; a field left `None` keeps its
/// stored value.
pub async fn put_session_order(
    db: &PgPool,
    user: Uuid,
    project: Uuid,
    mode: Option<&str>,
    session_ids: Option<&[Uuid]>,
    sections: Option<&[SessionSection]>,
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO session_orders (user_id, project_id, mode, session_ids, sections)
         VALUES ($1, $2, COALESCE($3, 'state'), COALESCE($4, '{}'), COALESCE($5, '[]'::jsonb))
         ON CONFLICT (user_id, project_id) DO UPDATE SET
            mode = COALESCE($3, session_orders.mode),
            session_ids = COALESCE($4, session_orders.session_ids),
            sections = COALESCE($5, session_orders.sections),
            updated_at = now()",
    )
    .bind(user)
    .bind(project)
    .bind(mode)
    .bind(session_ids)
    .bind(sections.map(sqlx::types::Json))
    .execute(db)
    .await?;
    Ok(())
}

/// A session `hqc_spawn` started from `parent` in the same project goes into the owner's
/// section of `parent`, if it has one (SPEC §6); else it stays in none.
pub async fn place_in_section_of(
    db: &PgPool,
    owner: Uuid,
    project: Uuid,
    parent: Uuid,
    child: Uuid,
) -> sqlx::Result<()> {
    let mut tx = db.begin().await?;
    let row: Option<sqlx::types::Json<Vec<SessionSection>>> = sqlx::query_scalar(
        "SELECT sections FROM session_orders WHERE user_id = $1 AND project_id = $2 FOR UPDATE",
    )
    .bind(owner)
    .bind(project)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(sqlx::types::Json(mut sections)) = row else {
        return Ok(());
    };
    if sections.iter().any(|s| s.session_ids.contains(&child)) {
        return Ok(());
    }
    let Some(section) = sections
        .iter_mut()
        .find(|s| s.session_ids.contains(&parent))
    else {
        return Ok(());
    };
    section.session_ids.push(child);
    sqlx::query(
        "UPDATE session_orders SET sections = $3, updated_at = now()
         WHERE user_id = $1 AND project_id = $2",
    )
    .bind(owner)
    .bind(project)
    .bind(sqlx::types::Json(&sections))
    .execute(&mut *tx)
    .await?;
    tx.commit().await
}

/// Moves the session into `workspace` of `project` with `cwd` (SPEC §3 Session): its slug
/// stays if no other session of that project has it, else gets `-2`, `-3`, … A project it
/// left drops it from its saved session orders; one it stays in keeps its place.
pub async fn move_session(
    db: &PgPool,
    s: &SessionRow,
    project: Uuid,
    workspace: Uuid,
    cwd: &str,
) -> sqlx::Result<()> {
    let mut tx = db.begin().await?;
    move_session_in(&mut tx, s, project, workspace, cwd).await?;
    tx.commit().await
}

/// [`move_session`] inside the caller's transaction; returns the slug the session has now.
pub async fn move_session_in(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    s: &SessionRow,
    project: Uuid,
    workspace: Uuid,
    cwd: &str,
) -> sqlx::Result<String> {
    let mut slug = s.slug.clone();
    for i in 2.. {
        let taken: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM sessions WHERE project_id = $1 AND slug = $2 AND id <> $3)",
        )
        .bind(project)
        .bind(&slug)
        .bind(s.id)
        .fetch_one(&mut **tx)
        .await?;
        if !taken {
            break;
        }
        slug = format!("{}-{i}", s.slug);
    }
    sqlx::query(
        "UPDATE sessions SET project_id = $2, workspace_id = $3, cwd = $5, slug = $4,
            updated_at = now()
         WHERE id = $1",
    )
    .bind(s.id)
    .bind(project)
    .bind(workspace)
    .bind(&slug)
    .bind(cwd)
    .execute(&mut **tx)
    .await?;
    if project != s.project_id {
        sqlx::query(
            "UPDATE session_orders SET session_ids = array_remove(session_ids, $1),
                sections = (
                    SELECT COALESCE(
                        jsonb_agg(
                            jsonb_set(e, '{session_ids}', (e -> 'session_ids') - $1::text)
                            ORDER BY n
                        ),
                        '[]'::jsonb
                    )
                    FROM jsonb_array_elements(sections) WITH ORDINALITY AS x (e, n)
                )
             WHERE project_id = $2",
        )
        .bind(s.id)
        .bind(s.project_id)
        .execute(&mut **tx)
        .await?;
    }
    Ok(slug)
}

/// Session `id` locked for the caller's transaction; `None` when it is gone.
pub async fn lock_session_in(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    id: Uuid,
) -> sqlx::Result<Option<SessionRow>> {
    sqlx::query_as(&format!(
        "SELECT {SESSION_COLS} FROM sessions s WHERE s.id = $1 FOR UPDATE OF s"
    ))
    .bind(id)
    .fetch_optional(&mut **tx)
    .await
}

/// The session moves to worker `worker` (a move across machines, [`crate::transfers`]): what its
/// old worker's process reported is gone with it, its tokens too. `clear_pause`: the pause was
/// the move's own, and the session goes on.
pub async fn switch_worker_in(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    id: Uuid,
    worker: Uuid,
    clear_pause: bool,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE sessions SET worker_id = $2, process_state = 'stopped', held_by = NULL,
            vscode_held_at = NULL, session_token_hash = NULL, prev_session_token_hash = NULL,
            subagents = 0, background_tasks = 0, commands = NULL,
            effective_permission_mode = NULL, turn_open = false,
            paused_at = CASE WHEN $3 THEN NULL ELSE paused_at END,
            pause_cut_turn = CASE WHEN $3 THEN false ELSE pause_cut_turn END,
            updated_at = now()
         WHERE id = $1",
    )
    .bind(id)
    .bind(worker)
    .bind(clear_pause)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// A title from the user (`PATCH`) or an agent's `hqc_rename`: the runtime's never replaces it.
pub async fn set_user_title(db: &PgPool, id: Uuid, title: &str) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE sessions SET title = $2, title_source = 'user', updated_at = now() WHERE id = $1",
    )
    .bind(id)
    .bind(title)
    .execute(db)
    .await?;
    Ok(())
}

/// The runtime's slash commands (`session.state.commands`, T27), since SPEC 0.162 with their
/// descriptions (`command_info`); written only when they changed, so a `session.state`
/// without a new list does not touch `updated_at`.
pub async fn set_commands(
    db: &PgPool,
    id: Uuid,
    commands: &[hqc_proto::frame::SlashCommand],
) -> sqlx::Result<()> {
    let v = serde_json::to_value(commands).unwrap_or(Value::Null);
    sqlx::query(
        "UPDATE sessions SET commands = $2
         WHERE id = $1 AND commands IS DISTINCT FROM $2",
    )
    .bind(id)
    .bind(v)
    .execute(db)
    .await?;
    Ok(())
}

/// The mode the worker reports the session's agent runs in (T38).
pub async fn set_effective_permission_mode(
    db: &PgPool,
    id: Uuid,
    mode: PermissionMode,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE sessions SET effective_permission_mode = $2
         WHERE id = $1 AND effective_permission_mode IS DISTINCT FROM $2",
    )
    .bind(id)
    .bind(mode.as_str())
    .execute(db)
    .await?;
    Ok(())
}

/// The subagents the worker reports the session's agent runs now; written only when the
/// count changed.
pub async fn set_subagents(db: &PgPool, id: Uuid, n: u32) -> sqlx::Result<()> {
    sqlx::query("UPDATE sessions SET subagents = $2 WHERE id = $1 AND subagents <> $2")
        .bind(id)
        .bind(i32::try_from(n).unwrap_or(i32::MAX))
        .execute(db)
        .await?;
    Ok(())
}

/// The background tasks the worker reports the runtime lists for the session's agent now;
/// written only when the count changed.
pub async fn set_background_tasks(db: &PgPool, id: Uuid, n: u32) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE sessions SET background_tasks = $2 WHERE id = $1 AND background_tasks <> $2",
    )
    .bind(id)
    .bind(i32::try_from(n).unwrap_or(i32::MAX))
    .execute(db)
    .await?;
    Ok(())
}

/// The mode hqc asks the worker for (T38, `PATCH /api/sessions/{id}`); it takes the session's
/// approver off (SPEC 0.300).
pub async fn set_permission_mode(db: &PgPool, id: Uuid, mode: PermissionMode) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE sessions SET permission_mode = $2, approver_id = NULL, updated_at = now()
         WHERE id = $1",
    )
    .bind(id)
    .bind(mode.as_str())
    .execute(db)
    .await?;
    Ok(())
}

/// The session's model (`PATCH /api/sessions/{id}`); `None` — the runtime's default.
pub async fn set_model(db: &PgPool, id: Uuid, model: Option<&str>) -> sqlx::Result<()> {
    sqlx::query("UPDATE sessions SET model = $2, updated_at = now() WHERE id = $1")
        .bind(id)
        .bind(model)
        .execute(db)
        .await?;
    Ok(())
}

/// The session's other agent settings (`PATCH /api/sessions/{id} {agent_config}`, SPEC 0.281).
pub async fn set_agent_config(
    db: &PgPool,
    id: Uuid,
    config: &std::collections::BTreeMap<String, String>,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE sessions SET agent_config = $2, updated_at = now() WHERE id = $1")
        .bind(id)
        .bind(serde_json::json!(config))
        .execute(db)
        .await?;
    Ok(())
}

/// A model provider of its owner (SPEC §3 Provider, since 0.144).
#[derive(Debug, Clone, FromRow)]
pub struct ProviderRow {
    pub id: Uuid,
    pub owner_id: Uuid,
    pub name: String,
    pub label: String,
    pub base_url: String,
    pub model: String,
    pub context_tokens: Option<i32>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl ProviderRow {
    /// What `session.start` carries.
    pub fn spec(&self) -> hqc_proto::frame::Provider {
        hqc_proto::frame::Provider {
            name: self.name.clone(),
            base_url: self.base_url.clone(),
            model: self.model.clone(),
            context_tokens: self.context_tokens.and_then(|n| u32::try_from(n).ok()),
        }
    }
}

/// A provider's fields as the owner writes them.
pub struct ProviderFields<'a> {
    pub name: &'a str,
    pub label: &'a str,
    pub base_url: &'a str,
    pub model: &'a str,
    pub context_tokens: Option<i32>,
}

pub async fn providers_of(db: &PgPool, owner: Uuid) -> sqlx::Result<Vec<ProviderRow>> {
    sqlx::query_as("SELECT * FROM providers WHERE owner_id = $1 ORDER BY label, name")
        .bind(owner)
        .fetch_all(db)
        .await
}

pub async fn provider_by_name(
    db: &PgPool,
    owner: Uuid,
    name: &str,
) -> sqlx::Result<Option<ProviderRow>> {
    sqlx::query_as("SELECT * FROM providers WHERE owner_id = $1 AND name = $2")
        .bind(owner)
        .bind(name)
        .fetch_optional(db)
        .await
}

pub async fn provider(db: &PgPool, id: Uuid) -> sqlx::Result<Option<ProviderRow>> {
    sqlx::query_as("SELECT * FROM providers WHERE id = $1")
        .bind(id)
        .fetch_optional(db)
        .await
}

/// `None`: the owner has a provider of this name already.
pub async fn insert_provider(
    db: &PgPool,
    owner: Uuid,
    f: &ProviderFields<'_>,
) -> sqlx::Result<Option<ProviderRow>> {
    sqlx::query_as(
        "INSERT INTO providers (id, owner_id, name, label, base_url, model, context_tokens)
         VALUES ($1, $2, $3, $4, $5, $6, $7) ON CONFLICT (owner_id, name) DO NOTHING
         RETURNING *",
    )
    .bind(new_id())
    .bind(owner)
    .bind(f.name)
    .bind(f.label)
    .bind(f.base_url)
    .bind(f.model)
    .bind(f.context_tokens)
    .fetch_optional(db)
    .await
}

/// `Ok(None)`: another provider of the owner has this name.
pub async fn update_provider(
    db: &PgPool,
    id: Uuid,
    f: &ProviderFields<'_>,
) -> sqlx::Result<Option<ProviderRow>> {
    let r = sqlx::query_as(
        "UPDATE providers SET name = $2, label = $3, base_url = $4, model = $5,
            context_tokens = $6, updated_at = now()
         WHERE id = $1 RETURNING *",
    )
    .bind(id)
    .bind(f.name)
    .bind(f.label)
    .bind(f.base_url)
    .bind(f.model)
    .bind(f.context_tokens)
    .fetch_optional(db)
    .await;
    match r {
        Err(sqlx::Error::Database(e)) if e.is_unique_violation() => Ok(None),
        r => r,
    }
}

/// `false`: sessions run on it.
pub async fn delete_provider(db: &PgPool, id: Uuid) -> sqlx::Result<bool> {
    let r = sqlx::query("DELETE FROM providers WHERE id = $1")
        .bind(id)
        .execute(db)
        .await;
    match r {
        Ok(_) => Ok(true),
        Err(sqlx::Error::Database(e)) if e.is_foreign_key_violation() => Ok(false),
        Err(e) => Err(e),
    }
}

/// The sessions that run on provider `id`.
pub async fn sessions_on_provider(db: &PgPool, id: Uuid) -> sqlx::Result<Vec<Uuid>> {
    sqlx::query_scalar("SELECT id FROM sessions WHERE provider_id = $1")
        .bind(id)
        .fetch_all(db)
        .await
}

/// The browser of session `id` on or off (SPEC 0.148).
pub async fn set_session_browser(db: &PgPool, id: Uuid, on: bool) -> sqlx::Result<()> {
    sqlx::query("UPDATE sessions SET browser = $2, updated_at = now() WHERE id = $1")
        .bind(id)
        .bind(on)
        .execute(db)
        .await?;
    Ok(())
}

pub async fn set_session_provider(
    db: &PgPool,
    id: Uuid,
    provider: Option<Uuid>,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE sessions SET provider_id = $2, updated_at = now() WHERE id = $1")
        .bind(id)
        .bind(provider)
        .execute(db)
        .await?;
    Ok(())
}

/// Makes a new session, before its first start, one of `runtime` (`acp` with its `agent`,
/// SPEC §8.2, or `codex`, §8.6): its `runtime_session_id` is the runtime's, reported once it
/// made its session or thread.
pub async fn set_runtime(
    db: &PgPool,
    id: Uuid,
    runtime: &str,
    agent: Option<&str>,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE sessions SET runtime = $2, acp_agent = $3, runtime_session_id = NULL,
            updated_at = now() WHERE id = $1",
    )
    .bind(id)
    .bind(runtime)
    .bind(agent)
    .execute(db)
    .await?;
    Ok(())
}

/// A title from the runtime (`session.state.title`), applied unless the user set one.
pub async fn set_runtime_title(db: &PgPool, id: Uuid, title: &str) -> sqlx::Result<bool> {
    let r = sqlx::query(
        "UPDATE sessions SET title = $2, title_source = 'runtime', updated_at = now()
         WHERE id = $1 AND title_source <> 'user' AND (title <> $2 OR title_source <> 'runtime')",
    )
    .bind(id)
    .bind(title)
    .execute(db)
    .await?;
    Ok(r.rows_affected() > 0)
}

/// A title the hub derived itself (T21, SPEC §3 Session): only over the default "Session N",
/// never over the user's or the runtime's. `false` if the session has another title by now.
pub async fn set_generated_title(db: &PgPool, id: Uuid, title: &str) -> sqlx::Result<bool> {
    let r = sqlx::query(
        "UPDATE sessions SET title = $2, title_source = 'runtime', updated_at = now()
         WHERE id = $1 AND title_source = 'default'",
    )
    .bind(id)
    .bind(title)
    .execute(db)
    .await?;
    Ok(r.rows_affected() > 0)
}

/// Text of the session's first event of `kind` (with `final: true` for `agent.message`).
pub async fn first_text(db: &PgPool, id: Uuid, kind: &str) -> sqlx::Result<Option<String>> {
    sqlx::query_scalar(
        "SELECT payload->>'text' FROM events
         WHERE session_id = $1 AND type = $2
           AND ($2 <> 'agent.message' OR payload->>'final' = 'true')
           AND coalesce(payload->>'text', '') <> ''
           AND delivery IS DISTINCT FROM 'withdrawn'
         ORDER BY seq LIMIT 1",
    )
    .bind(id)
    .bind(kind)
    .fetch_optional(db)
    .await
}

/// The session's inbox folders on the worker (`session.cleanup`, T21): those of its
/// `user.message` and `peer.message` events that carried artifacts (T41: a buffered message's
/// files have a folder of their own), and those of the replies with files to its asks, named
/// by the ask's `request_id` (T41).
pub async fn inbox_events(db: &PgPool, id: Uuid) -> sqlx::Result<Vec<Uuid>> {
    let mut ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT event_id FROM events
         WHERE session_id = $1 AND type IN ('user.message', 'peer.message')
           AND jsonb_typeof(payload->'artifact_ids') = 'array'
           AND jsonb_array_length(payload->'artifact_ids') > 0
         ORDER BY seq",
    )
    .bind(id)
    .fetch_all(db)
    .await?;
    let asks: Vec<String> = sqlx::query_scalar(
        "SELECT request_id FROM pending_requests
         WHERE session_id = $1 AND kind = 'ask'
           AND jsonb_typeof(result->'payload'->'result'->'files') = 'array'
         ORDER BY closed_at",
    )
    .bind(id)
    .fetch_all(db)
    .await?;
    // The worker names the folder by its call's id, a uuid.
    ids.extend(asks.iter().filter_map(|r| r.parse::<Uuid>().ok()));
    Ok(ids)
}

pub fn slugify(title: &str) -> String {
    slugify_or(title, "session")
}

/// Lowercase ASCII letters and digits joined by `-`, at most ~48 characters; `fallback`
/// when nothing is left (a title in Cyrillic, say).
pub fn slugify_or(title: &str, fallback: &str) -> String {
    let mut s = String::new();
    for c in title.chars() {
        if c.is_ascii_alphanumeric() {
            s.push(c.to_ascii_lowercase());
        } else if !s.is_empty() && !s.ends_with('-') {
            s.push('-');
        }
        if s.len() >= 48 {
            break;
        }
    }
    let s = s.trim_end_matches('-').to_string();
    if s.is_empty() {
        fallback.into()
    } else {
        s
    }
}

pub async fn sessions_of_worker(db: &PgPool, worker_id: Uuid) -> sqlx::Result<Vec<Uuid>> {
    sqlx::query_scalar("SELECT id FROM sessions WHERE worker_id = $1")
        .bind(worker_id)
        .fetch_all(db)
        .await
}

/// What a worker restart may have taken from its sessions (#220): each live session of the
/// worker, neither a room, a paused one nor its service session, whose turn was open, whose agent
/// had background work or subagents, or that is in `live` (a kept list of what its agent runs or
/// armed); with those three facts.
pub async fn sessions_busy_at_restart(
    db: &PgPool,
    worker_id: Uuid,
    live: &[Uuid],
) -> sqlx::Result<Vec<(Uuid, bool, i32, i32)>> {
    sqlx::query_as(
        "SELECT id, turn_open, background_tasks, subagents FROM sessions
         WHERE worker_id = $1 AND NOT archived AND NOT system AND room_mode IS NULL
           AND paused_at IS NULL
           AND (turn_open OR background_tasks > 0 OR subagents > 0 OR id = ANY($2))",
    )
    .bind(worker_id)
    .bind(live)
    .fetch_all(db)
    .await
}

/// Sessions of the worker with input waiting for delivery (SPEC §5.2: re-sent after `hello`).
pub async fn sessions_with_pending_input(db: &PgPool, worker_id: Uuid) -> sqlx::Result<Vec<Uuid>> {
    sqlx::query_scalar(
        "SELECT s.id FROM sessions s WHERE s.worker_id = $1 AND NOT s.archived
           AND EXISTS (SELECT 1 FROM events e WHERE e.session_id = s.id AND e.delivery = 'pending')
         ORDER BY s.id",
    )
    .bind(worker_id)
    .fetch_all(db)
    .await
}

/// Paused sessions of the worker with no turn running whose process it last reported alive:
/// the kill of their pause may have been lost (SPEC §17.3).
pub async fn paused_sessions_to_stop(db: &PgPool, worker_id: Uuid) -> sqlx::Result<Vec<Uuid>> {
    sqlx::query_scalar(
        "SELECT id FROM sessions WHERE worker_id = $1 AND paused_at IS NOT NULL
           AND NOT turn_open AND process_state <> 'stopped'
         ORDER BY id",
    )
    .bind(worker_id)
    .fetch_all(db)
    .await
}

/// Paused sessions of the worker whose turn still runs in a process it last reported alive:
/// the stop of their pause may have been lost (SPEC §17.3).
pub async fn paused_turns_to_stop(db: &PgPool, worker_id: Uuid) -> sqlx::Result<Vec<Uuid>> {
    sqlx::query_scalar(
        "SELECT id FROM sessions WHERE worker_id = $1 AND paused_at IS NOT NULL
           AND turn_open AND process_state <> 'stopped'
         ORDER BY id",
    )
    .bind(worker_id)
    .fetch_all(db)
    .await
}

/// Sessions that get `session.start` (`mode: resume`) after a reconnect: pending input, an
/// open approval / clarify, or an answer the worker has not acknowledged (SPEC §5.2).
pub async fn sessions_to_restart(db: &PgPool, worker_id: Uuid) -> sqlx::Result<Vec<Uuid>> {
    sqlx::query_scalar(
        "SELECT s.id FROM sessions s WHERE s.worker_id = $1 AND NOT s.archived
           AND s.locked_by <> 'vscode'
           AND (EXISTS (SELECT 1 FROM events e WHERE e.session_id = s.id AND e.delivery = 'pending')
             OR EXISTS (SELECT 1 FROM pending_requests p WHERE p.session_id = s.id
                          AND p.kind IN ('approval', 'clarify')
                          AND (p.closed_at IS NULL
                               OR (p.result IS NOT NULL AND p.result_delivered_at IS NULL))))
         ORDER BY s.id",
    )
    .bind(worker_id)
    .fetch_all(db)
    .await
}

/// Marks that `session.start` was sent; returns whether one had been sent before (SPEC §5.3).
pub async fn mark_start_sent(db: &PgPool, id: Uuid) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "WITH old AS (SELECT start_sent FROM sessions WHERE id = $1)
         UPDATE sessions SET start_sent = true WHERE id = $1
         RETURNING (SELECT start_sent FROM old)",
    )
    .bind(id)
    .fetch_one(db)
    .await
}

/// A new token for the session's next `session.start`; the one before stays valid for the
/// `mcp.call`s already on their way (SPEC §5.2).
pub async fn set_session_token_hash(db: &PgPool, id: Uuid, hash: &str) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE sessions SET prev_session_token_hash = session_token_hash, session_token_hash = $2
         WHERE id = $1",
    )
    .bind(id)
    .bind(hash)
    .execute(db)
    .await?;
    Ok(())
}

/// The session of `worker_id` whose latest or previous token hashes to `hash` (SPEC §5.2,
/// `mcp.call`); the service session has no agent and never matches.
pub async fn session_by_token_hash(
    db: &PgPool,
    worker_id: Uuid,
    hash: &str,
) -> sqlx::Result<Option<SessionRow>> {
    sqlx::query_as(&format!(
        "SELECT {SESSION_COLS} FROM sessions s
         WHERE (s.session_token_hash = $2 OR s.prev_session_token_hash = $2)
           AND s.worker_id = $1 AND NOT s.system"
    ))
    .bind(worker_id)
    .bind(hash)
    .fetch_optional(db)
    .await
}

pub async fn bump_start_failures(db: &PgPool, id: Uuid) -> sqlx::Result<i32> {
    sqlx::query_scalar(
        "UPDATE sessions SET start_failures = start_failures + 1, updated_at = now()
         WHERE id = $1 RETURNING start_failures",
    )
    .bind(id)
    .fetch_one(db)
    .await
}

pub async fn reset_start_failures(db: &PgPool, id: Uuid) -> sqlx::Result<()> {
    sqlx::query("UPDATE sessions SET start_failures = 0 WHERE id = $1 AND start_failures <> 0")
        .bind(id)
        .execute(db)
        .await?;
    Ok(())
}

pub async fn set_turn(db: &PgPool, id: Uuid, open: bool, error: bool) -> sqlx::Result<()> {
    sqlx::query("UPDATE sessions SET turn_open = $2, last_turn_error = $3, updated_at = now() WHERE id = $1")
        .bind(id)
        .bind(open)
        .bind(error)
        .execute(db)
        .await?;
    Ok(())
}

pub async fn clear_turn_error(db: &PgPool, id: Uuid) -> sqlx::Result<()> {
    sqlx::query("UPDATE sessions SET last_turn_error = false WHERE id = $1 AND last_turn_error")
        .bind(id)
        .execute(db)
        .await?;
    Ok(())
}

/// A session has an input that failed and no later input reached the agent after it, so it is
/// in `error` (SPEC §17.1). Once a later input is delivered the owner has gone on: the failed
/// one stays for Retry but no longer keeps the session in `error`. Over the alias `s`.
pub const UNANSWERED_FAILED_INPUT: &str = "EXISTS (SELECT 1 FROM events e WHERE e.session_id = s.id
    AND e.delivery = 'failed'
    AND NOT EXISTS (SELECT 1 FROM events l WHERE l.session_id = s.id AND l.delivery = 'delivered'
                    AND l.seq > e.seq))";

/// Sessions whose computed state is `running` apart from worker presence (SPEC §17.1): a
/// turn is open and nothing ranks above it. The caller checks that the worker is online.
/// A session waiting for the answer to its `hqc_ask` or for the owner's answer to its
/// `hqc_move` or to a move after its transcript is not silent but waiting, and is left out
/// too (SPEC §7, §7.1, §9.2, §17.3).
pub async fn running_turns(db: &PgPool) -> sqlx::Result<Vec<(Uuid, Option<Uuid>)>> {
    sqlx::query_as(&format!(
        "SELECT s.id, s.worker_id FROM sessions s
         WHERE s.turn_open AND NOT s.archived AND NOT s.last_turn_error AND s.locked_by <> 'vscode'
           AND NOT EXISTS (SELECT 1 FROM pending_requests p WHERE p.session_id = s.id
                           AND p.closed_at IS NULL
                           AND p.kind IN ('approval', 'clarify', 'ask', 'move', 'secret', 'follow', 'publish', 'card', 'api'))
           AND NOT {UNANSWERED_FAILED_INPUT}",
    ))
    .fetch_all(db)
    .await
}

/// The final `agent.message` answering input `input_id` is stored already.
pub async fn turn_answered(db: &PgPool, session_id: Uuid, input_id: Uuid) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM events WHERE session_id = $1 AND type = 'agent.message'
            AND payload->>'final' = 'true' AND payload->>'in_reply_to' = $2)",
    )
    .bind(session_id)
    .bind(input_id.to_string())
    .fetch_one(db)
    .await
}

/// A worker's `session.state`. When the runtime goes on in another transcript (`/clear`,
/// SPEC §8.1), the events the session has so far keep the one they were written in as
/// `origin_runtime`: a fork before one of them cuts that transcript (SPEC §6).
/// `updated_at`, which orders the session lists (SPEC §5.4, §6), moves only when
/// `process_state`, `locked_by` or `runtime_session_id` changes: a repeat, such as the
/// `session.state` the worker sends again after `hello`, keeps it.
pub async fn set_process_state(
    db: &PgPool,
    id: Uuid,
    process_state: &str,
    runtime_session_id: Option<&str>,
    locked_by: &str,
) -> sqlx::Result<()> {
    let mut tx = db.begin().await?;
    if let Some(new) = runtime_session_id {
        sqlx::query(
            "UPDATE events e SET origin_runtime = s.runtime_session_id FROM sessions s
             WHERE s.id = $1 AND e.session_id = $1 AND e.origin_runtime IS NULL
               AND s.runtime_session_id <> '' AND s.runtime_session_id <> $2",
        )
        .bind(id)
        .bind(new)
        .execute(&mut *tx)
        .await?;
    }
    sqlx::query(
        "UPDATE sessions SET process_state = $2,
            runtime_session_id = COALESCE($3, runtime_session_id), locked_by = $4,
            vscode_active_at = CASE WHEN $4 = 'vscode' AND locked_by <> 'vscode'
                THEN now() ELSE vscode_active_at END,
            updated_at = CASE WHEN process_state <> $2 OR locked_by <> $4
                    OR runtime_session_id IS DISTINCT FROM COALESCE($3, runtime_session_id)
                THEN now() ELSE updated_at END
         WHERE id = $1",
    )
    .bind(id)
    .bind(process_state)
    .bind(runtime_session_id)
    .bind(locked_by)
    .execute(&mut *tx)
    .await?;
    tx.commit().await
}

// ---------------------------------------------------------------- mirror (SPEC §9)

/// The session of transcript `runtime_session_id` on this worker.
pub async fn session_by_runtime(
    db: &PgPool,
    worker_id: Uuid,
    runtime_session_id: &str,
) -> sqlx::Result<Option<SessionRow>> {
    sqlx::query_as(&format!(
        "SELECT {SESSION_COLS} FROM sessions s
         WHERE s.worker_id = $1 AND s.runtime_session_id = $2
         ORDER BY s.created_at LIMIT 1"
    ))
    .bind(worker_id)
    .bind(runtime_session_id)
    .fetch_optional(db)
    .await
}

/// A session other than `except` of transcript `runtime_session_id` on this worker.
pub async fn other_session_by_runtime(
    db: &PgPool,
    worker_id: Uuid,
    runtime_session_id: &str,
    except: Uuid,
) -> sqlx::Result<Option<SessionRow>> {
    sqlx::query_as(&format!(
        "SELECT {SESSION_COLS} FROM sessions s
         WHERE s.worker_id = $1 AND s.runtime_session_id = $2 AND s.id <> $3
         ORDER BY s.created_at LIMIT 1"
    ))
    .bind(worker_id)
    .bind(runtime_session_id)
    .bind(except)
    .fetch_optional(db)
    .await
}

pub async fn workspace_by_path(
    db: &PgPool,
    worker_id: Uuid,
    path: &str,
) -> sqlx::Result<Option<WorkspaceRow>> {
    sqlx::query_as(&format!(
        "SELECT {WORKSPACE_COLS} FROM workspaces WHERE worker_id = $1 AND path = $2"
    ))
    .bind(worker_id)
    .bind(path)
    .fetch_optional(db)
    .await
}

pub async fn mirrored_workspaces(db: &PgPool, worker_id: Uuid) -> sqlx::Result<Vec<WorkspaceRow>> {
    sqlx::query_as(&format!(
        "SELECT {WORKSPACE_COLS} FROM workspaces WHERE worker_id = $1 AND mirror_enabled
         AND state = 'ready' ORDER BY created_at, id"
    ))
    .bind(worker_id)
    .fetch_all(db)
    .await
}

pub async fn set_workspace_mirror(db: &PgPool, id: Uuid, on: bool) -> sqlx::Result<WorkspaceRow> {
    sqlx::query_as(&format!(
        "UPDATE workspaces SET mirror_enabled = $2, updated_at = now() WHERE id = $1
         RETURNING {WORKSPACE_COLS}"
    ))
    .bind(id)
    .bind(on)
    .fetch_one(db)
    .await
}

/// Most sessions one `mirror.set` lists (the most recently active first), so that the frame
/// stays well under the WebSocket message limit (SPEC §20).
pub const MAX_MIRROR_SINCE: i64 = 5000;

/// `mirror.set.sessions` (T21, SPEC §9.1): the workspace's sessions with a transcript and the
/// time of the last event the hub has of each.
pub async fn mirror_since(
    db: &PgPool,
    workspace_id: Uuid,
) -> sqlx::Result<Vec<(String, DateTime<Utc>)>> {
    sqlx::query_as(
        "SELECT s.runtime_session_id, max(e.ts) AS since FROM sessions s
         JOIN events e ON e.session_id = s.id
         WHERE s.workspace_id = $1 AND s.runtime_session_id IS NOT NULL AND NOT s.system
         GROUP BY s.runtime_session_id ORDER BY since DESC LIMIT $2",
    )
    .bind(workspace_id)
    .bind(MAX_MIRROR_SINCE)
    .fetch_all(db)
    .await
}

/// The time of the session's newest event that is not `system` (most of those are the hub's own,
/// with its clock, not a record's); `None` without such events.
pub async fn newest_record_ts(
    db: &PgPool,
    session_id: Uuid,
) -> sqlx::Result<Option<DateTime<Utc>>> {
    sqlx::query_scalar("SELECT max(ts) FROM events WHERE session_id = $1 AND type <> 'system'")
        .bind(session_id)
        .fetch_one(db)
        .await
}

/// A session found by the mirror: it runs transcript `runtime_session_id`; `locked_by` and,
/// for a live transcript, `vscode_active_at` by SPEC §9.1.
pub async fn adopt_transcript(
    db: &PgPool,
    id: Uuid,
    runtime_session_id: &str,
    locked_by: &str,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE sessions SET runtime_session_id = $2, locked_by = $3, imported = true,
            vscode_active_at = CASE WHEN $3 = 'vscode' THEN now() END, updated_at = now()
         WHERE id = $1",
    )
    .bind(id)
    .bind(runtime_session_id)
    .bind(locked_by)
    .execute(db)
    .await?;
    Ok(())
}

/// Sessions the mirror created: of the worker in the last 24 h, and in the workspace in
/// total (SPEC §20).
pub async fn imported_counts(
    db: &PgPool,
    worker_id: Uuid,
    workspace_id: Uuid,
) -> sqlx::Result<(i64, i64)> {
    sqlx::query_as(
        "SELECT
            (SELECT count(*) FROM sessions WHERE imported AND worker_id = $1
                AND created_at > now() - interval '24 hours'),
            (SELECT count(*) FROM sessions WHERE imported AND workspace_id = $2)",
    )
    .bind(worker_id)
    .bind(workspace_id)
    .fetch_one(db)
    .await
}

/// `SET` clause for a new `locked_by` in `$2`: a session that becomes VS Code's gets
/// `vscode_active_at`, which takeover counts its 30 s from (SPEC §9.3).
const STAMP_VSCODE: &str = "vscode_active_at = CASE WHEN $2 = 'vscode' AND locked_by <> 'vscode'
    THEN now() ELSE vscode_active_at END";

pub async fn set_locked_by(db: &PgPool, id: Uuid, locked_by: &str) -> sqlx::Result<()> {
    sqlx::query(&format!(
        "UPDATE sessions SET locked_by = $2, {STAMP_VSCODE}, updated_at = now() WHERE id = $1"
    ))
    .bind(id)
    .bind(locked_by)
    .execute(db)
    .await?;
    Ok(())
}

/// The holder of the session's transcript (SPEC §9.3); `vscode_held_at` keeps the time the
/// transcript was first held.
pub async fn set_holder(db: &PgPool, id: Uuid, held_by: Option<&Value>) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE sessions SET held_by = $2,
            vscode_held_at = CASE WHEN $2::jsonb IS NULL THEN NULL
                                  ELSE COALESCE(vscode_held_at, now()) END,
            updated_at = now()
         WHERE id = $1",
    )
    .bind(id)
    .bind(held_by)
    .execute(db)
    .await?;
    Ok(())
}

/// On `hello` the worker reports its holders again; what it reported before is forgotten
/// (the lock stays). Returns the sessions that had a holder.
pub async fn forget_holders(db: &PgPool, worker_id: Uuid) -> sqlx::Result<Vec<Uuid>> {
    sqlx::query_scalar(
        "UPDATE sessions SET held_by = NULL, vscode_held_at = NULL
         WHERE worker_id = $1 AND held_by IS NOT NULL RETURNING id",
    )
    .bind(worker_id)
    .fetch_all(db)
    .await
}

/// The worker reads Claude Code's registry of live sessions
/// (`capabilities.claude_code.sessions_registry`, SPEC §5.4, §9.3).
pub async fn worker_has_registry(db: &PgPool, worker_id: Uuid) -> sqlx::Result<bool> {
    let v: Option<bool> = sqlx::query_scalar(
        "SELECT COALESCE((capabilities->'claude_code'->>'sessions_registry')::boolean, false)
         FROM workers WHERE id = $1",
    )
    .bind(worker_id)
    .fetch_optional(db)
    .await?;
    Ok(v.unwrap_or(false))
}

pub async fn touch_vscode(db: &PgPool, id: Uuid) -> sqlx::Result<()> {
    sqlx::query("UPDATE sessions SET vscode_active_at = now() WHERE id = $1")
        .bind(id)
        .execute(db)
        .await?;
    Ok(())
}

// ---------------------------------------------------------------- events

#[derive(Debug, Clone, FromRow)]
pub struct EventRow {
    pub event_id: Uuid,
    pub session_id: Uuid,
    pub seq: i64,
    pub ts: DateTime<Utc>,
    pub author: Value,
    #[sqlx(rename = "type")]
    pub kind: String,
    pub payload: Value,
    pub chain: Option<Value>,
    pub client_op_id: Option<String>,
    pub delivery: Option<String>,
    pub delivered_at: Option<DateTime<Utc>>,
}

pub(crate) const EVENT_COLS: &str = "event_id, session_id, seq, ts, author, type, payload, chain, \
    client_op_id, delivery, delivered_at";

impl EventRow {
    /// The event as clients get it (SPEC §3 Event): stored `author` and `payload` verbatim.
    pub fn to_json(&self) -> Value {
        let mut m = Map::new();
        m.insert(
            "session_id".into(),
            Value::String(self.session_id.to_string()),
        );
        m.insert("event_id".into(), Value::String(self.event_id.to_string()));
        m.insert("seq".into(), Value::from(self.seq));
        m.insert(
            "ts".into(),
            serde_json::to_value(self.ts).unwrap_or_default(),
        );
        m.insert("author".into(), self.author.clone());
        m.insert("type".into(), Value::String(self.kind.clone()));
        m.insert("payload".into(), self.payload.clone());
        if let Some(c) = &self.chain {
            m.insert("chain".into(), c.clone());
        }
        if let Some(c) = &self.client_op_id {
            m.insert("client_op_id".into(), Value::String(c.clone()));
        }
        if let Some(d) = &self.delivery {
            m.insert("delivery".into(), Value::String(d.clone()));
        }
        if let Some(t) = self.delivered_at {
            m.insert(
                "delivered_at".into(),
                serde_json::to_value(t).unwrap_or_default(),
            );
        }
        Value::Object(m)
    }
}

/// Events as clients get them ([`EventRow::to_json`]), a final `agent.message` that answered an
/// `hqc_ask` with `reply_delivered_at` once the asking worker acknowledged it (SPEC §6, T51).
pub async fn events_for_clients(db: &PgPool, rows: &[EventRow]) -> sqlx::Result<Vec<Value>> {
    let replies: Vec<String> = rows
        .iter()
        .filter(|r| {
            r.kind == "agent.message"
                && r.payload["final"] == Value::Bool(true)
                && r.payload["in_reply_to"].is_string()
        })
        .map(|r| r.event_id.to_string())
        .collect();
    let delivered: std::collections::HashMap<Uuid, DateTime<Utc>> = if replies.is_empty() {
        Default::default()
    } else {
        sqlx::query_as::<_, (Uuid, DateTime<Utc>)>(
            "SELECT (payload ->> 'reply_event_id')::uuid,
                    (payload ->> 'reply_delivered_at')::timestamptz
             FROM pending_requests
             WHERE kind = 'ask' AND payload ->> 'reply_event_id' = ANY($1)
               AND payload ? 'reply_delivered_at'",
        )
        .bind(&replies)
        .fetch_all(db)
        .await?
        .into_iter()
        .collect()
    };
    Ok(rows
        .iter()
        .map(|r| {
            let mut v = r.to_json();
            if let Some(t) = delivered.get(&r.event_id) {
                v["reply_delivered_at"] = serde_json::to_value(t).unwrap_or_default();
            }
            v
        })
        .collect())
}

#[derive(Debug, Clone)]
pub struct NewEvent {
    pub event_id: Uuid,
    pub session_id: Uuid,
    pub ts: DateTime<Utc>,
    pub author: Value,
    pub kind: String,
    pub payload: Value,
    pub chain: Option<Value>,
    pub client_op_id: Option<String>,
    pub delivery: Option<String>,
    pub delivered_at: Option<DateTime<Utc>>,
}

#[derive(Debug)]
pub enum Inserted {
    New(Box<EventRow>),
    /// Same `event_id` already stored (SPEC §5.2): its `seq`.
    Duplicate(i64),
    UnknownSession,
}

/// Whether `e` is the database refusing the data itself (it would fail the same way on every
/// retry) rather than the database being unreachable or busy: SQLSTATE classes 22 (data
/// exception: encoding, value out of range, string too long), 23 (integrity constraint) and
/// 54 (program limit: index row or value too big), or a value the driver could not encode.
pub fn is_data_error(e: &anyhow::Error) -> bool {
    e.chain()
        .filter_map(|c| c.downcast_ref::<sqlx::Error>())
        .any(|e| match e {
            sqlx::Error::Database(d) => d
                .code()
                .is_some_and(|c| c.starts_with("22") || c.starts_with("23") || c.starts_with("54")),
            sqlx::Error::Encode(_) => true,
            _ => false,
        })
}

/// Append an event, assigning the next `seq` of its session (SPEC §5.2). The session row
/// lock serializes appends per session; the unique `event_id` drops duplicates.
pub async fn insert_event(db: &PgPool, e: &NewEvent) -> sqlx::Result<Inserted> {
    Ok(insert(db, e, None, None)
        .await?
        .expect("an event that closes no request is never refused"))
}

/// Of `ids`, in their order, the events of `session_id` a `retraction` may hide (SPEC 0.179):
/// the agent's own replies, thinking, calls and results.
pub async fn retractable(db: &PgPool, session_id: Uuid, ids: &[Uuid]) -> sqlx::Result<Vec<Uuid>> {
    let found: Vec<Uuid> = sqlx::query_scalar(
        "SELECT event_id FROM events
         WHERE session_id = $1 AND event_id = ANY($2) AND author ->> 'kind' = 'agent'
           AND type IN ('agent.message', 'agent.thinking', 'tool.call', 'tool.result')",
    )
    .bind(session_id)
    .bind(ids)
    .fetch_all(db)
    .await?;
    Ok(ids
        .iter()
        .copied()
        .filter(|id| found.contains(id))
        .collect())
}

/// Whether the worker's `side.answer` `answer_id` to `question` may be stored (SPEC 0.232):
/// `question` is a `side.question` of `session_id` and no other answer to it is stored. The
/// answer itself, sent again after a lost `ack`, passes (it is a duplicate then).
pub async fn side_answer_wanted(
    db: &PgPool,
    session_id: Uuid,
    question: Uuid,
    answer_id: Uuid,
) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM events
                        WHERE session_id = $1 AND event_id = $2 AND type = 'side.question')
            AND NOT EXISTS (SELECT 1 FROM events
                            WHERE session_id = $1 AND type = 'side.answer'
                              AND payload ->> 'question' = $2::text AND event_id <> $3)",
    )
    .bind(session_id)
    .bind(question)
    .bind(answer_id)
    .fetch_one(db)
    .await
}

/// [`insert_event`] of an event that is read for `user` at once: the read cursor moves over
/// it in the same transaction, so an imported record costs one commit (SPEC §9.1).
pub async fn insert_event_read(db: &PgPool, e: &NewEvent, user: Uuid) -> sqlx::Result<Inserted> {
    Ok(insert(db, e, None, Some(user))
        .await?
        .expect("an event that closes no request is never refused"))
}

/// [`insert_event`] of a worker's cancel of its open request `request_id` of `kind`, closed
/// in the same transaction: the cancel is stored if and only if it closed the request (SPEC
/// §10.1). `None` when the request was not open and this cancel is not stored.
pub async fn insert_worker_cancel(
    db: &PgPool,
    e: &NewEvent,
    kind: &str,
    request_id: &str,
) -> sqlx::Result<Option<Inserted>> {
    insert(db, e, Some((kind, request_id)), None).await
}

async fn insert(
    db: &PgPool,
    e: &NewEvent,
    closes: Option<(&str, &str)>,
    read_by: Option<Uuid>,
) -> sqlx::Result<Option<Inserted>> {
    if let Some(seq) = existing_seq(db, e.event_id).await? {
        return Ok(Some(Inserted::Duplicate(seq)));
    }
    let mut tx = db.begin().await?;
    if let Some((kind, request_id)) = closes {
        let r = sqlx::query(
            "UPDATE pending_requests SET closed_at = now(), updated_at = now()
             WHERE session_id = $1 AND kind = $2 AND request_id = $3 AND closed_at IS NULL",
        )
        .bind(e.session_id)
        .bind(kind)
        .bind(request_id)
        .execute(&mut *tx)
        .await?;
        if r.rows_affected() == 0 {
            tx.rollback().await?;
            // The same cancel, sent again, may have closed it meanwhile.
            return Ok(existing_seq(db, e.event_id).await?.map(Inserted::Duplicate));
        }
    }
    match insert_event_in(&mut tx, e).await? {
        InsertedIn::New(row) => {
            if let Some(user) = read_by {
                set_read_cursor(&mut *tx, user, e.session_id, row.seq).await?;
            }
            tx.commit().await?;
            Ok(Some(Inserted::New(row)))
        }
        InsertedIn::UnknownSession => Ok(Some(Inserted::UnknownSession)),
        InsertedIn::Duplicate => {
            tx.rollback().await?;
            Ok(Some(
                existing_seq(db, e.event_id)
                    .await?
                    .map_or(Inserted::UnknownSession, Inserted::Duplicate),
            ))
        }
    }
}

/// What [`insert_event_in`] did.
pub enum InsertedIn {
    New(Box<EventRow>),
    /// The `event_id` is stored already: nothing was written, the caller rolls back.
    Duplicate,
    UnknownSession,
}

/// Appends `e` to its session inside the caller's transaction: the next `seq` and the row, which
/// the caller makes final by committing. Clients and side effects are told by the caller after
/// the commit ([`crate::events::after_store`]).
///
/// With the row, the agent's working time (`session_work`, what `GET /api/usage` reports),
/// measured between the events a turn is made of (`event_of_a_turn` in SQL): `user.message` and
/// `peer.message` other than quiet ones (`quiet`, or a `reaction` sent without a turn),
/// `agent.message`, `agent.thinking`, `tool.call`, `tool.result`, `usage`, `status`,
/// `approval.request`, `approval.response`, `approval.cancel`, `clarify.request`,
/// `clarify.response`, `clarify.cancel`, and `system task_notification`. Other events (a live
/// card's `script_call`, an `approval.handover`, ...) are skipped, as the new event and as the
/// previous one.
///
/// The time since the session's previous such event (at the highest lower `seq`) is booked to
/// the UTC hour of the new event's `ts`. It counts when the previous event is the session's own
/// (not one a fork copied), older by `ts` and not an `approval.request` or a `clarify.request`
/// (the agent waits for the owner). After a `usage` or a `status idle` the turn is over, and it
/// counts only up to 2 hours to a `system task_notification` (the agent's background work
/// ended); after any other up to 15 minutes (a longer silence is a crashed turn or a sleeping
/// machine). A session with no agent (`runtime = 'none'`: a room, a worker's service session)
/// has none, and a duplicate adds nothing. The migration that made the table filled it by the
/// same rule.
pub async fn insert_event_in(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    e: &NewEvent,
) -> sqlx::Result<InsertedIn> {
    // The line of a script's MCP call (SPEC 0.321) takes a `seq` but does not move the session in
    // the list, which sorts by `updated_at`: a card that calls every few seconds would pin it to
    // the top.
    let quiet = e.kind == "system" && e.payload["code"] == crate::events::SCRIPT_CALL;
    let Some((seq, has_agent)): Option<(i64, bool)> = sqlx::query_as(
        "UPDATE sessions SET last_seq = last_seq + 1,
             updated_at = CASE WHEN $2 THEN updated_at ELSE now() END
         WHERE id = $1 RETURNING last_seq, runtime <> 'none'",
    )
    .bind(e.session_id)
    .bind(quiet)
    .fetch_optional(&mut **tx)
    .await?
    else {
        return Ok(InsertedIn::UnknownSession);
    };
    // One statement: its parts see the events as they were before it, so the newest row of the
    // session is the previous event.
    let row = sqlx::query_as::<_, EventRow>(&format!(
        "WITH added AS (
             INSERT INTO events ({EVENT_COLS})
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
             ON CONFLICT (event_id) DO NOTHING RETURNING {EVENT_COLS}
         ), work AS (
             INSERT INTO session_work (session_id, hour, ms)
             SELECT a.session_id, date_trunc('hour', a.ts, 'UTC'),
                    (EXTRACT(EPOCH FROM a.ts - p.ts) * 1000)::bigint
             FROM added a
             CROSS JOIN LATERAL (
                 SELECT ts, type, payload, origin_id FROM events
                 WHERE session_id = a.session_id AND seq < a.seq
                   AND event_of_a_turn(type, payload)
                 ORDER BY seq DESC LIMIT 1
             ) AS p
             WHERE $12 AND event_of_a_turn(a.type, a.payload)
               AND p.origin_id IS NULL
               AND p.ts < a.ts
               AND p.type NOT IN ('approval.request', 'clarify.request')
               AND CASE WHEN p.type = 'usage'
                             OR (p.type = 'status' AND p.payload ->> 'state' = 'idle')
                        THEN a.type = 'system' AND a.ts - p.ts <= interval '2 hours'
                        ELSE a.ts - p.ts <= interval '15 minutes'
                   END
             ON CONFLICT (session_id, hour) DO UPDATE SET ms = session_work.ms + excluded.ms
         )
         SELECT {EVENT_COLS} FROM added"
    ))
    .bind(e.event_id)
    .bind(e.session_id)
    .bind(seq)
    .bind(e.ts)
    .bind(&e.author)
    .bind(&e.kind)
    .bind(&e.payload)
    .bind(&e.chain)
    .bind(&e.client_op_id)
    .bind(&e.delivery)
    .bind(e.delivered_at)
    .bind(has_agent)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(match row {
        Some(row) => InsertedIn::New(Box::new(row)),
        None => InsertedIn::Duplicate,
    })
}

pub async fn event(db: &PgPool, event_id: Uuid) -> sqlx::Result<Option<EventRow>> {
    sqlx::query_as(&format!(
        "SELECT {EVENT_COLS} FROM events WHERE event_id = $1"
    ))
    .bind(event_id)
    .fetch_optional(db)
    .await
}

pub(crate) async fn existing_seq(db: &PgPool, event_id: Uuid) -> sqlx::Result<Option<i64>> {
    sqlx::query_scalar("SELECT seq FROM events WHERE event_id = $1")
        .bind(event_id)
        .fetch_optional(db)
        .await
}

/// Whether session `session_id` has an event at `seq`: an owner's reaction can point into the
/// text of any event of the feed (SPEC 0.360).
pub async fn event_in_session(db: &PgPool, session_id: Uuid, seq: i64) -> sqlx::Result<bool> {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM events WHERE session_id = $1 AND seq = $2)")
        .bind(session_id)
        .bind(seq)
        .fetch_one(db)
        .await
}

pub async fn event_by_client_op(
    db: &PgPool,
    session_id: Uuid,
    client_op_id: &str,
) -> sqlx::Result<Option<EventRow>> {
    sqlx::query_as(&format!(
        "SELECT {EVENT_COLS} FROM events WHERE session_id = $1 AND client_op_id = $2"
    ))
    .bind(session_id)
    .bind(client_op_id)
    .fetch_optional(db)
    .await
}

pub async fn event_by_id(db: &PgPool, event_id: Uuid) -> sqlx::Result<Option<EventRow>> {
    sqlx::query_as(&format!(
        "SELECT {EVENT_COLS} FROM events WHERE event_id = $1"
    ))
    .bind(event_id)
    .fetch_optional(db)
    .await
}

/// The events with these ids, in no particular order.
pub async fn events_by_ids(db: &PgPool, ids: &[Uuid]) -> sqlx::Result<Vec<EventRow>> {
    sqlx::query_as(&format!(
        "SELECT {EVENT_COLS} FROM events WHERE event_id = ANY($1)"
    ))
    .bind(ids)
    .fetch_all(db)
    .await
}

/// Whether a read of a session's events returns the inputs the owner took back (`delivery`
/// `withdrawn`, SPEC 0.219). A client gets them: a device that missed the `delivery` frame
/// learns from the event itself that the message is gone, and its timeline hides it. What an
/// agent or a search reads leaves them out: they never reached the agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Withdrawn {
    Included,
    Excluded,
}

/// Events with `seq > after_seq`, oldest first.
pub async fn events_after(
    db: &PgPool,
    session_id: Uuid,
    after_seq: i64,
    limit: i64,
    withdrawn: Withdrawn,
) -> sqlx::Result<Vec<EventRow>> {
    sqlx::query_as(&format!(
        "SELECT {EVENT_COLS} FROM events WHERE session_id = $1 AND seq > $2
           AND ($4 OR delivery IS DISTINCT FROM 'withdrawn') ORDER BY seq LIMIT $3"
    ))
    .bind(session_id)
    .bind(after_seq)
    .bind(limit)
    .bind(withdrawn == Withdrawn::Included)
    .fetch_all(db)
    .await
}

/// The query of [`latest_tasks_event`]: the literal type lets it use the partial index
/// `events_tasks` (migration `0056`), which a bound type would not.
/// Its columns are [`EVENT_COLS`], written out because a `const` cannot format them in.
pub const LATEST_TASKS_EVENT: &str = "SELECT event_id, session_id, seq, ts, author, type, payload,
     chain, client_op_id, delivery, delivered_at
     FROM events WHERE session_id = $1 AND type = 'tasks' ORDER BY seq DESC LIMIT 1";

/// The session's newest `tasks` event, if it has one.
pub async fn latest_tasks_event(db: &PgPool, session_id: Uuid) -> sqlx::Result<Option<EventRow>> {
    sqlx::query_as(LATEST_TASKS_EVENT)
        .bind(session_id)
        .fetch_optional(db)
        .await
}

/// The query of [`own_messages`]; the literal type lets it use the partial index
/// `events_user_messages` (migration `0086`). The input route marks what the owner typed `human`.
/// A message from before that mark (SPEC 0.219) and one typed in VS Code have none: they are told
/// from what the hub itself writes as `user.message` by the marks of a schedule, a trigger and a
/// move, by the chain of an agent's call, and by the `[hqc` the hub's notes start with.
pub const OWN_MESSAGES: &str = "SELECT seq, ts, left(payload ->> 'text', $3) AS text,
       char_length(payload ->> 'text') > $3 AS cut
     FROM events
     WHERE session_id = $1 AND type = 'user.message' AND seq > $2
       AND author ->> 'kind' = 'user'
       AND delivery IS DISTINCT FROM 'withdrawn'
       AND NOT payload ? 'reaction'
       AND payload ->> 'text' ~ '\\S'
       AND (payload ? 'human'
            OR (chain IS NULL
                AND NOT payload ?| ARRAY['schedule_id', 'trigger_id', 'moved']
                AND NOT starts_with(payload ->> 'text', '[hqc')))
     ORDER BY seq";

/// The messages the owner wrote in the session with `seq > after_seq`, oldest first (SPEC §6
/// `own_messages`).
pub async fn own_messages(
    db: &PgPool,
    session_id: Uuid,
    after_seq: i64,
) -> sqlx::Result<Vec<hqc_proto::api::OwnMessage>> {
    let rows: Vec<(i64, DateTime<Utc>, String, bool)> = sqlx::query_as(OWN_MESSAGES)
        .bind(session_id)
        .bind(after_seq)
        .bind(hqc_proto::api::OWN_MESSAGE_CHARS)
        .fetch_all(db)
        .await?;
    Ok(rows
        .into_iter()
        .map(|(seq, ts, text, cut)| hqc_proto::api::OwnMessage { seq, ts, text, cut })
        .collect())
}

/// The last `limit` events with `seq < before_seq`, oldest first.
pub async fn events_before(
    db: &PgPool,
    session_id: Uuid,
    before_seq: i64,
    limit: i64,
    withdrawn: Withdrawn,
) -> sqlx::Result<Vec<EventRow>> {
    let mut v: Vec<EventRow> = sqlx::query_as(&format!(
        "SELECT {EVENT_COLS} FROM events WHERE session_id = $1 AND seq < $2
           AND ($4 OR delivery IS DISTINCT FROM 'withdrawn') ORDER BY seq DESC LIMIT $3"
    ))
    .bind(session_id)
    .bind(before_seq)
    .bind(limit)
    .bind(withdrawn == Withdrawn::Included)
    .fetch_all(db)
    .await?;
    v.reverse();
    Ok(v)
}

#[derive(Debug, Clone, FromRow)]
pub struct InputRow {
    pub event_id: Uuid,
    pub seq: i64,
    pub payload: Value,
    pub chain: Option<Value>,
    /// When it was first handed to a worker (SPEC 0.219); none for one never handed.
    pub handed_at: Option<DateTime<Utc>>,
}

/// `pending` input of a session in `seq` order (SPEC §5.2).
pub async fn pending_inputs(db: &PgPool, session_id: Uuid) -> sqlx::Result<Vec<InputRow>> {
    sqlx::query_as(
        "SELECT event_id, seq, payload, chain, handed_at FROM events
         WHERE session_id = $1 AND delivery = 'pending' ORDER BY seq",
    )
    .bind(session_id)
    .fetch_all(db)
    .await
}

/// The hub's notes after a permission mode switch (`payload.mode_note`, SPEC 0.363) of a
/// session that still wait for the agent, in `seq` order.
pub async fn waiting_mode_notes(db: &PgPool, session_id: Uuid) -> sqlx::Result<Vec<Uuid>> {
    sqlx::query_scalar(
        "SELECT event_id FROM events
         WHERE session_id = $1 AND type = 'user.message' AND delivery = 'pending'
           AND payload->>'mode_note' = 'true' ORDER BY seq",
    )
    .bind(session_id)
    .fetch_all(db)
    .await
}

/// Mark delivered; `None` if it was not pending (already delivered, failed, unknown).
/// `joined`: the worker took the input into the turn already running (SPEC §17.2). Kept on
/// the message as `payload.joined`, only on an input that may join (SPEC §17.2): a person's
/// message (a `user.message` that is not a run of a schedule or of a trigger), a room's input and a `send` or an
/// `hqc_ask` of another session (a `peer.message` of mode `send` or `ask`, no schedule). `quiet`: the worker wrote it
/// into the agent's history without a turn, at a Stop (SPEC 0.231); kept as `payload.quiet` on
/// any input. A joined or a quiet message gets `payload.joined_after`: the greatest `seq` of the
/// session's events that are not inputs, when it is past the message's own. The worker sends the
/// ack after the session's own records written before it, so that event is the last one the agent
/// made before it took the input, or Claude Code recorded the quiet line (SPEC §6).
pub async fn mark_delivered(
    db: &PgPool,
    event_id: Uuid,
    joined: bool,
    quiet: bool,
) -> sqlx::Result<Option<EventRow>> {
    // An input that may join (SPEC §17.2): no run of a schedule or of a trigger.
    const MAY_JOIN: &str = "((type = 'user.message' AND payload->'schedule_id' IS NULL
                              AND payload->'trigger_id' IS NULL)
                            OR (type = 'peer.message' AND (payload ? 'room'
                                OR (payload->>'mode' IN ('send', 'ask') AND payload->'schedule_id' IS NULL))))";
    sqlx::query_as(&format!(
        "UPDATE events SET delivery = 'delivered', delivered_at = now(),
           payload = CASE WHEN $2 AND {MAY_JOIN}
                          THEN jsonb_set(payload, '{{joined}}', 'true') ELSE payload END
             || CASE WHEN $3 THEN '{{\"quiet\": true}}'::jsonb ELSE '{{}}'::jsonb END
             || CASE WHEN $3 OR ($2 AND {MAY_JOIN})
                     THEN COALESCE((SELECT jsonb_build_object('joined_after', max(e.seq))
                                    FROM events e
                                    WHERE e.session_id = events.session_id
                                      AND e.type NOT IN ('user.message', 'peer.message')
                                      AND e.seq > events.seq
                                    HAVING max(e.seq) IS NOT NULL), '{{}}'::jsonb)
                     ELSE '{{}}'::jsonb END
         WHERE event_id = $1 AND delivery = 'pending' RETURNING {EVENT_COLS}"
    ))
    .bind(event_id)
    .bind(joined)
    .bind(quiet)
    .fetch_optional(db)
    .await
}

/// Move all input of a session from `from` to `to` delivery.
pub async fn move_inputs(
    db: &PgPool,
    session_id: Uuid,
    from: &str,
    to: &str,
) -> sqlx::Result<Vec<EventRow>> {
    sqlx::query_as(&format!(
        "UPDATE events SET delivery = $3 WHERE session_id = $1 AND delivery = $2 RETURNING {EVENT_COLS}"
    ))
    .bind(session_id)
    .bind(from)
    .bind(to)
    .fetch_all(db)
    .await
}

/// The owner took the input back before the agent took it (SPEC 0.219): `withdrawn`, which a
/// read for an agent or a search leaves out ([`Withdrawn`]); `None` if it was not pending.
/// `unhanded_only`: only an input the hub never handed to a worker (`handed_at` null): one
/// handed may be held by a worker, which has to say it let go of it first.
pub async fn mark_input_withdrawn(
    db: &PgPool,
    event_id: Uuid,
    unhanded_only: bool,
) -> sqlx::Result<Option<EventRow>> {
    sqlx::query_as(&format!(
        "UPDATE events SET delivery = 'withdrawn'
         WHERE event_id = $1 AND delivery = 'pending' AND (NOT $2 OR handed_at IS NULL)
         RETURNING {EVENT_COLS}"
    ))
    .bind(event_id)
    .bind(unhanded_only)
    .fetch_optional(db)
    .await
}

/// The hub is about to hand the pending input to a worker (SPEC 0.219): marks the first time
/// and says whether it may go. `false`: it is not pending any more (the owner took it back), so
/// it must not be sent. Marked before the frame goes, so a withdrawal on the hub alone, which
/// needs `handed_at` null, can never take back an input a worker may hold.
pub async fn mark_input_handed(db: &PgPool, event_id: Uuid) -> sqlx::Result<bool> {
    Ok(sqlx::query_scalar::<_, Uuid>(
        "UPDATE events SET handed_at = COALESCE(handed_at, now())
         WHERE event_id = $1 AND delivery = 'pending' RETURNING event_id",
    )
    .bind(event_id)
    .fetch_optional(db)
    .await?
    .is_some())
}

pub async fn mark_input_failed(db: &PgPool, event_id: Uuid) -> sqlx::Result<Option<EventRow>> {
    sqlx::query_as(&format!(
        "UPDATE events SET delivery = 'failed' WHERE event_id = $1 AND delivery = 'pending'
         RETURNING {EVENT_COLS}"
    ))
    .bind(event_id)
    .fetch_optional(db)
    .await
}

// ---------------------------------------------------------------- pending requests

#[derive(Debug, Clone, FromRow)]
pub struct PendingRow {
    pub id: Uuid,
    pub kind: String,
    pub session_id: Uuid,
    pub request_id: String,
    pub payload: Value,
    pub expires_at: Option<DateTime<Utc>>,
    pub worker_id: Option<Uuid>,
    pub result: Option<Value>,
    pub closed_at: Option<DateTime<Utc>>,
    /// The session the request is given to (SPEC 0.300); `None`: the owner's.
    pub approver_id: Option<Uuid>,
}

pub(crate) const PENDING_COLS: &str =
    "id, kind, session_id, request_id, payload, expires_at, worker_id, result, closed_at, approver_id";

/// What [`open_request_as`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Opened {
    /// A new open request.
    New,
    /// A request of this kind with this `request_id` exists already: a repeat.
    Repeat,
    /// An open request of another kind in the session has this `request_id`: none is opened.
    Taken,
}

/// What an MCP call is told when an open request of another kind in its session holds the id of
/// its call ([`Opened::Taken`]): the call ends at once, none waits for an answer it cannot get.
pub const REQUEST_ID_TAKEN: &str =
    "the request id of this call is held by another open request of this session";

/// Whether an open request of a kind other than `kind` in the session holds `request_id`: the
/// condition [`open_request_as`] refuses on, for a caller that must know before it acts.
pub async fn request_id_held_by_other_kind(
    db: &PgPool,
    kind: &str,
    session_id: Uuid,
    request_id: &str,
) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM pending_requests
             WHERE session_id = $1 AND request_id = $2 AND kind <> $3 AND closed_at IS NULL)",
    )
    .bind(session_id)
    .bind(request_id)
    .bind(kind)
    .fetch_one(db)
    .await
}

/// Stores an open request; `false` if one with the same `(session, kind, request_id)` exists,
/// or an open request of another kind in the session has this `request_id` ([`Opened`]).
pub async fn open_request(
    db: &PgPool,
    kind: &str,
    session_id: Uuid,
    request_id: &str,
    payload: &Value,
    expires_at: Option<DateTime<Utc>>,
    worker_id: Option<Uuid>,
) -> sqlx::Result<bool> {
    Ok(open_request_as(
        db, kind, session_id, request_id, payload, expires_at, worker_id,
    )
    .await?
        == Opened::New)
}

/// [`open_request`], saying why none was opened. An answer names its request by the id alone
/// (SPEC §10.1), so an open request's id is its session's alone: a request whose id an open
/// request of another kind holds is not opened, and the answer cannot land on that one. The
/// check and the insert are one statement under a lock of the session and the id.
pub async fn open_request_as(
    db: &PgPool,
    kind: &str,
    session_id: Uuid,
    request_id: &str,
    payload: &Value,
    expires_at: Option<DateTime<Utc>>,
    worker_id: Option<Uuid>,
) -> sqlx::Result<Opened> {
    open_request_for(
        db, kind, session_id, request_id, payload, expires_at, worker_id, None,
    )
    .await
}

/// [`open_request_as`] for a request given to session `approver_id` (SPEC 0.300); `None`: the
/// owner's.
#[allow(clippy::too_many_arguments)]
pub async fn open_request_for(
    db: &PgPool,
    kind: &str,
    session_id: Uuid,
    request_id: &str,
    payload: &Value,
    expires_at: Option<DateTime<Utc>>,
    worker_id: Option<Uuid>,
    approver_id: Option<Uuid>,
) -> sqlx::Result<Opened> {
    open_request_inner(
        db,
        kind,
        session_id,
        request_id,
        payload,
        expires_at,
        worker_id,
        approver_id,
        None,
    )
    .await
}

/// [`open_request_as`] for a request the session's `mode` lets run without an answer (`auto`,
/// `allow_all`): it is written closed, with the mark `allowed_by` that [`allowed_without_result`]
/// looks for, in the one statement, so a failure cannot leave it open with nobody to answer.
/// The mark says the mode allowed it, `mode:<mode>` (SPEC 0.314), not a person: the owner's id
/// is the mark [`close_allowed`] puts on a request the owner answered.
pub async fn open_request_allowed(
    db: &PgPool,
    kind: &str,
    session_id: Uuid,
    request_id: &str,
    payload: &Value,
    worker_id: Option<Uuid>,
    mode: PermissionMode,
) -> sqlx::Result<Opened> {
    open_request_inner(
        db,
        kind,
        session_id,
        request_id,
        payload,
        None,
        worker_id,
        None,
        Some(format!("mode:{}", mode.as_str())),
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn open_request_inner(
    db: &PgPool,
    kind: &str,
    session_id: Uuid,
    request_id: &str,
    payload: &Value,
    expires_at: Option<DateTime<Utc>>,
    worker_id: Option<Uuid>,
    approver_id: Option<Uuid>,
    allowed_by: Option<String>,
) -> sqlx::Result<Opened> {
    let mut tx = db.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1::text || '/' || $2, 0))")
        .bind(session_id)
        .bind(request_id)
        .execute(&mut *tx)
        .await?;
    let (taken, inserted): (bool, bool) = sqlx::query_as(
        "WITH taken AS (
             SELECT EXISTS (SELECT 1 FROM pending_requests
                 WHERE session_id = $3 AND request_id = $4 AND kind <> $2 AND closed_at IS NULL) AS t
         ), ins AS (
             INSERT INTO pending_requests (id, kind, session_id, request_id, payload, expires_at, worker_id, approver_id, closed_at)
             SELECT $1, $2, $3, $4,
                    CASE WHEN $9::text IS NULL THEN $5::jsonb
                         ELSE $5::jsonb || jsonb_build_object('allowed_by', $9::text) END,
                    $6, $7, $8,
                    CASE WHEN $9::text IS NULL THEN NULL ELSE now() END
             WHERE NOT (SELECT t FROM taken)
             ON CONFLICT (session_id, kind, request_id) DO NOTHING
             RETURNING 1
         )
         SELECT (SELECT t FROM taken), EXISTS (SELECT 1 FROM ins)",
    )
    .bind(new_id())
    .bind(kind)
    .bind(session_id)
    .bind(request_id)
    .bind(payload)
    .bind(expires_at)
    .bind(worker_id)
    .bind(approver_id)
    .bind(allowed_by)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(match (inserted, taken) {
        (true, _) => Opened::New,
        (false, true) => Opened::Taken,
        (false, false) => Opened::Repeat,
    })
}

pub async fn find_open_request(
    db: &PgPool,
    session_id: Uuid,
    request_id: &str,
) -> sqlx::Result<Option<PendingRow>> {
    sqlx::query_as(&format!(
        "SELECT {PENDING_COLS} FROM pending_requests
         WHERE session_id = $1 AND request_id = $2 AND closed_at IS NULL
           AND kind IN ('approval', 'clarify', 'worker_approval', 'move', 'secret', 'follow', 'publish', 'card', 'api')"
    ))
    .bind(session_id)
    .bind(request_id)
    .fetch_optional(db)
    .await
}

/// A request of `kind` with this `request_id` in the session, open or closed.
pub async fn request_by_id(
    db: &PgPool,
    session_id: Uuid,
    kind: &str,
    request_id: &str,
) -> sqlx::Result<Option<PendingRow>> {
    sqlx::query_as(&format!(
        "SELECT {PENDING_COLS} FROM pending_requests
         WHERE session_id = $1 AND kind = $2 AND request_id = $3"
    ))
    .bind(session_id)
    .bind(kind)
    .bind(request_id)
    .fetch_optional(db)
    .await
}

/// Answers to `worker.approval.request` the worker has not acknowledged (SPEC §10.2):
/// sent again after `hello`, since no `session.start` precedes them.
pub async fn undelivered_worker_results(
    db: &PgPool,
    worker_id: Uuid,
) -> sqlx::Result<Vec<PendingRow>> {
    sqlx::query_as(&format!(
        "SELECT {PENDING_COLS} FROM pending_requests
         WHERE kind = 'worker_approval' AND worker_id = $1
           AND result IS NOT NULL AND result_delivered_at IS NULL
         ORDER BY closed_at"
    ))
    .bind(worker_id)
    .fetch_all(db)
    .await
}

/// Open `worker_approval` requests of a worker (SPEC §20).
pub async fn open_worker_requests(db: &PgPool, worker_id: Uuid) -> sqlx::Result<i64> {
    sqlx::query_scalar(
        "SELECT count(*) FROM pending_requests
         WHERE kind = 'worker_approval' AND worker_id = $1 AND closed_at IS NULL",
    )
    .bind(worker_id)
    .fetch_one(db)
    .await
}

pub async fn request_exists(db: &PgPool, session_id: Uuid, request_id: &str) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM pending_requests WHERE session_id = $1 AND request_id = $2)",
    )
    .bind(session_id)
    .bind(request_id)
    .fetch_one(db)
    .await
}

/// Close an open request; `false` if someone closed it first (first answer wins, SPEC §10.1).
pub async fn close_request(db: &PgPool, id: Uuid, result: Option<&Value>) -> sqlx::Result<bool> {
    let r = sqlx::query(
        "UPDATE pending_requests SET closed_at = now(), result = $2, updated_at = now()
         WHERE id = $1 AND closed_at IS NULL",
    )
    .bind(id)
    .bind(result)
    .execute(db)
    .await?;
    Ok(r.rows_affected() > 0)
}

/// Close an open request that session `approver` answers (SPEC 0.300): open, given to it, and
/// the session still names it as its approver, so an answer cannot close a request handed to the
/// owner, one a change of mode took back or one that was cancelled; `false` then.
pub async fn close_request_by_approver(
    db: &PgPool,
    id: Uuid,
    approver: Uuid,
    result: &Value,
) -> sqlx::Result<bool> {
    let r = sqlx::query(
        "UPDATE pending_requests SET closed_at = now(), result = $3, updated_at = now()
         WHERE id = $1 AND closed_at IS NULL AND approver_id = $2
           AND (SELECT s.approver_id FROM sessions s WHERE s.id = session_id) = $2",
    )
    .bind(id)
    .bind(approver)
    .bind(result)
    .execute(db)
    .await?;
    Ok(r.rows_affected() > 0)
}

/// Give an open request from session `approver` back to the owner (SPEC 0.300): the row, handed
/// over; `None` if it is not open or not given to `approver` any more, so one hand-over happens
/// however many callers (a decision, the sweep, a change of mode) race for it.
pub async fn hand_over_request(
    db: &PgPool,
    id: Uuid,
    approver: Uuid,
) -> sqlx::Result<Option<PendingRow>> {
    sqlx::query_as(&format!(
        "UPDATE pending_requests SET approver_id = NULL, updated_at = now()
         WHERE id = $1 AND closed_at IS NULL AND approver_id = $2
         RETURNING {PENDING_COLS}"
    ))
    .bind(id)
    .bind(approver)
    .fetch_optional(db)
    .await
}

/// Open requests an approver has had for `secs` seconds already, counted from their opening.
pub async fn approver_timeouts(db: &PgPool, secs: i64) -> sqlx::Result<Vec<PendingRow>> {
    sqlx::query_as(&format!(
        "SELECT {PENDING_COLS} FROM pending_requests
         WHERE closed_at IS NULL AND approver_id IS NOT NULL AND kind = 'approval'
           AND created_at + make_interval(secs => $1) <= now()"
    ))
    .bind(secs as f64)
    .fetch_all(db)
    .await
}

/// Open requests given to an approver the session no longer names (the mode changed while the
/// request was being opened).
pub async fn approver_changed(db: &PgPool) -> sqlx::Result<Vec<PendingRow>> {
    sqlx::query_as(&format!(
        "SELECT {PENDING_COLS} FROM pending_requests p
         WHERE closed_at IS NULL AND approver_id IS NOT NULL AND kind = 'approval'
           AND approver_id IS DISTINCT FROM (SELECT s.approver_id FROM sessions s WHERE s.id = p.session_id)"
    ))
    .fetch_all(db)
    .await
}

/// Some session that is not archived gives its permission requests to `id` (SPEC 0.300).
pub async fn is_approver<'e>(db: impl sqlx::PgExecutor<'e>, id: Uuid) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM sessions WHERE approver_id = $1 AND NOT archived)",
    )
    .bind(id)
    .fetch_one(db)
    .await
}

/// The session's approver (SPEC 0.300); `Some` also sets the mode `ask`, which stays when it is
/// taken off.
pub async fn set_session_approver(
    db: &PgPool,
    id: Uuid,
    approver: Option<Uuid>,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE sessions SET approver_id = $2,
            permission_mode = CASE WHEN $2::uuid IS NULL THEN permission_mode ELSE 'ask' END,
            updated_at = now()
         WHERE id = $1",
    )
    .bind(id)
    .bind(approver)
    .execute(db)
    .await?;
    Ok(())
}

/// Close an open request the owner allowed (`move`, `publish`, `card`, `api`), without a result,
/// and mark it with the owner's id (`allowed_by` in its payload); `false` if someone closed it
/// first. The mark is what [`allowed_without_result`] looks for.
pub async fn close_allowed(db: &PgPool, id: Uuid, by: Uuid) -> sqlx::Result<bool> {
    let r = sqlx::query(
        "UPDATE pending_requests
         SET closed_at = now(), payload = payload || jsonb_build_object('allowed_by', $2::text),
             updated_at = now()
         WHERE id = $1 AND closed_at IS NULL",
    )
    .bind(id)
    .bind(by)
    .execute(db)
    .await?;
    Ok(r.rows_affected() > 0)
}

/// The result of a request closed without one, once it is known (an allowed `hqc_move`,
/// SPEC §7).
pub async fn set_request_result(db: &PgPool, id: Uuid, result: &Value) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE pending_requests SET result = $2, updated_at = now()
         WHERE id = $1 AND result IS NULL",
    )
    .bind(id)
    .bind(result)
    .execute(db)
    .await?;
    Ok(())
}

/// Requests of `kind` (`move`, `publish`, `card`, `api`) closed without a result that the owner
/// or the session's mode allowed: the request itself carries the mark [`close_allowed`] or
/// [`open_request_allowed`] puts on it (SPEC §7). The feed is not
/// consulted: a worker's own approval may reuse the request id of the call, and an
/// `approval.response` in the feed, the hub's own `auto` among them, proves nothing about this
/// request. A request a cancellation closed without a frame (`mcp.cancel`, a worker restart)
/// has no mark.
pub async fn allowed_without_result(db: &PgPool, kind: &str) -> sqlx::Result<Vec<PendingRow>> {
    sqlx::query_as(&format!(
        "SELECT {PENDING_COLS} FROM pending_requests p
         WHERE p.kind = $1 AND p.closed_at IS NOT NULL AND p.result IS NULL
           AND p.payload ? 'allowed_by'
         ORDER BY p.closed_at"
    ))
    .bind(kind)
    .fetch_all(db)
    .await
}

/// The session has an open request of `kind` (one card of a move after the transcript per
/// session, SPEC §9.2).
pub async fn has_open_request(db: &PgPool, session_id: Uuid, kind: &str) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM pending_requests
             WHERE session_id = $1 AND kind = $2 AND closed_at IS NULL)",
    )
    .bind(session_id)
    .bind(kind)
    .fetch_one(db)
    .await
}

pub async fn open_requests_of_session(
    db: &PgPool,
    session_id: Uuid,
) -> sqlx::Result<Vec<PendingRow>> {
    sqlx::query_as(&format!(
        "SELECT {PENDING_COLS} FROM pending_requests
         WHERE session_id = $1 AND closed_at IS NULL AND kind IN ('approval', 'clarify', 'move', 'secret', 'publish', 'card', 'api')"
    ))
    .bind(session_id)
    .fetch_all(db)
    .await
}

pub async fn open_requests_of_worker(
    db: &PgPool,
    worker_id: Uuid,
) -> sqlx::Result<Vec<PendingRow>> {
    sqlx::query_as(&format!(
        "SELECT {PENDING_COLS} FROM pending_requests p
         WHERE p.closed_at IS NULL AND p.kind IN ('approval', 'clarify', 'worker_approval', 'move', 'secret', 'publish', 'card', 'api')
           AND p.session_id IN (SELECT id FROM sessions WHERE worker_id = $1)"
    ))
    .bind(worker_id)
    .fetch_all(db)
    .await
}

pub async fn expired_requests(db: &PgPool) -> sqlx::Result<Vec<PendingRow>> {
    sqlx::query_as(&format!(
        "SELECT {PENDING_COLS} FROM pending_requests
         WHERE closed_at IS NULL AND expires_at IS NOT NULL AND expires_at <= now()
           AND kind IN ('approval', 'clarify', 'worker_approval')"
    ))
    .fetch_all(db)
    .await
}

/// Results (answers, hub cancellations) not yet acknowledged by the worker.
pub async fn undelivered_results(db: &PgPool, worker_id: Uuid) -> sqlx::Result<Vec<PendingRow>> {
    sqlx::query_as(&format!(
        "SELECT {PENDING_COLS} FROM pending_requests p
         WHERE p.result IS NOT NULL AND p.result_delivered_at IS NULL
           AND p.session_id IN (SELECT id FROM sessions WHERE worker_id = $1)
         ORDER BY p.closed_at"
    ))
    .bind(worker_id)
    .fetch_all(db)
    .await
}

/// A delivered answer to an MCP server's form keeps no answers (#129): they went to the worker.
const FORGET_SERVER_ANSWERS: &str =
    "result = CASE WHEN kind = 'clarify' AND payload->>'server' IS NOT NULL
             THEN jsonb_set(result, '{payload,answers}', '{}'::jsonb) ELSE result END";

pub async fn result_delivered(db: &PgPool, id: Uuid) -> sqlx::Result<()> {
    sqlx::query(&format!(
        "UPDATE pending_requests SET result_delivered_at = now(), {FORGET_SERVER_ANSWERS} WHERE id = $1"
    ))
    .bind(id)
        .execute(db)
        .await?;
    Ok(())
}

/// The worker restarted: answers it never acknowledged went to a process that is gone.
pub async fn drop_undelivered_results(db: &PgPool, worker_id: Uuid) -> sqlx::Result<u64> {
    let r = sqlx::query(&format!(
        "UPDATE pending_requests SET result_delivered_at = now(), {FORGET_SERVER_ANSWERS}
         WHERE result IS NOT NULL AND result_delivered_at IS NULL
           AND session_id IN (SELECT id FROM sessions WHERE worker_id = $1)"
    ))
    .bind(worker_id)
    .execute(db)
    .await?;
    Ok(r.rows_affected())
}

/// The answers of session `session_id` that its worker has not acknowledged are given up, as
/// [`drop_undelivered_results`] gives up a restarted worker's: the session no longer runs there.
pub async fn drop_session_undelivered_results_in(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    session_id: Uuid,
) -> sqlx::Result<u64> {
    let r = sqlx::query(&format!(
        "UPDATE pending_requests SET result_delivered_at = now(), {FORGET_SERVER_ANSWERS}
         WHERE result IS NOT NULL AND result_delivered_at IS NULL AND session_id = $1"
    ))
    .bind(session_id)
    .execute(&mut **tx)
    .await?;
    Ok(r.rows_affected())
}

pub async fn pending_by_id(db: &PgPool, id: Uuid) -> sqlx::Result<Option<PendingRow>> {
    sqlx::query_as(&format!(
        "SELECT {PENDING_COLS} FROM pending_requests WHERE id = $1"
    ))
    .bind(id)
    .fetch_optional(db)
    .await
}

// ------------------------------------------------------- favorites and mutes

/// What a user marks on a session or a project: a table `(user_id, <thing>_id, created_at)`.
#[derive(Debug, Clone, Copy)]
pub enum Mark {
    SessionFavorite,
    ProjectFavorite,
    SessionMute,
}

impl Mark {
    fn table_and_column(self) -> (&'static str, &'static str) {
        match self {
            Mark::SessionFavorite => ("session_favorites", "session_id"),
            Mark::ProjectFavorite => ("project_favorites", "project_id"),
            Mark::SessionMute => ("session_mutes", "session_id"),
        }
    }
}

/// Marks `id` for the user and returns since when; a repeated call keeps the first time.
pub async fn add_mark(
    db: &PgPool,
    kind: Mark,
    user: Uuid,
    id: Uuid,
) -> sqlx::Result<DateTime<Utc>> {
    let (table, column) = kind.table_and_column();
    sqlx::query_scalar(&format!(
        "INSERT INTO {table} (user_id, {column}) VALUES ($1, $2)
         ON CONFLICT (user_id, {column}) DO UPDATE SET created_at = {table}.created_at
         RETURNING created_at"
    ))
    .bind(user)
    .bind(id)
    .fetch_one(db)
    .await
}

/// `id` is no longer marked for the user; nothing happens if it was not.
pub async fn remove_mark(db: &PgPool, kind: Mark, user: Uuid, id: Uuid) -> sqlx::Result<()> {
    let (table, column) = kind.table_and_column();
    sqlx::query(&format!(
        "DELETE FROM {table} WHERE user_id = $1 AND {column} = $2"
    ))
    .bind(user)
    .bind(id)
    .execute(db)
    .await?;
    Ok(())
}

/// Whether the user muted the session.
pub async fn is_muted(db: &PgPool, user: Uuid, session: Uuid) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM session_mutes WHERE user_id = $1 AND session_id = $2)",
    )
    .bind(user)
    .bind(session)
    .fetch_one(db)
    .await
}

/// The user sends the session an input now, or the session was just made (SPEC §6): the time is
/// kept and returned, a repeated call moves it (unlike a mark, which keeps its first time).
pub async fn note_input(db: &PgPool, user: Uuid, session: Uuid) -> sqlx::Result<DateTime<Utc>> {
    sqlx::query_scalar(
        "INSERT INTO session_inputs (user_id, session_id) VALUES ($1, $2)
         ON CONFLICT (user_id, session_id) DO UPDATE SET at = now()
         RETURNING at",
    )
    .bind(user)
    .bind(session)
    .fetch_one(db)
    .await
}

/// Those of `projects` the user made favorites, with since when.
pub async fn project_favorites(
    db: &PgPool,
    user: Uuid,
    projects: &[Uuid],
) -> sqlx::Result<Vec<(Uuid, DateTime<Utc>)>> {
    sqlx::query_as(
        "SELECT project_id, created_at FROM project_favorites
         WHERE user_id = $1 AND project_id = ANY($2)",
    )
    .bind(user)
    .bind(projects)
    .fetch_all(db)
    .await
}

// ---------------------------------------------------------------- forks

/// `sessions.fork` of session `id` (SPEC §5.3 `session.start.fork`); `None`: no fork.
/// The session has had a conversation: an `agent.message` in its feed (SPEC §5.3
/// `session.start.has_history`).
pub async fn session_has_history(db: &PgPool, id: Uuid) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM events WHERE session_id = $1 AND type = 'agent.message')",
    )
    .bind(id)
    .fetch_one(db)
    .await
}

pub async fn session_fork(db: &PgPool, id: Uuid) -> sqlx::Result<Option<Value>> {
    sqlx::query_scalar("SELECT fork FROM sessions WHERE id = $1")
        .bind(id)
        .fetch_optional(db)
        .await
        .map(Option::flatten)
}

pub async fn set_session_fork(db: &PgPool, id: Uuid, fork: &Value) -> sqlx::Result<()> {
    sqlx::query("UPDATE sessions SET fork = $2 WHERE id = $1")
        .bind(id)
        .bind(fork)
        .execute(db)
        .await?;
    Ok(())
}

/// The text of the session's own `system` event `code` (not one copied from its source), when
/// session `id` is a fork with copied history and its input at `seq` is the first input after
/// that event: no input lies between them but a failed one or a slash command (SPEC §6).
pub async fn fork_cut_before_input(
    db: &PgPool,
    id: Uuid,
    seq: i64,
    code: &str,
) -> sqlx::Result<Option<String>> {
    // The inputs between that start with `/` come along: which of them are commands is
    // `is_slash_command`'s to say.
    let row: Option<(Option<String>, Vec<String>)> = sqlx::query_as(
        "SELECT f.payload ->> 'text',
                ARRAY(SELECT e.payload ->> 'text' FROM events e WHERE e.session_id = s.id
                        AND e.delivery IN ('pending', 'delivered')
                        AND e.payload ->> 'text' ~ '^\\s*/'
                        AND e.seq > f.seq AND e.seq < $2)
         FROM sessions s JOIN events f ON f.session_id = s.id
         WHERE s.id = $1 AND s.fork IS NOT NULL AND f.type = 'system'
           AND f.payload ->> 'code' = $3 AND f.origin_id IS NULL AND f.seq < $2
           AND NOT EXISTS (SELECT 1 FROM events e WHERE e.session_id = s.id
                             AND e.delivery IN ('pending', 'delivered')
                             AND COALESCE(e.payload ->> 'text', '') !~ '^\\s*/'
                             AND e.seq > f.seq AND e.seq < $2)",
    )
    .bind(id)
    .bind(seq)
    .bind(code)
    .fetch_optional(db)
    .await?;
    Ok(row.and_then(|(text, between)| {
        text.filter(|_| {
            between
                .iter()
                .all(|t| hqc_proto::frame::is_slash_command(t))
        })
    }))
}

/// The texts, in the order they were written, of the hub's notes that the user stopped a live card
/// (SPEC 0.313) that go in front of input `input_id` of session `id`; each is marked with that
/// input (`told_in`). A note goes with one input at a time. The notes it went with go again with
/// that same input handed again after a reconnect. Any other note goes only with an input handed
/// for the `first` time, since a worker that already holds an input keeps the text it got first,
/// and only while the input the note went with is neither waiting for the worker's ack nor
/// delivered (it failed or was withdrawn, or there was none). A fork's copy of a note has no card
/// and its agent is not told. The partial index `events_card_stop` (the predicate repeated word
/// for word) keeps the session's other events out of it.
pub async fn take_card_stop_notes(
    db: &PgPool,
    id: Uuid,
    input_id: Uuid,
    first: bool,
) -> sqlx::Result<Vec<String>> {
    let mut notes: Vec<(i64, String)> = sqlx::query_as(
        "WITH due AS (
             SELECT n.event_id FROM events n
             WHERE n.session_id = $1 AND n.type = 'user.message'
               AND n.payload ? 'card_stopped' AND n.origin_id IS NULL
               AND (n.payload ->> 'told_in' = $2::text
                    OR ($3 AND NOT EXISTS (
                        SELECT 1 FROM events i
                        WHERE i.event_id = (n.payload ->> 'told_in')::uuid
                          AND i.delivery IN ('pending', 'delivered'))))
             FOR UPDATE)
         UPDATE events e SET payload = jsonb_set(e.payload, '{told_in}', to_jsonb($2::text))
         FROM due WHERE e.event_id = due.event_id AND e.session_id = $1
         RETURNING e.seq, e.payload ->> 'text'",
    )
    .bind(id)
    .bind(input_id)
    .bind(first)
    .fetch_all(db)
    .await?;
    notes.sort_by_key(|(seq, _)| *seq);
    Ok(notes.into_iter().map(|(_, text)| text).collect())
}

/// The `agent.message` events of session `id` before `seq`, newest first, at most `limit`:
/// where a fork before that message may cut the conversation (SPEC §6). Each as the record it
/// stands for: the id it got from the runtime and the transcript it was written in, a copy's
/// origin (`events.origin_*`), else its own id in `runtime`, the session's transcript. Only
/// those after the last `/clear` before `seq` (`system conversation_cleared`, the session's own
/// or copied): the conversation before it is not the agent's any more. The third is its `seq`.
pub async fn agent_messages_before(
    db: &PgPool,
    id: Uuid,
    seq: i64,
    limit: i64,
    runtime: &str,
) -> sqlx::Result<Vec<(Uuid, String, i64)>> {
    sqlx::query_as(
        "SELECT COALESCE(origin_id, event_id), COALESCE(origin_runtime, $4), seq FROM events
         WHERE session_id = $1 AND seq < $2 AND type = 'agent.message'
           AND author ->> 'kind' = 'agent'
           AND seq > COALESCE((SELECT max(seq) FROM events
                               WHERE session_id = $1 AND seq < $2 AND type = 'system'
                                 AND payload ->> 'code' = 'conversation_cleared'), 0)
         ORDER BY seq DESC LIMIT $3",
    )
    .bind(id)
    .bind(seq)
    .bind(limit)
    .bind(runtime)
    .fetch_all(db)
    .await
}

/// The `seq` of the last `agent.message` of the agent in session `id` with `after < seq <= upto`.
pub async fn last_agent_message_between(
    db: &PgPool,
    id: Uuid,
    after: i64,
    upto: i64,
) -> sqlx::Result<Option<i64>> {
    sqlx::query_scalar(
        "SELECT max(seq) FROM events
         WHERE session_id = $1 AND seq > $2 AND seq <= $3 AND type = 'agent.message'
           AND author ->> 'kind' = 'agent'",
    )
    .bind(id)
    .bind(after)
    .bind(upto)
    .fetch_one(db)
    .await
}

/// The first event of session `id` after `seq` that is not an input stored while the agent's
/// text was being written (`payload.during_text`, SPEC §6), and no side question or answer
/// (SPEC 0.232: a side block stands outside the conversation).
pub async fn first_after_inputs_during_text(
    db: &PgPool,
    id: Uuid,
    seq: i64,
) -> sqlx::Result<Option<EventRow>> {
    sqlx::query_as(&format!(
        r#"SELECT {EVENT_COLS} FROM events
         WHERE session_id = $1 AND seq > $2
           AND delivery IS DISTINCT FROM 'withdrawn'
           AND type NOT IN ('side.question', 'side.answer')
           AND NOT (type IN ('user.message', 'peer.message')
                    AND payload @> '{{"during_text": true}}')
         ORDER BY seq LIMIT 1"#
    ))
    .bind(id)
    .bind(seq)
    .fetch_optional(db)
    .await
}

/// An event of a session as the order of its feed needs it (SPEC §6): what tells inputs, the
/// ends of turns and the agent's work apart ([`crate::fork`]).
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct TurnMark {
    pub seq: i64,
    pub event_id: Uuid,
    pub ts: DateTime<Utc>,
    pub kind: String,
    pub author_kind: Option<String>,
    pub is_final: bool,
    pub state: Option<String>,
    pub code: Option<String>,
    pub in_reply_to: Option<String>,
    pub joined: bool,
    /// Written into the agent's history without a turn at a Stop (SPEC 0.231).
    pub quiet: bool,
    /// `payload.joined_after` (SPEC §6).
    pub joined_after: Option<i64>,
    pub delivery: Option<String>,
    pub delivered_at: Option<DateTime<Utc>>,
}

/// The SQL of `payload.joined_after` of the events whose payload is `payload` (a column or an
/// alias-qualified one): the `seq` when it is a non-negative JSON integer of at most 18 digits
/// (every `seq` is one), else NULL. A worker's event payload is stored as sent, so a string or a
/// fraction can stand there, and the cast sits inside the `CASE` because Postgres does not promise
/// the order of an `AND`.
fn joined_after_sql(payload: &str) -> String {
    format!(
        "CASE WHEN jsonb_typeof({payload} -> 'joined_after') = 'number'
               AND {payload} ->> 'joined_after' ~ '^[0-9]{{1,18}}$'
              THEN ({payload} ->> 'joined_after')::bigint END"
    )
}

/// The SQL of `payload.reaction.seq` of the events whose payload is `payload`: as
/// [`joined_after_sql`], the `seq` when it is a non-negative JSON integer of at most 18 digits,
/// else NULL.
fn reaction_seq_sql(payload: &str) -> String {
    format!(
        "CASE WHEN jsonb_typeof({payload} #> '{{reaction,seq}}') = 'number'
               AND {payload} #>> '{{reaction,seq}}' ~ '^[0-9]{{1,18}}$'
              THEN ({payload} #>> '{{reaction,seq}}')::bigint END"
    )
}

/// The SQL of `payload.seq` of an `agent.reaction` (SPEC 0.311) whose payload is `payload`, as
/// [`reaction_seq_sql`].
fn agent_reaction_seq_sql(payload: &str) -> String {
    format!(
        "CASE WHEN jsonb_typeof({payload} -> 'seq') = 'number'
               AND {payload} ->> 'seq' ~ '^[0-9]{{1,18}}$'
              THEN ({payload} ->> 'seq')::bigint END"
    )
}

/// The events of session `id` in `seq` order, as [`TurnMark`]s.
pub async fn turn_marks(db: &PgPool, id: Uuid) -> sqlx::Result<Vec<TurnMark>> {
    sqlx::query_as(&format!(
        r#"SELECT seq, event_id, ts, type AS kind, author ->> 'kind' AS author_kind,
                  COALESCE(payload @> '{{"final": true}}', false) AS is_final,
                  payload ->> 'state' AS state, payload ->> 'code' AS code,
                  payload ->> 'in_reply_to' AS in_reply_to,
                  COALESCE(payload @> '{{"joined": true}}', false) AS joined,
                  COALESCE(payload @> '{{"quiet": true}}', false) AS quiet,
                  {} AS joined_after,
                  delivery, delivered_at
           FROM events WHERE session_id = $1 AND delivery IS DISTINCT FROM 'withdrawn'
           ORDER BY seq"#,
        joined_after_sql("payload")
    ))
    .bind(id)
    .fetch_all(db)
    .await
}

/// What a fork's copy takes of the events of its source: those before `seq` and, of those after
/// it, the ones before `until` that are no input; not those at the `seq`s in `skip`.
pub struct ForkCut<'a> {
    pub seq: i64,
    pub until: Option<i64>,
    pub skip: &'a [i64],
}

/// The events of session `from` before `seq` (and those after it and before `until` that are no
/// input) whose type is in `types`, copied in order into the empty session `to` under new ids,
/// at `seq` 1.. (SPEC §6 fork): what its feed shows of the conversation it forks. Each keeps its
/// origin: a copy's, else its own id in `runtime`, the transcript of `from`. Copied inputs are no
/// inputs to deliver; events a `retraction` of `from` names are left out (SPEC 0.179), and so are
/// those at the `seq`s in `skip`. A copied input's `joined_after` is carried into the copy's own
/// `seq`: the last copied event that is no input and stood at or before it, dropped when that is
/// not past the input (SPEC 0.221). A copied reaction's `seq` is carried the same way, to the
/// copy's `seq` of the same event, and the reaction is dropped when that event is not copied;
/// so is an agent's reaction (`agent.reaction`, SPEC 0.311), which is left out of the copy
/// when the message it is on is not copied. The number copied.
pub async fn copy_events(
    db: &PgPool,
    from: Uuid,
    to: Uuid,
    cut: &ForkCut<'_>,
    types: &[&str],
    runtime: &str,
) -> sqlx::Result<i64> {
    let ForkCut { seq, until, skip } = *cut;
    let mut tx = db.begin().await?;
    let n = sqlx::query(&format!(
        "WITH cand AS (
           SELECT e.event_id, e.seq, e.type, e.payload
           FROM events e WHERE session_id = $1 AND type = ANY($4)
             AND delivery IS DISTINCT FROM 'withdrawn' AND NOT (seq = ANY($7))
             AND (seq < $3 OR (seq > $3 AND seq < $6
                               AND type NOT IN ('user.message', 'peer.message')))
             AND NOT EXISTS (SELECT 1 FROM events r WHERE r.session_id = $1
                               AND r.type = 'retraction' AND r.payload->'event_ids' ? e.event_id::text)),
         keep AS (
           SELECT c.event_id, c.seq, c.type, row_number() OVER (ORDER BY c.seq) AS nseq
           FROM cand c
           WHERE c.type <> 'agent.reaction'
              OR EXISTS (SELECT 1 FROM cand t WHERE t.seq = {}
                           AND t.type IN ('user.message', 'peer.message')))
         INSERT INTO events
           (event_id, session_id, seq, ts, author, type, payload, origin_id, origin_runtime)
         SELECT gen_random_uuid(), $2, k.nseq, s.ts, s.author, s.type,
                CASE WHEN s.type = 'agent.reaction'
                     THEN jsonb_set(j.payload, '{{seq}}',
                                    to_jsonb((SELECT r.nseq FROM keep r WHERE r.seq = {})))
                     WHEN s.type = 'user.message' AND j.payload ? 'reaction'
                     THEN (j.payload - 'reaction')
                          || COALESCE((SELECT jsonb_build_object('reaction',
                                                jsonb_set(j.payload -> 'reaction', '{{seq}}',
                                                          to_jsonb(r.nseq)))
                                       FROM keep r WHERE r.seq = {}), '{{}}'::jsonb)
                     ELSE j.payload END,
                COALESCE(s.origin_id, s.event_id), COALESCE(s.origin_runtime, $5)
         FROM keep k JOIN events s ON s.event_id = k.event_id
         CROSS JOIN LATERAL (
           SELECT CASE WHEN s.payload ? 'joined_after'
                       THEN (s.payload - 'joined_after')
                            || COALESCE((SELECT jsonb_build_object('joined_after', max(a.nseq))
                                         FROM keep a
                                         WHERE a.seq <= {}
                                           AND a.type NOT IN ('user.message', 'peer.message')
                                         HAVING max(a.nseq) > k.nseq), '{{}}'::jsonb)
                       ELSE s.payload END AS payload) j",
        agent_reaction_seq_sql("c.payload"),
        agent_reaction_seq_sql("j.payload"),
        reaction_seq_sql("j.payload"),
        joined_after_sql("s.payload")
    ))
    .bind(from)
    .bind(to)
    .bind(seq)
    .bind(types)
    .bind(runtime)
    .bind(until)
    .bind(skip)
    .execute(&mut *tx)
    .await?
    .rows_affected() as i64;
    sqlx::query("UPDATE sessions SET last_seq = $2 WHERE id = $1 AND last_seq = 0")
        .bind(to)
        .bind(n)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(n)
}

/// Events whose search words [`index_copied`] writes per statement: each is a short
/// transaction of its own, so no statement holds thousands of rows, and a hub stopped midway
/// keeps what it has written.
const INDEX_BATCH: i64 = 500;

/// The search words of the events [`copy_events`] put into session `id` at `seq` 1..=`last`,
/// written as soon as the copy is in, without the fork's answer waiting for them (SPEC §15):
/// a copy goes in without them (migration `0048`), and gets them here for the index but not
/// for `search_vocab`, which has them from the source.
pub async fn index_copied(db: &PgPool, id: Uuid, last: i64) -> sqlx::Result<()> {
    let mut from = 0;
    while from < last {
        sqlx::query(
            "UPDATE events SET search_words = event_search_words(type, payload)
             WHERE session_id = $1 AND seq > $2 AND seq <= $3 AND origin_id IS NOT NULL
               AND search_words IS NULL",
        )
        .bind(id)
        .bind(from)
        .bind(from + INDEX_BATCH)
        .execute(db)
        .await?;
        from += INDEX_BATCH;
    }
    Ok(())
}

// ---------------------------------------------------------------- read cursors, push

pub async fn set_read_cursor<'e>(
    db: impl sqlx::PgExecutor<'e>,
    user: Uuid,
    session: Uuid,
    seq: i64,
) -> sqlx::Result<i64> {
    sqlx::query_scalar(
        "INSERT INTO read_cursors (user_id, session_id, last_read_seq) VALUES ($1, $2, $3)
         ON CONFLICT (user_id, session_id) DO UPDATE
           SET last_read_seq = GREATEST(read_cursors.last_read_seq, EXCLUDED.last_read_seq),
               updated_at = now()
         RETURNING last_read_seq",
    )
    .bind(user)
    .bind(session)
    .bind(seq)
    .fetch_one(db)
    .await
}

#[derive(Debug, Clone, FromRow)]
pub struct PushSubRow {
    pub id: Uuid,
    pub user_id: Uuid,
    pub endpoint: String,
    pub p256dh: String,
    pub auth: String,
}

pub enum PushUpsert {
    Stored(Uuid),
    /// The endpoint belongs to another user.
    Foreign,
    /// The user already has `max` other subscriptions.
    Limit,
}

/// Store a subscription, or refresh the keys of the user's own one. Another user's endpoint
/// is never taken over (SPEC §20).
pub async fn upsert_push_sub(
    db: &PgPool,
    user: Uuid,
    endpoint: &str,
    p256dh: &str,
    auth: &str,
    max: i64,
) -> sqlx::Result<PushUpsert> {
    let mut tx = db.begin().await?;
    // Serializes subscribing of one user, so the limit holds under concurrent requests.
    sqlx::query("SELECT 1 FROM users WHERE id = $1 FOR UPDATE")
        .bind(user)
        .execute(&mut *tx)
        .await?;
    let others: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM push_subscriptions WHERE user_id = $1 AND endpoint <> $2",
    )
    .bind(user)
    .bind(endpoint)
    .fetch_one(&mut *tx)
    .await?;
    if others >= max {
        return Ok(PushUpsert::Limit);
    }
    let id: Option<Uuid> = sqlx::query_scalar(
        "INSERT INTO push_subscriptions (id, user_id, endpoint, p256dh, auth) VALUES ($1, $2, $3, $4, $5)
         ON CONFLICT (endpoint) DO UPDATE
           SET p256dh = EXCLUDED.p256dh, auth = EXCLUDED.auth, updated_at = now()
           WHERE push_subscriptions.user_id = EXCLUDED.user_id
         RETURNING id",
    )
    .bind(new_id())
    .bind(user)
    .bind(endpoint)
    .bind(p256dh)
    .bind(auth)
    .fetch_optional(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(id.map_or(PushUpsert::Foreign, PushUpsert::Stored))
}

pub async fn delete_push_sub(
    db: &PgPool,
    user: Option<Uuid>,
    endpoint: &str,
) -> sqlx::Result<bool> {
    let r = sqlx::query(
        "DELETE FROM push_subscriptions WHERE endpoint = $1 AND ($2::uuid IS NULL OR user_id = $2)",
    )
    .bind(endpoint)
    .bind(user)
    .execute(db)
    .await?;
    Ok(r.rows_affected() > 0)
}

pub async fn push_subs_of(db: &PgPool, user: Uuid) -> sqlx::Result<Vec<PushSubRow>> {
    sqlx::query_as(
        "SELECT id, user_id, endpoint, p256dh, auth FROM push_subscriptions WHERE user_id = $1",
    )
    .bind(user)
    .fetch_all(db)
    .await
}

#[derive(Debug, Clone, FromRow)]
pub struct ApnsDeviceRow {
    pub token: String,
    pub sandbox: bool,
    /// The device's key for sealing its notices (SPEC 0.305): a device is stored only with one.
    pub notice_key: Vec<u8>,
}

/// Store a device, or refresh the user's own one; another user's token is never taken over,
/// and a user has at most `max` devices (SPEC §20), as with push subscriptions.
pub async fn upsert_apns_device(
    db: &PgPool,
    user: Uuid,
    token: &str,
    sandbox: bool,
    notice_key: &[u8],
    max: i64,
) -> sqlx::Result<PushUpsert> {
    let mut tx = db.begin().await?;
    sqlx::query("SELECT 1 FROM users WHERE id = $1 FOR UPDATE")
        .bind(user)
        .execute(&mut *tx)
        .await?;
    let others: i64 =
        sqlx::query_scalar("SELECT count(*) FROM apns_devices WHERE user_id = $1 AND token <> $2")
            .bind(user)
            .bind(token)
            .fetch_one(&mut *tx)
            .await?;
    if others >= max {
        return Ok(PushUpsert::Limit);
    }
    let id: Option<Uuid> = sqlx::query_scalar(
        "INSERT INTO apns_devices (id, user_id, token, sandbox, notice_key) VALUES ($1, $2, $3, $4, $5)
         ON CONFLICT (token) DO UPDATE SET sandbox = EXCLUDED.sandbox,
           notice_key = EXCLUDED.notice_key, updated_at = now()
           WHERE apns_devices.user_id = EXCLUDED.user_id
         RETURNING id",
    )
    .bind(new_id())
    .bind(user)
    .bind(token)
    .bind(sandbox)
    .bind(notice_key)
    .fetch_optional(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(id.map_or(PushUpsert::Foreign, PushUpsert::Stored))
}

pub async fn delete_apns_device(
    db: &PgPool,
    user: Option<Uuid>,
    token: &str,
) -> sqlx::Result<bool> {
    let r = sqlx::query(
        "DELETE FROM apns_devices WHERE token = $1 AND ($2::uuid IS NULL OR user_id = $2)",
    )
    .bind(token)
    .bind(user)
    .execute(db)
    .await?;
    Ok(r.rows_affected() > 0)
}

pub async fn apns_devices_of(db: &PgPool, user: Uuid) -> sqlx::Result<Vec<ApnsDeviceRow>> {
    sqlx::query_as("SELECT token, sandbox, notice_key FROM apns_devices WHERE user_id = $1")
        .bind(user)
        .fetch_all(db)
        .await
}

#[derive(Debug, sqlx::FromRow)]
pub struct FcmDeviceRow {
    pub token: String,
    /// The device's key for sealing its notices (SPEC §16).
    pub notice_key: Vec<u8>,
}

/// Store an Android device, or refresh the user's own one, as [`upsert_apns_device`] does.
pub async fn upsert_fcm_device(
    db: &PgPool,
    user: Uuid,
    token: &str,
    notice_key: &[u8],
    max: i64,
) -> sqlx::Result<PushUpsert> {
    let mut tx = db.begin().await?;
    sqlx::query("SELECT 1 FROM users WHERE id = $1 FOR UPDATE")
        .bind(user)
        .execute(&mut *tx)
        .await?;
    let others: i64 =
        sqlx::query_scalar("SELECT count(*) FROM fcm_devices WHERE user_id = $1 AND token <> $2")
            .bind(user)
            .bind(token)
            .fetch_one(&mut *tx)
            .await?;
    if others >= max {
        return Ok(PushUpsert::Limit);
    }
    let id: Option<Uuid> = sqlx::query_scalar(
        "INSERT INTO fcm_devices (id, user_id, token, notice_key) VALUES ($1, $2, $3, $4)
         ON CONFLICT (token) DO UPDATE SET notice_key = EXCLUDED.notice_key, updated_at = now()
           WHERE fcm_devices.user_id = EXCLUDED.user_id
         RETURNING id",
    )
    .bind(new_id())
    .bind(user)
    .bind(token)
    .bind(notice_key)
    .fetch_optional(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(id.map_or(PushUpsert::Foreign, PushUpsert::Stored))
}

pub async fn delete_fcm_device(db: &PgPool, user: Option<Uuid>, token: &str) -> sqlx::Result<bool> {
    let r = sqlx::query(
        "DELETE FROM fcm_devices WHERE token = $1 AND ($2::uuid IS NULL OR user_id = $2)",
    )
    .bind(token)
    .bind(user)
    .execute(db)
    .await?;
    Ok(r.rows_affected() > 0)
}

pub async fn fcm_devices_of(db: &PgPool, user: Uuid) -> sqlx::Result<Vec<FcmDeviceRow>> {
    sqlx::query_as("SELECT token, notice_key FROM fcm_devices WHERE user_id = $1")
        .bind(user)
        .fetch_all(db)
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugs() {
        assert_eq!(slugify("Fix the Build!"), "fix-the-build");
        assert_eq!(slugify("  "), "session");
        assert_eq!(slugify("Привет"), "session");
        assert_eq!(slugify("a--b"), "a-b");
    }
}
