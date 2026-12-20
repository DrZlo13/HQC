//! Session triggers (SPEC §3 SessionTrigger, §7 `hqc_trigger`, §16): something outside the hub
//! wakes a session armed with one, and its agent runs the trigger's prompt in a cleared
//! conversation.
//!
//! - One trigger per session, of a Claude Code session only: not a room or a room's agent, not a
//!   session that decides other sessions' permissions, not one VS Code drives. Armed, the session
//!   is idle like any other: nothing of the trigger runs on its worker.
//! - Wakes: `POST /worker/hook/<token>` ([`doorbell`]: no person signs in, the body is never
//!   read; bad tokens count against the address in a limiter bucket of their own), and the
//!   optional `cron`, due in the hub cron's [`pass`] as a schedule's is: the same 5-field
//!   patterns and spacing, the same clock, and a time found [`schedules::MISSED_AFTER`] late is
//!   skipped. The token is [`auth::new_secret`]; the trigger's row keeps only its SHA-256. The URL
//!   itself is in the `tool.result` of the call that gave it, so it is in that session's history,
//!   its forks and the owner's history search, until `new_url: true` replaces it: whoever has it
//!   wakes the session, and the agent is told not to repeat it.
//! - A wake is marked `pending`, one however many came, and starts a run once the session is
//!   [`quiet`] and no run is under way. Every run spends one of the owner's runs per hour that
//!   schedules spend ([`schedules::spend_run`]); over them the wake is dropped, and the feed says
//!   so once per [`schedules::RUN_WINDOW`]. An approver gets no run: its wakes are dropped.
//! - A run is two inputs of the owner: `/clear`, then the prompt under the header `[hqc trigger
//!   run · <hook|cron> · <time>]` with the memory the earlier runs saved with
//!   `hqc_trigger_memory` ([`memory_tool`]); the prompt and the memory enter it escaped
//!   ([`escaped`]). Both carry `trigger_id`, so neither joins a running
//!   turn, and the chain of the call that armed the trigger or last changed its prompt, as a
//!   schedule's runs carry theirs (SPEC §7.1): a run that arms or changes a trigger goes on with
//!   that chain.
//! - The run ends at the session's next quiet ([`step`]): without a save of the memory in it, the
//!   agent is reminded once, and at the quiet after the reminder a line in the feed says the
//!   memory was not saved (the old one stays). Then a pending wake starts the next run. Quiet is
//!   looked at again after the events that may bring it ([`settle`]) and on every pass of the hub
//!   cron, one step per session at a time, in a task of its own that no caller waits for.
//! - `session.start.trigger` lists `hqc_trigger_memory` to the agent ([`armed`]): arming or
//!   disarming a session ends its agent's process at its next quiet, so that the next start
//!   carries the flag ([`restart_at_quiet`]).
//! - Only a session the calling session made can be armed: the one `hqc_trigger` makes without
//!   `session`, or one made with `hqc_spawn`; and only on a worker that says
//!   `capabilities.triggers` in its `hello`, which has `hqc_trigger_memory` and the `trigger_id`
//!   of an input.
//! - The owner disarms a trigger or replaces its URL with `DELETE /api/sessions/{id}/trigger` and
//!   `POST /api/sessions/{id}/trigger/url` ([`revoke`], [`new_url`]), as the tool does
//!   ([`disarm`], [`new_token`]).
//! - Archiving the session deletes its trigger ([`session_archived`]); deleting it does by
//!   `ON DELETE CASCADE`.

use axum::{
    extract::{Path, State},
    http::StatusCode,
    Json,
};
use chrono::{DateTime, SecondsFormat, Utc};
use hqc_proto::{
    event::Chain,
    frame::{McpCall, McpError},
    mcp::{error_code, MAX_TRIGGER_MEMORY, TRIGGER},
};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::{FromRow, PgConnection, PgPool};
use uuid::Uuid;

use crate::{
    app::AppState,
    auth::{self, hash_secret, CurrentUser},
    db::{self, SessionRow},
    delivery,
    error::{ApiError, ApiResult},
    events,
    mcp::{args, internal, once_id, Answer},
    peers, schedules,
    security::ClientIp,
};

/// A worker connected this recently may not have sent again what its agents run, which the hub
/// keeps in memory only: [`quiet`] waits this long after the connection.
pub const SETTLE: chrono::TimeDelta = chrono::TimeDelta::seconds(30);
/// The path of a trigger's URL, before its token.
pub const HOOK_PATH: &str = "/worker/hook/";
/// The prefix of a trigger's token ([`auth::new_secret`]).
const TOKEN_PREFIX: &str = "hqct_";
/// The limiter's bucket of bad hook tokens per address. Not the worker logins' own: a stale URL a
/// script keeps calling from behind a worker's address would lock that worker out.
const HOOK_FAILURES: &str = "trigger_hook_failures";
/// The limiter's bucket of all the calls of trigger URLs per address, good tokens too: a holder of
/// a URL cannot keep [`HOOK_PERMITS`] taken from one address.
const HOOK_CALLS: &str = "trigger_hook_calls";
/// Calls of trigger URLs an address makes per minute; over them, `429`.
pub const HOOK_CALLS_PER_MIN: usize = 60;
/// Calls of trigger URLs looked up at once (`AppState::trigger_hooks`); without a permit, `503`.
/// Their own, so that calls to a URL never take the permits the workers sign in with.
pub const HOOK_PERMITS: usize = 4;
/// How the inputs of a run begin, and what it makes of it in a text ([`escaped`]).
const HEADER: &str = "[hqc trigger run";
const HEADER_ESCAPED: &str = "[hqc-trigger-text";
/// The line under a run's header. The hqc instructions tell an agent to rename its session on a
/// new piece of work and to offer an unrelated task its own session; a run is neither, and no one
/// is there to answer the offer.
const NOTE: &str = "This is the session's trigger waking it: it does not change the work of the \
    session, so do not rename the session, and do the task here without asking whether to start \
    it in its own session.";
const REMINDER: &str = "This trigger run has not saved its memory. Call hqc_trigger_memory with \
    what the next run needs.";
const UNSAVED: &str = "The trigger run ended without saving its memory.";
const SAVE: &str = "Before you finish, save what the next run needs with hqc_trigger_memory; each \
    call replaces the memory whole.";

/// What woke a trigger.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Wake {
    /// A `POST` to its URL.
    Hook,
    /// Its `cron`.
    Cron,
}

impl Wake {
    fn as_str(self) -> &'static str {
        match self {
            Wake::Hook => "hook",
            Wake::Cron => "cron",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        match s {
            "hook" => Some(Wake::Hook),
            "cron" => Some(Wake::Cron),
            _ => None,
        }
    }
}

#[derive(Debug, FromRow)]
struct TriggerRow {
    id: Uuid,
    owner_id: Uuid,
    prompt: String,
    memory: String,
    cron: Option<String>,
    timezone: String,
    next_run: Option<DateTime<Utc>>,
    /// A run under way since then.
    run_started_at: Option<DateTime<Utc>>,
    /// The run under way saved the memory.
    memory_saved: bool,
    /// The run under way was reminded to.
    reminded: bool,
    /// A wake not run yet: `hook` or `cron`.
    pending: Option<String>,
    /// The chain every input of its runs carries.
    chain: Value,
    /// When the feed last said that a wake was dropped over the owner's runs per hour.
    dropped_at: Option<DateTime<Utc>>,
}

const COLUMNS: &str = "id, owner_id, prompt, memory, cron, timezone, next_run, run_started_at, \
    memory_saved, reminded, pending, chain, dropped_at";

async fn row(db: &PgPool, session_id: Uuid) -> sqlx::Result<Option<TriggerRow>> {
    sqlx::query_as(&format!(
        "SELECT {COLUMNS} FROM triggers WHERE session_id = $1"
    ))
    .bind(session_id)
    .fetch_optional(db)
    .await
}

/// Whether the session is armed: its `session.start` carries `trigger` (SPEC §5.3).
pub async fn armed(db: &PgPool, session_id: Uuid) -> sqlx::Result<bool> {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM triggers WHERE session_id = $1)")
        .bind(session_id)
        .fetch_one(db)
        .await
}

fn invalid(m: impl Into<String>) -> McpError {
    McpError::new(error_code::INVALID_ARGS, m)
}

fn unavailable(m: impl Into<String>) -> McpError {
    McpError::new(error_code::UNAVAILABLE, m)
}

// ---------------------------------------------------------------- hqc_trigger

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TriggerArgs {
    session: Option<String>,
    title: Option<String>,
    prompt: Option<String>,
    project: Option<String>,
    workspace: Option<String>,
    /// Absent: as it is; `null`: none.
    #[serde(
        default,
        deserialize_with = "hqc_proto::frame::maybe_null::deserialize"
    )]
    cron: Option<Option<String>>,
    timezone: Option<String>,
    #[serde(default)]
    new_url: bool,
    #[serde(default)]
    delete: bool,
}

/// `hqc_trigger(session?, title?, prompt?, project?, workspace?, cron?, timezone?, new_url?,
/// delete?)` (SPEC §7). Without `session`: a new session ([`crate::spawn::create_idle`]) armed
/// with `prompt`, `{session, hook_url, next_run?}`. With it: that session, if the caller made it
/// ([`made_by`]) and its worker runs triggers ([`can_run`]), armed the same way, its trigger
/// changed (`{session, next_run?}`, and `hook_url` with `new_url`), or disarmed
/// (`{session, armed: false}`). Once per `request_id`: the new session's id and the trigger's are
/// derived from the call, and a repeat of a call that armed answers a new URL, as the first answer
/// was lost with the old one. Arming and a new prompt move the call's chain on as a send does
/// (SPEC §7.1), refused at its limit; the trigger keeps it for its runs.
pub async fn tool(app: &AppState, caller: &SessionRow, c: &McpCall) -> Result<Answer, McpError> {
    let a: TriggerArgs = args(c.args.clone())?;
    let id = once_id(TRIGGER, caller.id, &c.request_id);
    let v = match a.session.clone() {
        None => create(app, caller, c, id, a).await?,
        Some(addr) => change(app, caller, c, id, &addr, a).await?,
    };
    Ok(Answer::Now(v))
}

/// A new session of the caller's owner, armed with trigger `id`.
async fn create(
    app: &AppState,
    caller: &SessionRow,
    c: &McpCall,
    id: Uuid,
    a: TriggerArgs,
) -> Result<Value, McpError> {
    if a.new_url || a.delete {
        return Err(invalid("new_url and delete go with `session`"));
    }
    let title = a
        .title
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .ok_or_else(|| invalid("a new session needs `title`"))?;
    let prompt = prompt_of(a.prompt.as_deref())?;
    // Checked before the session is made: a wrong pattern or a chain at its limit leaves none
    // behind. A repeat of the call runs in the same turn and gets the same chain.
    let when = when(
        app,
        caller.owner_id,
        a.cron.flatten().as_deref(),
        a.timezone.as_deref(),
    )
    .await?;
    let chain = peers::outgoing_chain(app, caller, c, false).await?;
    let s = match db::session(&app.db, id).await.map_err(internal)? {
        // A repeat (SPEC §5.2): the session is there, and so is its trigger if the first call got
        // that far.
        Some(s) if s.owner_id == caller.owner_id => s,
        Some(_) => return Err(internal(format!("session {id} is not the caller's"))),
        None => {
            let project = a.project.unwrap_or_else(|| caller.project_id.to_string());
            crate::spawn::create_idle(
                app,
                caller,
                id,
                &chain,
                &project,
                a.workspace.as_deref(),
                title,
            )
            .await?
        }
    };
    let to = peers::address(app, &s).await.map_err(internal)?;
    let new = NewTrigger {
        id,
        created_by: caller.id,
        prompt,
        when,
        chain,
    };
    // A session nothing started has no process to restart for its tools.
    Ok(arm(app, &s, &to, &new).await?.0)
}

/// The trigger of the owner's session `addr`: armed, changed or disarmed. Disarming is looked at
/// first, so that a session that may no longer be armed (one that became an approver) can be.
async fn change(
    app: &AppState,
    caller: &SessionRow,
    c: &McpCall,
    id: Uuid,
    addr: &str,
    a: TriggerArgs,
) -> Result<Value, McpError> {
    if a.title.is_some() || a.project.is_some() || a.workspace.is_some() {
        return Err(invalid(
            "title, project and workspace are for a new session, without `session`",
        ));
    }
    let (s, to) = peers::target(app, caller, addr).await?;
    if a.delete {
        if a.prompt.is_some() || a.cron.is_some() || a.timezone.is_some() || a.new_url {
            return Err(invalid("delete goes alone"));
        }
        disarm(app, s.id).await.map_err(internal)?;
        return Ok(json!({"session": to, "armed": false}));
    }
    armable(app, &s, &to).await?;
    let t = row(&app.db, s.id).await.map_err(internal)?;
    // Not armed, or armed by this very call (a repeat): armed now.
    let Some(t) = t.filter(|t| t.id != id) else {
        made_by(caller, &s, &to)?;
        can_run(app, s.worker_id).await?;
        let prompt = prompt_of(a.prompt.as_deref())?;
        let when = when(
            app,
            caller.owner_id,
            a.cron.flatten().as_deref(),
            a.timezone.as_deref(),
        )
        .await?;
        let new = NewTrigger {
            id,
            created_by: caller.id,
            prompt,
            when,
            chain: peers::outgoing_chain(app, caller, c, false).await?,
        };
        let (v, armed) = arm(app, &s, &to, &new).await?;
        if armed {
            restart_at_quiet(app, s.id);
        }
        return Ok(v);
    };
    // A new prompt is a new task for the runs: they go on with the chain of this call.
    let (prompt, chain) = match a.prompt.as_deref() {
        Some(p) => {
            let prompt = prompt_of(Some(p))?;
            let chain = peers::outgoing_chain(app, caller, c, false).await?;
            (
                Some(prompt),
                Some(serde_json::to_value(chain).map_err(internal)?),
            )
        }
        None => (None, None),
    };
    let when = if a.cron.is_none() && a.timezone.is_none() {
        When {
            cron: t.cron,
            timezone: t.timezone,
            next_run: t.next_run,
        }
    } else {
        let cron = a.cron.unwrap_or(t.cron);
        let timezone = a.timezone.unwrap_or(t.timezone);
        when(app, caller.owner_id, cron.as_deref(), Some(&timezone)).await?
    };
    sqlx::query(
        "UPDATE triggers SET prompt = COALESCE($2, prompt), cron = $3, timezone = $4,
            next_run = $5, chain = COALESCE($6, chain), updated_at = now()
         WHERE session_id = $1",
    )
    .bind(s.id)
    .bind(prompt)
    .bind(&when.cron)
    .bind(&when.timezone)
    .bind(when.next_run)
    .bind(chain)
    .execute(&app.db)
    .await
    .map_err(internal)?;
    let token = match a.new_url {
        true => Some(rotated(app, s.id).await?),
        false => None,
    };
    tracing::info!(session_id = %s.id, new_url = a.new_url, "trigger changed");
    app.session_changed(s.id);
    answer(app, &s, &to, token.as_deref(), when.next_run).await
}

/// A trigger is for a Claude Code session whose agent works for the owner in hqc: not a room's
/// agent, whose inputs the room gives, not a session that decides other sessions' permissions,
/// which takes no other work, and not one VS Code drives, which takes no input from hqc. A room
/// itself is no target of [`peers::target`].
async fn armable(app: &AppState, s: &SessionRow, to: &str) -> Result<(), McpError> {
    if s.room_id.is_some() {
        return Err(unavailable(format!(
            "{to} is an agent of a room: the room gives it its inputs"
        )));
    }
    if s.runtime != "claude_code" {
        return Err(unavailable("a trigger is for a Claude Code session"));
    }
    if s.locked_by == "vscode" {
        return Err(unavailable(format!(
            "{to} is driven from VS Code and takes no input from hqc"
        )));
    }
    if db::is_approver(&app.db, s.id).await.map_err(internal)? {
        return Err(unavailable(format!(
            "{to} decides other sessions' permissions and takes no other work"
        )));
    }
    Ok(())
}

/// An agent arms only a session it made, so that a trigger does not clear a session the owner
/// started or another session made: `hqc_trigger` without `session` makes one, `hqc_spawn`
/// another.
fn made_by(caller: &SessionRow, s: &SessionRow, to: &str) -> Result<(), McpError> {
    match s.spawned_by == Some(caller.id) {
        true => Ok(()),
        false => Err(unavailable(format!(
            "{to} was not made by this session: arm a session this session made, or make one \
             with hqc_trigger without `session`"
        ))),
    }
}

/// Whether the worker of a session that would be armed runs triggers: it says
/// `capabilities.triggers` in its `hello`, which the hub keeps for a worker that is offline too.
/// An older worker lacks `hqc_trigger_memory` and the `trigger_id` of an input, so its runs
/// would end unsaved and the text of a run could join a running turn.
pub(crate) async fn can_run(app: &AppState, worker: Option<Uuid>) -> Result<(), McpError> {
    let capabilities: Option<Value> = match worker {
        Some(w) => sqlx::query_scalar("SELECT capabilities FROM workers WHERE id = $1")
            .bind(w)
            .fetch_optional(&app.db)
            .await
            .map_err(internal)?,
        None => None,
    };
    match (worker, capabilities) {
        (_, Some(c)) if c["triggers"] == true => Ok(()),
        (None, _) => Err(unavailable("the session has no worker to run its trigger")),
        _ => Err(unavailable(
            "the worker of the session does not run triggers (it is older than SPEC 0.354): \
             update it",
        )),
    }
}

/// The prompt as stored: given, not blank, at most as long as a schedule's message.
fn prompt_of(p: Option<&str>) -> Result<String, McpError> {
    match p {
        Some(p) if p.len() > schedules::MAX_MESSAGE => Err(invalid(format!(
            "prompt is longer than {} bytes",
            schedules::MAX_MESSAGE
        ))),
        Some(p) if !p.trim().is_empty() => Ok(hqc_proto::replace_nul(p).into_owned()),
        Some(_) => Err(invalid("prompt is empty")),
        None => Err(invalid("arming needs `prompt`, the task of every run")),
    }
}

/// When a trigger wakes on its own: by `cron` in `timezone`, next at `next_run`.
struct When {
    cron: Option<String>,
    timezone: String,
    next_run: Option<DateTime<Utc>>,
}

/// `cron` in `timezone` (IANA; the owner's when absent), checked as a schedule's is.
async fn when(
    app: &AppState,
    owner: Uuid,
    cron: Option<&str>,
    timezone: Option<&str>,
) -> Result<When, McpError> {
    let timezone = match timezone {
        Some(t) => t.to_string(),
        None => schedules::owner_timezone(app, owner)
            .await
            .map_err(internal)?,
    };
    let tz = schedules::parse_tz(&timezone).map_err(invalid)?;
    let next_run = match cron {
        Some(c) => Some(
            schedules::check_cron(
                &schedules::parse_cron(c).map_err(invalid)?,
                tz,
                app.clock.now(),
                app.config.limits.schedule_min_interval,
            )
            .map_err(invalid)?,
        ),
        None => None,
    };
    Ok(When {
        cron: cron.map(|c| c.trim().to_string()),
        timezone: tz.name().to_string(),
        next_run,
    })
}

/// A trigger to arm a session with.
struct NewTrigger {
    /// Derived from the call, so that its repeat finds it.
    id: Uuid,
    /// The session whose agent arms it.
    created_by: Uuid,
    prompt: String,
    when: When,
    /// The chain of the call, moved on, which its runs carry.
    chain: Chain,
}

/// Arms `s` (`to`) with `new`; a trigger of `new.id` already there (a repeated call, whose answer
/// was lost with its URL) gets a new token instead. The answer, and whether `s` was armed just
/// now. Another call that armed `s` since it was looked at wins: this one is `unavailable`.
async fn arm(
    app: &AppState,
    s: &SessionRow,
    to: &str,
    new: &NewTrigger,
) -> Result<(Value, bool), McpError> {
    let token = auth::new_secret(TOKEN_PREFIX);
    let inserted = sqlx::query(
        "INSERT INTO triggers
           (id, session_id, owner_id, token_hash, prompt, cron, timezone, next_run, created_by,
            chain)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10) ON CONFLICT DO NOTHING",
    )
    .bind(new.id)
    .bind(s.id)
    .bind(s.owner_id)
    .bind(hash_secret(&token))
    .bind(&new.prompt)
    .bind(&new.when.cron)
    .bind(&new.when.timezone)
    .bind(new.when.next_run)
    .bind(new.created_by)
    .bind(serde_json::to_value(&new.chain).map_err(internal)?)
    .execute(&app.db)
    .await
    .map_err(internal)?
    .rows_affected()
        == 1;
    if inserted {
        tracing::info!(session_id = %s.id, trigger_id = %new.id, "session armed");
        app.session_changed(s.id);
        let v = answer(app, s, to, Some(&token), new.when.next_run).await?;
        return Ok((v, true));
    }
    match row(&app.db, s.id).await.map_err(internal)? {
        Some(t) if t.id == new.id => {
            let token = rotated(app, s.id).await?;
            Ok((answer(app, s, to, Some(&token), t.next_run).await?, false))
        }
        _ => Err(unavailable(format!(
            "{to} is armed already; change its trigger with `session`"
        ))),
    }
}

/// A new token for the trigger of `session_id`: the old URL stops working. `None`: it has no
/// trigger.
async fn new_token(app: &AppState, session_id: Uuid) -> sqlx::Result<Option<String>> {
    let token = auth::new_secret(TOKEN_PREFIX);
    let replaced = sqlx::query(
        "UPDATE triggers SET token_hash = $2, updated_at = now() WHERE session_id = $1",
    )
    .bind(session_id)
    .bind(hash_secret(&token))
    .execute(&app.db)
    .await?
    .rows_affected();
    Ok((replaced > 0).then_some(token))
}

/// [`new_token`] for a call that looked at the trigger a moment ago.
async fn rotated(app: &AppState, session_id: Uuid) -> Result<String, McpError> {
    new_token(app, session_id)
        .await
        .map_err(internal)?
        .ok_or_else(|| unavailable("the session was disarmed meanwhile"))
}

/// Deletes the trigger of `session_id`; whether it had one. The session's agent, which started
/// with it, ends at its next quiet ([`restart_at_quiet`]).
async fn disarm(app: &AppState, session_id: Uuid) -> sqlx::Result<bool> {
    let deleted = sqlx::query("DELETE FROM triggers WHERE session_id = $1")
        .bind(session_id)
        .execute(&app.db)
        .await?
        .rows_affected()
        > 0;
    if deleted {
        tracing::info!(%session_id, "session disarmed");
        app.session_changed(session_id);
        restart_at_quiet(app, session_id);
    }
    Ok(deleted)
}

/// Puts the URL of `token` in `v` as `hook_url`. It starts with the hub's address as the
/// session's worker reaches it (`hello.hub_url`); a worker that does not say it gets the path
/// alone, with a `note`.
async fn put_url(app: &AppState, s: &SessionRow, v: &mut Value, token: &str) -> sqlx::Result<()> {
    let base: Option<Option<String>> = match s.worker_id {
        Some(w) => {
            sqlx::query_scalar("SELECT hub_url FROM workers WHERE id = $1")
                .bind(w)
                .fetch_optional(&app.db)
                .await?
        }
        None => None,
    };
    let path = format!("{HOOK_PATH}{token}");
    match base.flatten() {
        Some(base) => v["hook_url"] = json!(format!("{base}{path}")),
        None => {
            v["hook_url"] = json!(path);
            v["note"] = json!(
                "the session's worker is older and does not tell the hub's address: \
                 hook_url is the path on the hub's address"
            );
        }
    }
    Ok(())
}

/// The answer about the trigger of `s` (`to`): its URL when the call made `token`, and the next
/// time of its `cron`.
async fn answer(
    app: &AppState,
    s: &SessionRow,
    to: &str,
    token: Option<&str>,
    next_run: Option<DateTime<Utc>>,
) -> Result<Value, McpError> {
    let mut v = json!({ "session": to });
    if let Some(token) = token {
        put_url(app, s, &mut v, token).await.map_err(internal)?;
    }
    if let Some(t) = next_run {
        v["next_run"] = json!(t);
    }
    Ok(v)
}

/// `DELETE /api/sessions/{id}/trigger` (SPEC §6): the owner disarms the session; `204`, `404` for
/// a session that is not theirs or has no trigger. Its URL stops working at once.
pub async fn revoke(
    State(app): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    let s = crate::api::session_for(&app, &user, id).await?;
    match disarm(&app, s.id).await? {
        true => Ok(StatusCode::NO_CONTENT),
        false => Err(ApiError::NotFound),
    }
}

/// `POST /api/sessions/{id}/trigger/url` (SPEC §6): the owner gives the trigger a new URL, which
/// is answered (`{hook_url, note?}`, as the tool's); the old one stops working at once. `404` as
/// for [`revoke`].
pub async fn new_url(
    State(app): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let s = crate::api::session_for(&app, &user, id).await?;
    let token = new_token(&app, s.id).await?.ok_or(ApiError::NotFound)?;
    tracing::info!(session_id = %s.id, "trigger has a new url");
    let mut v = json!({});
    put_url(&app, &s, &mut v, &token).await?;
    Ok(Json(v))
}

// ---------------------------------------------------------------- hqc_trigger_memory

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MemoryArgs {
    text: String,
}

/// `hqc_trigger_memory(text)` (SPEC §7): the memory of the calling session's trigger, replaced
/// whole and marked saved for the run under way; `{saved: true}`. Refused in a session without a
/// trigger.
pub async fn memory_tool(
    app: &AppState,
    caller: &SessionRow,
    c: &McpCall,
) -> Result<Answer, McpError> {
    let a: MemoryArgs = args(c.args.clone())?;
    if a.text.len() > MAX_TRIGGER_MEMORY {
        return Err(invalid(format!(
            "the memory is {} bytes, more than {MAX_TRIGGER_MEMORY}",
            a.text.len()
        )));
    }
    let saved = sqlx::query(
        "UPDATE triggers SET memory = $2, memory_saved = true, updated_at = now()
         WHERE session_id = $1",
    )
    .bind(caller.id)
    .bind(hqc_proto::replace_nul(&a.text).as_ref())
    .execute(&app.db)
    .await
    .map_err(internal)?
    .rows_affected();
    if saved == 0 {
        return Err(unavailable(
            "this session has no trigger; hqc_trigger arms one",
        ));
    }
    Ok(Answer::Now(json!({ "saved": true })))
}

// ---------------------------------------------------------------- wakes and runs

/// `POST /worker/hook/{token}` (SPEC §16): the trigger of the token marked woken, `202`; `404`
/// for a token of no trigger. No person signs in and the body is never read. Only the call that
/// makes the wake pending writes the row and hands it to [`settle`]: a wake that waits already
/// stays as it is, and the session's next quiet or the hub cron's [`pass`] runs it. An address
/// makes at most [`HOOK_CALLS_PER_MIN`] calls a minute (`429` over them), and at most
/// [`HOOK_PERMITS`] lookups run at once (`503` without a permit), so that a burst of calls holds
/// no more connections than those. Bad tokens count against the address in a bucket of their own
/// (SPEC §20): an address with too many in the last minute gets `429` without a lookup, and a
/// token of another shape never reaches the database.
pub async fn doorbell(
    State(app): State<AppState>,
    ClientIp(ip): ClientIp,
    Path(token): Path<String>,
) -> ApiResult<StatusCode> {
    let max_failures = app.config.limits.ws_auth_failures_per_min;
    if app.limiter.exhausted(HOOK_FAILURES, &ip, max_failures)
        || !app.limiter.allow(HOOK_CALLS, &ip, HOOK_CALLS_PER_MIN)
    {
        return Err(ApiError::TooManyRequests);
    }
    let refuse = || {
        app.limiter.allow(HOOK_FAILURES, &ip, max_failures);
        ApiError::NotFound
    };
    if !auth::is_secret(&token, TOKEN_PREFIX) {
        return Err(refuse());
    }
    let _permit = app
        .trigger_hooks
        .try_acquire()
        .map_err(|_| ApiError::Busy)?;
    let hash = hash_secret(&token);
    let marked: Option<Uuid> = sqlx::query_scalar(
        "UPDATE triggers SET pending = 'hook', updated_at = now()
         WHERE token_hash = $1 AND pending IS NULL RETURNING session_id",
    )
    .bind(&hash)
    .fetch_optional(&app.db)
    .await?;
    let known = match marked {
        Some(_) => true,
        None => {
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM triggers WHERE token_hash = $1)")
                .bind(&hash)
                .fetch_one(&app.db)
                .await?
        }
    };
    if !known {
        return Err(refuse());
    }
    if let Some(session_id) = marked {
        settle(&app, session_id);
    }
    Ok(StatusCode::ACCEPTED)
}

/// Whether the session is quiet (SPEC §17.3): its worker has been connected for [`SETTLE`] at
/// least, VS Code does not drive it and the owner has not paused it (a run would wait there, and
/// must not spend a run of the hour meanwhile), its agent runs no turn, no subagent and no
/// background task and waits on no wakeup it armed, no input of the session waits on the hub, and
/// none it took in the last 30 s is without the end of its turn. A cron job the agent armed always
/// has a next time: it does not count.
///
/// The last condition is for the `ack` of an input: it marks the input delivered and opens its
/// turn in two writes, and a step runs beside the worker's frames, so it may read the session
/// between them, with nothing pending and no turn open. A turn ends with a `status` or a final
/// `agent.message` in reply to its input, or is lost after the input was taken; an input that
/// joined a running turn or was taken quietly has no turn of its own, and one older than 30 s
/// whose turn ended naming no input does not hold the session.
async fn quiet(app: &AppState, conn: &mut PgConnection, s: &SessionRow) -> sqlx::Result<bool> {
    let settled = s
        .worker_id
        .and_then(|w| app.workers.get(w))
        .is_some_and(|worker| app.clock.now() - worker.connected_at >= SETTLE);
    let wakeup = app.live_agents_of(s.id).is_some_and(|live| {
        live["agents"]
            .as_array()
            .is_some_and(|rows| rows.iter().any(|r| r["kind"] == "wakeup"))
    });
    if !settled
        || s.locked_by == "vscode"
        || s.paused_at.is_some()
        || s.turn_open
        || s.subagents > 0
        || s.background_tasks > 0
        || wakeup
    {
        return Ok(false);
    }
    let waiting: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM events e WHERE e.session_id = $1
           AND (e.delivery = 'pending'
             OR (e.delivery = 'delivered' AND e.delivered_at > now() - interval '30 seconds'
               AND e.type IN ('user.message', 'peer.message')
               AND e.payload->>'joined' IS DISTINCT FROM 'true'
               AND e.payload->>'quiet' IS DISTINCT FROM 'true'
               AND NOT EXISTS (SELECT 1 FROM events a WHERE a.session_id = e.session_id
                 AND a.seq > e.seq
                 AND ((a.type = 'status' AND a.payload->>'state' IN ('idle', 'error')
                       AND a.payload->>'in_reply_to' = e.event_id::text)
                   OR (a.type = 'agent.message' AND a.payload->>'final' = 'true'
                       AND a.payload->>'in_reply_to' = e.event_id::text)
                   OR (a.type = 'system' AND a.payload->>'code' = 'turn_lost'
                       AND a.created_at >= e.delivered_at))))))",
    )
    .bind(s.id)
    .fetch_one(conn)
    .await?;
    Ok(!waiting)
}

/// What a [`step`] decided under the trigger's lock and does once it is committed: the feed's
/// lines and the inputs of the session go through connections of their own, which the holder of
/// the lock does not wait for.
struct Todo {
    t: TriggerRow,
    /// The run under way ended without saving its memory.
    unsaved: bool,
    /// The run under way is reminded to save its memory.
    remind: bool,
    /// A wake was dropped over the owner's runs per hour, and the feed says so.
    dropped: bool,
    /// A run starts, woken so.
    run: Option<Wake>,
}

/// The trigger of `session_id` moves on, under its row's lock: at the session's quiet a run under
/// way ends (or, once, reminds its agent to save the memory first), and a pending wake starts the
/// next run. A process to restart for its tools ([`restart_at_quiet`]) ends first, at a quiet.
/// Called by [`drive`] alone: the lock holder reads through its transaction, and what takes
/// connections of its own comes after the commit.
async fn step(app: &AppState, session_id: Uuid) -> anyhow::Result<()> {
    let restart = app.trigger_restarts.lock().unwrap().contains(&session_id);
    // Most sessions have no trigger, and an armed one is idle most of the time: no transaction.
    if !restart {
        let open: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM triggers WHERE session_id = $1
               AND (run_started_at IS NOT NULL OR pending IS NOT NULL))",
        )
        .bind(session_id)
        .fetch_one(&app.db)
        .await?;
        if !open {
            return Ok(());
        }
    }
    let mut tx = app.db.begin().await?;
    let t: Option<TriggerRow> = sqlx::query_as(&format!(
        "SELECT {COLUMNS} FROM triggers WHERE session_id = $1 FOR UPDATE"
    ))
    .bind(session_id)
    .fetch_optional(&mut *tx)
    .await?;
    let t = t.filter(|t| t.run_started_at.is_some() || t.pending.is_some());
    if t.is_none() && !restart {
        return Ok(());
    }
    // Read under the trigger's lock: inputs a run stored meanwhile make the session busy.
    let Some(s) = db::session(&mut *tx, session_id).await? else {
        app.trigger_restarts.lock().unwrap().remove(&session_id);
        return Ok(());
    };
    let quiet = quiet(app, &mut tx, &s).await?;
    let todo = match t {
        Some(t) if quiet => Some(decide(app, &mut tx, &s, t).await?),
        _ => None,
    };
    tx.commit().await?;
    // Taken off once the step stands: a step that failed leaves the restart to the next quiet.
    if quiet && restart {
        app.trigger_restarts.lock().unwrap().remove(&session_id);
        if let Some(conn) = s.worker_id.and_then(|w| app.workers.get(w)) {
            conn.kill(session_id).await;
            tracing::info!(%session_id, "trigger armed or disarmed: the agent's process ends");
        }
    }
    if let Some(todo) = todo {
        carry_out(app, &s, todo).await?;
    }
    Ok(())
}

/// What a quiet session's trigger `t` does next, written to its row through `conn`: the run under
/// way ends, unless its agent is reminded once to save the memory first; then a pending wake
/// starts a run, or is dropped in a session that decides other sessions' permissions (it takes no
/// other work) and over the owner's runs per hour.
async fn decide(
    app: &AppState,
    conn: &mut PgConnection,
    s: &SessionRow,
    t: TriggerRow,
) -> anyhow::Result<Todo> {
    let now = app.clock.now();
    let mut todo = Todo {
        unsaved: false,
        remind: false,
        dropped: false,
        run: None,
        t,
    };
    let t = &todo.t;
    let (mut run_started_at, mut memory_saved, mut reminded) =
        (t.run_started_at, t.memory_saved, t.reminded);
    let (mut pending, mut dropped_at) = (t.pending.clone(), t.dropped_at);
    if run_started_at.is_some() && !memory_saved && !reminded {
        reminded = true;
        todo.remind = true;
    } else {
        if run_started_at.is_some() {
            todo.unsaved = !memory_saved;
            tracing::info!(session_id = %s.id, memory_saved, "trigger run ended");
            (run_started_at, memory_saved, reminded) = (None, false, false);
        }
        if let Some(wake) = pending.take().as_deref().and_then(Wake::parse) {
            // A dropped wake leaves `pending` empty, so every call to the URL is a wake again.
            if db::is_approver(&mut *conn, s.id).await? {
                tracing::debug!(
                    session_id = %s.id,
                    "trigger wake dropped: the session decides other sessions' permissions"
                );
            } else if !schedules::spend_run(app, t.owner_id, now) {
                // The warning, like the feed's line, once per window.
                if dropped_at.is_none_or(|d| now - d >= schedules::RUN_WINDOW) {
                    tracing::warn!(
                        session_id = %s.id,
                        owner_id = %t.owner_id,
                        "trigger wake dropped: the owner's runs per hour are used up"
                    );
                    dropped_at = Some(now);
                    todo.dropped = true;
                }
            } else {
                // The run's own: a save of the memory outside a run does not count for it.
                (run_started_at, memory_saved, reminded) = (Some(now), false, false);
                todo.run = Some(wake);
                tracing::info!(session_id = %s.id, wake = wake.as_str(), "trigger run started");
            }
        }
    }
    sqlx::query(
        "UPDATE triggers SET run_started_at = $2, memory_saved = $3, reminded = $4, pending = $5,
            dropped_at = $6, updated_at = now()
         WHERE id = $1",
    )
    .bind(t.id)
    .bind(run_started_at)
    .bind(memory_saved)
    .bind(reminded)
    .bind(pending)
    .bind(dropped_at)
    .execute(conn)
    .await?;
    Ok(todo)
}

/// What [`decide`] left for after the commit: the feed's lines, the reminder, a run's two inputs,
/// and the delivery of what it stored.
async fn carry_out(app: &AppState, s: &SessionRow, todo: Todo) -> anyhow::Result<()> {
    let t = &todo.t;
    if todo.unsaved {
        events::system(app, s, "trigger_memory_unsaved", UNSAVED).await?;
    }
    if todo.dropped {
        let limit = app.config.limits.schedule_runs_per_owner_hour;
        let text = format!(
            "A wake of the trigger was dropped: the {limit} runs per hour of schedules and \
             triggers are used up."
        );
        events::system(app, s, "trigger_run_dropped", &text).await?;
    }
    if todo.remind {
        input(app, s, t, format!("{HEADER} · reminder]\n\n{REMINDER}")).await?;
        tracing::info!(session_id = %s.id, "trigger run reminded to save its memory");
    }
    if let Some(wake) = todo.run {
        db::clear_turn_error(&app.db, s.id).await?;
        input(app, s, t, "/clear".into()).await?;
        input(app, s, t, run_text(t, wake, app.clock.now())).await?;
    }
    if todo.remind || todo.run.is_some() {
        delivery::kick(app, s.id, false).await;
    }
    app.session_changed(s.id);
    Ok(())
}

/// An input of the owner to `s` for its trigger `t`, pending delivery, with the trigger's chain.
async fn input(app: &AppState, s: &SessionRow, t: &TriggerRow, text: String) -> anyhow::Result<()> {
    events::store_hub_event_with_id(
        app,
        s,
        db::new_id(),
        events::user_author(t.owner_id),
        "user.message",
        json!({"text": text, "artifact_ids": [], "trigger_id": t.id}),
        Some("pending"),
        Some(t.chain.clone()),
    )
    .await?;
    Ok(())
}

/// The message of a run (SPEC §16): the header, which also keeps a prompt that starts with `/`
/// from running as a command, the prompt, the memory and what to do with it. The prompt and the
/// memory are stored as given, but a memory may echo what a run read from outside, so they enter
/// the message escaped ([`escaped`]).
fn run_text(t: &TriggerRow, wake: Wake, now: DateTime<Utc>) -> String {
    let mut text = format!(
        "{HEADER} · {} · {}]\n{NOTE}\n\n{}",
        wake.as_str(),
        now.to_rfc3339_opts(SecondsFormat::Secs, true),
        escaped(&t.prompt)
    );
    if !t.memory.is_empty() {
        text.push_str("\n\nMemory from the earlier runs:\n");
        text.push_str(&escaped(&t.memory));
    }
    text.push_str("\n\n");
    text.push_str(SAVE);
    text
}

/// `text` of a trigger's prompt or memory as the message of a run carries it: what reads as a
/// mark of the hub's (a room's, an approval request's, a peer's, a run's own header) cannot pass
/// for one.
fn escaped(text: &str) -> String {
    use hqc_proto::lookalike::{escape, PEER_ESCAPED, PEER_MARK};
    let text = escape(&crate::rooms::escape(text), PEER_MARK, PEER_ESCAPED);
    escape(&text, HEADER, HEADER_ESCAPED)
}

/// Looks at the trigger of `session_id` after an event that may have made the session quiet: the
/// end or the loss of a turn, the worker's `session.state` or `subagents.live`, a wake, a pass of
/// the hub cron. It only marks the session: its steps run in a task of their own ([`drive`]), one
/// at a time, and a call while they run asks for one more instead of waiting. So the worker's
/// frames never wait on them, however often the session is woken, and the hub cron waits only
/// where it sets a due `cron`'s next time ([`fire`]), for the step's short transaction on the row.
pub fn settle(app: &AppState, session_id: Uuid) {
    {
        let mut steps = app.trigger_steps.lock().unwrap();
        if let Some(again) = steps.get_mut(&session_id) {
            *again = true;
            return;
        }
        steps.insert(session_id, false);
    }
    let app = app.clone();
    tokio::spawn(async move { drive(&app, session_id).await });
}

/// The steps of `session_id` while it holds the place in `trigger_steps` that [`settle`] took: one
/// more as long as one was asked for meanwhile. Failures are logged.
async fn drive(app: &AppState, session_id: Uuid) {
    // The place is given up under the same lock that a call asking for one more step takes, so no
    // such call is lost; and also if the task panics.
    let mut place = Stepping {
        app,
        session_id,
        held: true,
    };
    loop {
        if let Err(e) = step(app, session_id).await {
            tracing::error!(%session_id, error = %e, "trigger");
        }
        let mut steps = app.trigger_steps.lock().unwrap();
        match steps.get_mut(&session_id) {
            Some(again) if *again => *again = false,
            _ => {
                steps.remove(&session_id);
                place.held = false;
                return;
            }
        }
    }
}

/// The place of a session in `trigger_steps` while [`drive`] runs its steps.
struct Stepping<'a> {
    app: &'a AppState,
    session_id: Uuid,
    /// Not given up yet.
    held: bool,
}

impl Drop for Stepping<'_> {
    fn drop(&mut self) {
        if self.held {
            self.app
                .trigger_steps
                .lock()
                .unwrap()
                .remove(&self.session_id);
        }
    }
}

/// The session was armed or disarmed: its agent's process, which started with the other
/// `trigger`, ends now if the session is quiet, else at its next quiet (SPEC §5.3).
fn restart_at_quiet(app: &AppState, session_id: Uuid) {
    app.trigger_restarts.lock().unwrap().insert(session_id);
    settle(app, session_id);
}

/// The session was archived: its trigger goes, and its process, which the archive ends, needs no
/// restart.
pub async fn session_archived(app: &AppState, session_id: Uuid) -> sqlx::Result<()> {
    app.trigger_restarts.lock().unwrap().remove(&session_id);
    sqlx::query("DELETE FROM triggers WHERE session_id = $1")
        .bind(session_id)
        .execute(&app.db)
        .await?;
    Ok(())
}

/// The hub cron's pass at `now` ([`schedules::run_due`]): due `cron`s wake their sessions, then
/// every trigger with a run under way or a wake waiting (a wake of a due `cron`, and one that came
/// while the session was not quiet), and every process to restart, is handed to [`settle`] for a
/// quiet no event reported (a worker that connected again within [`SETTLE`]). `from_loop`: the
/// loop's pass on the system clock, which leaves the runs to a test that set the clock meanwhile.
pub(crate) async fn pass(
    app: &AppState,
    now: DateTime<Utc>,
    from_loop: bool,
) -> anyhow::Result<()> {
    let due: Vec<Uuid> = sqlx::query_scalar(
        "SELECT session_id FROM triggers WHERE next_run <= $1 ORDER BY next_run LIMIT 500",
    )
    .bind(now)
    .fetch_all(&app.db)
    .await?;
    for session_id in due {
        if let Err(e) = fire(app, session_id, now, from_loop).await {
            tracing::error!(%session_id, error = %e, "trigger cron failed");
        }
    }
    if from_loop && app.clock.is_set() {
        return Ok(());
    }
    let mut open: Vec<Uuid> = sqlx::query_scalar(
        "SELECT session_id FROM triggers WHERE run_started_at IS NOT NULL OR pending IS NOT NULL",
    )
    .fetch_all(&app.db)
    .await?;
    open.extend(app.trigger_restarts.lock().unwrap().iter().copied());
    open.sort();
    open.dedup();
    for session_id in open {
        settle(app, session_id);
    }
    Ok(())
}

/// A due `cron` of the trigger of `session_id`: its next time set and the trigger woken (`pending`,
/// which the rest of [`pass`] hands on), unless the hub was down at its time (found more than
/// [`schedules::MISSED_AFTER`] late).
async fn fire(
    app: &AppState,
    session_id: Uuid,
    now: DateTime<Utc>,
    from_loop: bool,
) -> anyhow::Result<()> {
    let mut tx = app.db.begin().await?;
    let t: Option<(Option<String>, String, DateTime<Utc>)> = sqlx::query_as(
        "SELECT cron, timezone, next_run FROM triggers WHERE session_id = $1 AND next_run <= $2
         FOR UPDATE",
    )
    .bind(session_id)
    .bind(now)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((cron, timezone, due)) = t else {
        return Ok(());
    };
    if from_loop && app.clock.is_set() {
        // A test set the clock: the run is the test's.
        return Ok(());
    }
    let missed = now - due > schedules::MISSED_AFTER;
    sqlx::query(
        "UPDATE triggers SET next_run = $2,
            pending = CASE WHEN $3 THEN pending ELSE COALESCE(pending, 'cron') END,
            updated_at = now()
         WHERE session_id = $1",
    )
    .bind(session_id)
    .bind(schedules::next_after(cron.as_deref(), &timezone, now))
    .bind(missed)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    app.session_changed(session_id);
    if missed {
        tracing::warn!(%session_id, %due, "trigger cron missed, skipped");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn trigger(memory: &str) -> TriggerRow {
        TriggerRow {
            id: Uuid::nil(),
            owner_id: Uuid::nil(),
            prompt: "/deploy the fix".into(),
            memory: memory.into(),
            cron: None,
            timezone: "UTC".into(),
            next_run: None,
            run_started_at: None,
            memory_saved: false,
            reminded: false,
            pending: None,
            chain: Value::Null,
            dropped_at: None,
        }
    }

    #[test]
    fn the_run_text_heads_the_prompt_and_ends_with_the_memory() {
        let now = DateTime::parse_from_rfc3339("2026-12-13T09:14:07.5Z")
            .unwrap()
            .with_timezone(&Utc);
        assert_eq!(
            run_text(&trigger(""), Wake::Hook, now),
            format!(
                "[hqc trigger run · hook · 2026-12-13T09:14:07Z]\n{NOTE}\n\n/deploy the fix\n\n{SAVE}"
            )
        );
        assert_eq!(
            run_text(&trigger("disk was full"), Wake::Cron, now),
            format!(
                "[hqc trigger run · cron · 2026-12-13T09:14:07Z]\n{NOTE}\n\n/deploy the fix\n\n\
                 Memory from the earlier runs:\ndisk was full\n\n{SAVE}"
            )
        );
        assert_eq!(Wake::parse("cron"), Some(Wake::Cron));
        assert_eq!(Wake::parse(Wake::Hook.as_str()), Some(Wake::Hook));
        assert_eq!(Wake::parse("bell"), None);
    }

    #[test]
    fn hook_tokens_have_the_secret_shape() {
        let t = auth::new_secret(TOKEN_PREFIX);
        assert!(auth::is_secret(&t, TOKEN_PREFIX));
        assert!(!auth::is_secret(&t[..t.len() - 1], TOKEN_PREFIX));
        assert!(!auth::is_secret(
            &t.replacen(TOKEN_PREFIX, "hqcw_", 1),
            TOKEN_PREFIX
        ));
        assert!(!auth::is_secret(
            &format!("{}!", &t[..t.len() - 1]),
            TOKEN_PREFIX
        ));
    }
}
