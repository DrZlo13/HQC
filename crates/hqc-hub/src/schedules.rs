//! Scheduled messages and the hub cron (SPEC §3 ScheduledMessage, §16): `hqc_schedule`,
//! `/api/schedules` and the loop that sends them.
//!
//! - A schedule sends `message` into its session as a `user.message` of the owner, with
//!   `schedule_id` in the payload (the client marks it), through the normal delivery path:
//!   `pending`, then `session.input` when the worker is there.
//! - When: once at `at` (RFC 3339), or by `cron` (5 fields, [`croner`]) in `timezone` (IANA,
//!   [`chrono_tz`]; the owner's by default). DST follows Vixie cron: a fixed time in the
//!   skipped hour runs right after the gap, one in the repeated hour runs once. `PATCH` may
//!   change it ([`decide`]).
//! - `next_run` lives in the table, so the loop survives a restart. A run found more than
//!   [`MISSED_AFTER`] late was missed (the hub was down): with `catch_up` it is sent once,
//!   otherwise skipped; either way the next run is the first one after now.
//! - A run is sent at most once: the loop locks the row while it sends, and the event's id is
//!   derived from the schedule and the run time ([`run_event_id`]), so a run repeated after a
//!   crash stores nothing. A paused (`enabled: false`) or deleted schedule never fires; a
//!   deleted session takes its schedules with it (`ON DELETE CASCADE`).
//! - A target that is archived, or driven from VS Code, takes no input (SPEC §6, §9.3): the
//!   run is skipped. So is a `cron` run while the target is paused (§17.3) or the run before it is
//!   still `pending` (§16); an `at` run is stored and waits.
//! - Limits (SPEC §20): `Limits::schedules_per_owner` (the schedules that may still run; counted
//!   and stored under the owner's lock), `Limits::schedule_min_interval`, [`MAX_MESSAGE`].
//! - A schedule an agent creates keeps the chain of its call, moved on like a send (SPEC
//!   §7.1); its runs carry it, so a turn they start continues that chain.

use std::{str::FromStr, sync::Mutex, time::Duration};

use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    Json,
};
use chrono::{DateTime, TimeDelta, Utc};
use chrono_tz::Tz;
use croner::{
    parser::{CronParser, Seconds, Year},
    Cron,
};
use hqc_proto::{
    api::{CreateSchedule, PatchSchedule, Schedule, ScheduleList},
    event::{Chain, LiveSchedule},
    frame::{McpCall, McpError},
    mcp::error_code,
};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::{FromRow, PgExecutor};
use uuid::Uuid;

use crate::{
    app::{AppState, Notice},
    auth::CurrentUser,
    db::{self, SessionRow},
    delivery,
    error::{ApiError, ApiResult},
    events,
    mcp::{args, internal, Answer},
};

/// A run found this late was missed: the hub was down at its time.
pub const MISSED_AFTER: TimeDelta = TimeDelta::minutes(2);
/// Longest `message`, in bytes.
pub const MAX_MESSAGE: usize = 16 * 1024;
/// How often the loop looks for due runs.
pub const TICK: Duration = Duration::from_secs(10);
/// Runs of a `cron` looked at by the [`check_cron`] check of the minimum interval.
const INTERVAL_SAMPLE: usize = 100;

/// The hub's clock for schedules: the system time, or a time a test set.
#[derive(Default)]
pub struct Clock(Mutex<Option<DateTime<Utc>>>);

impl Clock {
    pub fn now(&self) -> DateTime<Utc> {
        self.0.lock().unwrap().unwrap_or_else(Utc::now)
    }

    /// From now on the clock shows `t`, and [`cron_loop`] leaves the runs to the test, which
    /// calls [`run_due`] itself. Set it before creating schedules.
    pub fn set(&self, t: DateTime<Utc>) {
        *self.0.lock().unwrap() = Some(t);
    }

    pub(crate) fn is_set(&self) -> bool {
        self.0.lock().unwrap().is_some()
    }
}

// ---------------------------------------------------------------- when

/// The 5-field parser: no seconds, no year.
pub(crate) fn parse_cron(pattern: &str) -> Result<Cron, String> {
    CronParser::builder()
        .seconds(Seconds::Disallowed)
        .year(Year::Disallowed)
        .build()
        .parse(pattern.trim())
        .map_err(|e| format!("cron {pattern:?}: {e}"))
}

pub fn parse_tz(name: &str) -> Result<Tz, String> {
    Tz::from_str(name.trim()).map_err(|_| format!("unknown time zone {name:?}"))
}

/// The first run of `cron` in `tz` strictly after `after`.
pub fn next_cron(cron: &Cron, tz: Tz, after: DateTime<Utc>) -> Option<DateTime<Utc>> {
    cron.find_next_occurrence(&after.with_timezone(&tz), false)
        .ok()
        .map(|t| t.with_timezone(&Utc))
}

/// The first run of `cron` in `timezone` strictly after `t`; `None` without a `cron`, or for a
/// pattern or a zone that broke.
pub(crate) fn next_after(
    cron: Option<&str>,
    timezone: &str,
    t: DateTime<Utc>,
) -> Option<DateTime<Utc>> {
    next_cron(&parse_cron(cron?).ok()?, parse_tz(timezone).ok()?, t)
}

/// `cron` checked for runs at least `min_interval` apart (`Limits::schedule_min_interval`) over
/// its next runs; the first run after `now`.
pub(crate) fn check_cron(
    cron: &Cron,
    tz: Tz,
    now: DateTime<Utc>,
    min_interval: TimeDelta,
) -> Result<DateTime<Utc>, String> {
    let first = next_cron(cron, tz, now).ok_or("the cron pattern never runs")?;
    let mut prev = first;
    for _ in 1..INTERVAL_SAMPLE {
        let Some(next) = next_cron(cron, tz, prev) else {
            break;
        };
        if next - prev < min_interval {
            return Err(format!(
                "runs {} minutes apart; the minimum is {} minutes",
                (next - prev).num_minutes(),
                min_interval.num_minutes()
            ));
        }
        prev = next;
    }
    Ok(first)
}

/// The checks of a schedule's text, on create and on change.
fn check_message(message: &str) -> Result<(), Refused> {
    if message.trim().is_empty() {
        return Err(Refused::Invalid("message is empty".into()));
    }
    if message.len() > MAX_MESSAGE {
        return Err(Refused::Invalid(format!(
            "message is longer than {MAX_MESSAGE} bytes"
        )));
    }
    Ok(())
}

/// The first run after `now` of a schedule's time, as `create` and `patch` take it: a `cron` in
/// `tz` with runs at least `min_interval` apart, or an `at` in the future.
fn first_run(
    cron: Option<&str>,
    at: Option<DateTime<Utc>>,
    tz: Tz,
    now: DateTime<Utc>,
    min_interval: TimeDelta,
) -> Result<DateTime<Utc>, Refused> {
    match (cron, at) {
        (Some(c), None) => {
            let cron = parse_cron(c).map_err(Refused::Invalid)?;
            check_cron(&cron, tz, now, min_interval).map_err(Refused::Invalid)
        }
        (None, Some(at)) if at > now => Ok(at),
        (None, Some(at)) => Err(Refused::Invalid(format!(
            "at {} is not in the future",
            at.to_rfc3339()
        ))),
        _ => Err(Refused::Invalid("give exactly one of at and cron".into())),
    }
}

/// What a new schedule asks for, before the checks.
struct NewSchedule {
    session_id: Uuid,
    /// The chain of the `hqc_schedule` call; `None` for a person's schedule.
    chain: Option<Chain>,
    /// The session whose agent made it; `None` for a person's schedule.
    created_by: Option<Uuid>,
    cron: Option<String>,
    at: Option<DateTime<Utc>>,
    timezone: String,
    message: String,
    catch_up: bool,
}

pub(crate) enum Refused {
    Invalid(String),
    Limit(String),
    Internal(anyhow::Error),
}

impl<E: Into<anyhow::Error>> From<E> for Refused {
    fn from(e: E) -> Self {
        Refused::Internal(e.into())
    }
}

impl Refused {
    pub(crate) fn mcp(self) -> McpError {
        match self {
            Refused::Invalid(m) => McpError::new(error_code::INVALID_ARGS, m),
            Refused::Limit(m) => McpError::new(error_code::LIMIT_EXCEEDED, m),
            Refused::Internal(e) => internal(e),
        }
    }

    fn api(self) -> ApiError {
        match self {
            Refused::Invalid(m) => ApiError::BadRequest(m),
            Refused::Limit(m) => ApiError::Conflict("schedule_limit", m),
            Refused::Internal(e) => ApiError::Internal(e),
        }
    }
}

/// Checks `n` and stores it under `id` for `owner`; a schedule with that id already there
/// (a repeated `mcp.call`) is returned as it is.
async fn create(
    app: &AppState,
    owner: Uuid,
    id: Uuid,
    n: NewSchedule,
) -> Result<ScheduleRow, Refused> {
    if let Some(row) = row(app, id).await? {
        return Ok(row);
    }
    check_message(&n.message)?;
    let tz = parse_tz(&n.timezone).map_err(Refused::Invalid)?;
    let next_run = first_run(
        n.cron.as_deref(),
        n.at,
        tz,
        app.clock.now(),
        app.config.limits.schedule_min_interval,
    )?;
    let _lock = app.owner_lock("schedule", owner).await;
    if let Some(row) = row(app, id).await? {
        return Ok(row);
    }
    check_limit(app, &app.db, owner).await?;
    sqlx::query(
        "INSERT INTO scheduled_messages
           (id, owner_id, session_id, cron, at, timezone, message, catch_up, next_run, chain,
            created_by)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11) ON CONFLICT (id) DO NOTHING",
    )
    .bind(id)
    .bind(owner)
    .bind(n.session_id)
    .bind(n.cron.as_deref().map(str::trim))
    .bind(n.at)
    .bind(tz.name())
    .bind(&n.message)
    .bind(n.catch_up)
    .bind(next_run)
    .bind(n.chain.as_ref().map(serde_json::to_value).transpose()?)
    .bind(n.created_by)
    .execute(&app.db)
    .await?;
    tracing::info!(%id, session_id = %n.session_id, %next_run, "schedule created");
    changed(app, n.session_id).await;
    row(app, id)
        .await?
        .ok_or_else(|| Refused::Internal(anyhow::anyhow!("schedule {id} vanished")))
}

/// Room for one more schedule of `owner` that may still run (`Limits::schedules_per_owner`).
/// Whoever stores on the answer holds the owner's "schedule" lock.
async fn check_limit(app: &AppState, db: impl PgExecutor<'_>, owner: Uuid) -> Result<(), Refused> {
    let active: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM scheduled_messages WHERE owner_id = $1 AND next_run IS NOT NULL",
    )
    .bind(owner)
    .fetch_one(db)
    .await?;
    let max_active = app.config.limits.schedules_per_owner;
    if active >= max_active {
        return Err(Refused::Limit(format!(
            "at most {max_active} schedules; delete some in the hqc client"
        )));
    }
    Ok(())
}

// ---------------------------------------------------------------- a change

/// The row `r` as the change `b` at `now` leaves it, `None` when it changes nothing; a field
/// equal to the stored one is no change. A new time (`cron`, `at`, or the zone of a `cron`) is
/// checked as on create and gives the next run; a `cron` resumed runs next after `now`.
fn decide(
    r: &ScheduleRow,
    b: &PatchSchedule,
    now: DateTime<Utc>,
    min_interval: TimeDelta,
) -> Result<Option<ScheduleRow>, Refused> {
    if b.cron.is_some() && b.at.is_some() {
        return Err(Refused::Invalid("give at most one of at and cron".into()));
    }
    let mut new = r.clone();
    if let Some(m) = b.message.as_ref().filter(|m| **m != r.message) {
        check_message(m)?;
        new.message = m.clone();
    }
    if let Some(c) = b.cron.as_deref().map(str::trim) {
        if r.cron.as_deref() != Some(c) {
            (new.cron, new.at) = (Some(c.into()), None);
        }
    }
    if let Some(at) = b.at.filter(|at| r.at != Some(*at)) {
        (new.cron, new.at) = (None, Some(at));
    }
    if let Some(name) = &b.timezone {
        new.timezone = parse_tz(name).map_err(Refused::Invalid)?.name().into();
    }
    new.enabled = b.enabled.unwrap_or(r.enabled);
    let zone_of_cron = new.cron.is_some() && new.timezone != r.timezone;
    if new.cron != r.cron || new.at != r.at || zone_of_cron {
        let tz = parse_tz(&new.timezone).map_err(Refused::Invalid)?;
        new.next_run = Some(first_run(
            new.cron.as_deref(),
            new.at,
            tz,
            now,
            min_interval,
        )?);
    } else if new.enabled && !r.enabled && r.cron.is_some() {
        new.next_run = r.next_after(now);
    }
    Ok((new != *r).then_some(new))
}

/// [`decide`] on the hub's clock and limits: a spent schedule that would run again needs room
/// in `schedules_per_owner`, as a new one does.
pub(crate) async fn planned(
    app: &AppState,
    db: impl PgExecutor<'_>,
    r: &ScheduleRow,
    b: &PatchSchedule,
) -> Result<Option<ScheduleRow>, Refused> {
    let new = decide(
        r,
        b,
        app.clock.now(),
        app.config.limits.schedule_min_interval,
    )?;
    if r.next_run.is_none() && new.as_ref().is_some_and(|n| n.next_run.is_some()) {
        check_limit(app, db, r.owner_id).await?;
    }
    Ok(new)
}

// ---------------------------------------------------------------- rows

#[derive(Debug, Clone, PartialEq, FromRow)]
pub struct ScheduleRow {
    pub id: Uuid,
    pub owner_id: Uuid,
    pub session_id: Uuid,
    pub cron: Option<String>,
    pub at: Option<DateTime<Utc>>,
    pub timezone: String,
    pub message: String,
    pub enabled: bool,
    pub catch_up: bool,
    pub next_run: Option<DateTime<Utc>>,
    pub last_run: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    /// The chain an agent's schedule carries (SPEC §7.1); `None` for a person's.
    pub chain: Option<Value>,
    /// The session whose agent made it (T40); `None` for a person's, and for an agent's
    /// whose creator was deleted or that predates 0.44.
    pub created_by: Option<Uuid>,
}

impl ScheduleRow {
    pub fn to_api(&self) -> Schedule {
        Schedule {
            id: self.id,
            owner_id: self.owner_id,
            session_id: self.session_id,
            cron: self.cron.clone(),
            at: self.at,
            timezone: self.timezone.clone(),
            message: self.message.clone(),
            enabled: self.enabled,
            catch_up: self.catch_up,
            next_run: self.next_run,
            last_run: self.last_run,
            created_at: self.created_at,
            updated_at: self.updated_at,
        }
    }

    /// The first run strictly after `t`; `None` for an `at` or a pattern that broke.
    fn next_after(&self, t: DateTime<Utc>) -> Option<DateTime<Utc>> {
        next_after(self.cron.as_deref(), &self.timezone, t)
    }
}

pub(crate) async fn row(app: &AppState, id: Uuid) -> sqlx::Result<Option<ScheduleRow>> {
    sqlx::query_as("SELECT * FROM scheduled_messages WHERE id = $1")
        .bind(id)
        .fetch_optional(&app.db)
        .await
}

pub(crate) async fn owner_timezone(app: &AppState, owner: Uuid) -> sqlx::Result<String> {
    sqlx::query_scalar("SELECT timezone FROM users WHERE id = $1")
        .bind(owner)
        .fetch_one(&app.db)
        .await
}

// ---------------------------------------------------------------- the tool

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ScheduleArgs {
    session: Option<String>,
    message: Option<String>,
    at: Option<String>,
    cron: Option<String>,
    timezone: Option<String>,
    #[serde(default)]
    catch_up: bool,
    /// Alone: the schedules this session made or that send into it (SPEC 0.403).
    #[serde(default)]
    list: bool,
    /// Alone: delete this schedule, one this session made (SPEC 0.403).
    delete: Option<String>,
}

impl ScheduleArgs {
    /// Anything but `list` and `delete` given.
    fn creates(&self) -> bool {
        self.session.is_some()
            || self.message.is_some()
            || self.at.is_some()
            || self.cron.is_some()
            || self.timezone.is_some()
            || self.catch_up
    }
}

/// `hqc_schedule(session, at|cron, message, timezone?, catch_up?)`: `{schedule_id, session,
/// next_run, timezone}`. Once per `request_id`: the schedule's id is the call's. `list: true`
/// alone lists, `delete` alone deletes ([`list_tool`], [`delete_tool`]).
pub async fn tool(app: &AppState, caller: &SessionRow, c: &McpCall) -> Result<Answer, McpError> {
    let a: ScheduleArgs = args(c.args.clone())?;
    let invalid = |m: &str| McpError::new(error_code::INVALID_ARGS, m);
    match (a.list, &a.delete) {
        (true, Some(_)) => return Err(invalid("give list or delete, not both")),
        (true, None) if a.creates() => return Err(invalid("list goes alone")),
        (true, None) => return list_tool(app, caller).await,
        (false, Some(_)) if a.creates() => return Err(invalid("delete goes alone")),
        (false, Some(id)) => return delete_tool(app, caller, id).await,
        (false, None) => {}
    }
    let (Some(session), Some(message)) = (a.session, a.message) else {
        return Err(invalid(
            "give session and message to schedule, list: true to list or delete to delete",
        ));
    };
    let id = crate::mcp::once_id(hqc_proto::mcp::SCHEDULE, caller.id, &c.request_id);
    let existing = row(app, id).await.map_err(internal)?;
    // The chain moves on as for a send (SPEC §7.1).
    let chain = match &existing {
        Some(_) => None,
        None => Some(crate::peers::outgoing_chain(app, caller, c, false).await?),
    };
    let (session_id, to) = match &existing {
        Some(r) => {
            let t = db::session(&app.db, r.session_id)
                .await
                .map_err(internal)?
                .ok_or_else(|| McpError::new(error_code::NOT_FOUND, "the session is gone"))?;
            (
                t.id,
                crate::peers::address(app, &t).await.map_err(internal)?,
            )
        }
        None => {
            let (t, to) = crate::peers::target(app, caller, &session).await?;
            crate::peers::not_of_my_room(caller, &t, &to)?;
            crate::approver::not_an_approver(app, caller, &t, &to).await?;
            (t.id, to)
        }
    };
    let at = match a.at.as_deref().map(str::trim) {
        None => None,
        Some(s) => Some(
            DateTime::parse_from_rfc3339(s)
                .map_err(|e| {
                    McpError::new(
                        error_code::INVALID_ARGS,
                        format!("at {s:?} is not an RFC 3339 time with an offset: {e}"),
                    )
                })?
                .with_timezone(&Utc),
        ),
    };
    let timezone = match a.timezone {
        Some(t) => t,
        None => owner_timezone(app, caller.owner_id)
            .await
            .map_err(internal)?,
    };
    let r = create(
        app,
        caller.owner_id,
        id,
        NewSchedule {
            session_id,
            chain,
            created_by: Some(caller.id),
            cron: a.cron,
            at,
            timezone,
            message,
            catch_up: a.catch_up,
        },
    )
    .await
    .map_err(Refused::mcp)?;
    Ok(Answer::Now(json!({
        "schedule_id": r.id,
        "session": to,
        "next_run": r.next_run,
        "timezone": r.timezone,
    })))
}

/// The address of session `id`, `None` once it is gone.
async fn address_of(app: &AppState, id: Uuid) -> Result<Option<String>, McpError> {
    match db::session(&app.db, id).await.map_err(internal)? {
        Some(s) => Ok(Some(
            crate::peers::address(app, &s).await.map_err(internal)?,
        )),
        None => Ok(None),
    }
}

/// `hqc_schedule(list: true)`: `{schedules}`, the owner's schedules this session made or that
/// send into it, the next due first, finished ones last; `mine` marks the ones it made, which
/// it may delete.
async fn list_tool(app: &AppState, caller: &SessionRow) -> Result<Answer, McpError> {
    let rows: Vec<ScheduleRow> = sqlx::query_as(
        "SELECT * FROM scheduled_messages
         WHERE owner_id = $1 AND (created_by = $2 OR session_id = $2)
         ORDER BY next_run ASC NULLS LAST, created_at",
    )
    .bind(caller.owner_id)
    .bind(caller.id)
    .fetch_all(&app.db)
    .await
    .map_err(internal)?;
    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        let mut v = json!({
            "schedule_id": r.id,
            "session": address_of(app, r.session_id).await?,
            "message": r.message,
            "timezone": r.timezone,
            "enabled": r.enabled,
            "next_run": r.next_run,
            "last_run": r.last_run,
            "mine": r.created_by == Some(caller.id),
        });
        if let Some(c) = &r.cron {
            v["cron"] = json!(c);
        }
        if let Some(at) = r.at {
            v["at"] = json!(at);
        }
        out.push(v);
    }
    Ok(Answer::Now(json!({ "schedules": out })))
}

/// `hqc_schedule(delete: id)`: `{schedule_id, deleted: true}`. Only a schedule this session made
/// (`created_by`); one the owner or another session made is `unavailable`, naming who made it.
/// A schedule that is not there (deleted already too) is `not_found`.
async fn delete_tool(app: &AppState, caller: &SessionRow, id: &str) -> Result<Answer, McpError> {
    let not_found = || McpError::new(error_code::NOT_FOUND, format!("no schedule {id}"));
    let Ok(uuid) = id.trim().parse::<Uuid>() else {
        return Err(not_found());
    };
    let r = match row(app, uuid).await.map_err(internal)? {
        Some(r) if r.owner_id == caller.owner_id => r,
        _ => return Err(not_found()),
    };
    if r.created_by != Some(caller.id) {
        // A person's schedule carries no chain; an agent's whose session was deleted lost
        // its `created_by`.
        let by = match r.created_by {
            None if r.chain.is_none() => "your owner".to_string(),
            None => "a deleted session".to_string(),
            Some(s) => match address_of(app, s).await? {
                Some(a) => format!("the session {a}"),
                None => "a deleted session".to_string(),
            },
        };
        return Err(McpError::new(
            error_code::UNAVAILABLE,
            format!(
                "schedule {uuid} was made by {by}, not by this session: only the session that \
                 made it or your owner (in the hqc client) deletes it"
            ),
        ));
    }
    sqlx::query("DELETE FROM scheduled_messages WHERE id = $1")
        .bind(uuid)
        .execute(&app.db)
        .await
        .map_err(internal)?;
    tracing::info!(id = %uuid, by = %caller.id, "schedule deleted by its agent");
    changed(app, r.session_id).await;
    Ok(Answer::Now(json!({ "schedule_id": uuid, "deleted": true })))
}

// ---------------------------------------------------------------- schedules.live

/// The session's `schedules.live` (SPEC §4): its enabled schedules with a next run, the next
/// one first, `due_in_ms` by [`Clock::now`]; empty when there are none.
pub async fn live_event(app: &AppState, session_id: Uuid) -> sqlx::Result<Value> {
    let rows: Vec<ScheduleRow> = sqlx::query_as(
        "SELECT * FROM scheduled_messages
         WHERE session_id = $1 AND enabled AND next_run IS NOT NULL
         ORDER BY next_run, created_at",
    )
    .bind(session_id)
    .fetch_all(&app.db)
    .await?;
    let now = app.clock.now();
    let schedules: Vec<LiveSchedule> = rows
        .into_iter()
        .filter_map(|r| {
            let due = (r.next_run? - now).num_milliseconds().max(0);
            Some(LiveSchedule {
                schedule_id: r.id,
                message: r.message,
                due_in_ms: due as u64,
                cron: r.cron,
                at: r.at,
                timezone: r.timezone,
            })
        })
        .collect();
    Ok(crate::app::transport_event(
        session_id,
        "schedules.live",
        json!({ "schedules": schedules }),
    ))
}

/// The schedules of the session changed: its subscribers get the whole list again. A list
/// that cannot be read is logged; the change itself stands.
async fn changed(app: &AppState, session_id: Uuid) {
    match live_event(app, session_id).await {
        Ok(event) => app.notify(Notice::Live { session_id, event }),
        Err(e) => tracing::error!(%session_id, error = %e, "schedules.live"),
    }
}

// ---------------------------------------------------------------- the API

async fn own_session(app: &AppState, user: &CurrentUser, id: Uuid) -> ApiResult<SessionRow> {
    match db::session(&app.db, id).await? {
        Some(s) if s.owner_id == user.id && !s.system => Ok(s),
        _ => Err(ApiError::NotFound),
    }
}

async fn own_schedule(app: &AppState, user: &CurrentUser, id: Uuid) -> ApiResult<ScheduleRow> {
    match row(app, id).await? {
        Some(r) if r.owner_id == user.id => Ok(r),
        _ => Err(ApiError::NotFound),
    }
}

#[derive(Deserialize)]
pub struct ListQuery {
    session_id: Option<Uuid>,
}

/// `GET /api/schedules?session_id=`: the user's schedules (of one session), the next due
/// first, finished ones last.
pub async fn list(
    State(app): State<AppState>,
    user: CurrentUser,
    Query(q): Query<ListQuery>,
) -> ApiResult<Json<ScheduleList>> {
    let rows: Vec<ScheduleRow> = sqlx::query_as(
        "SELECT * FROM scheduled_messages
         WHERE owner_id = $1 AND ($2::uuid IS NULL OR session_id = $2)
         ORDER BY next_run ASC NULLS LAST, created_at",
    )
    .bind(user.id)
    .bind(q.session_id)
    .fetch_all(&app.db)
    .await?;
    Ok(Json(ScheduleList {
        schedules: rows.iter().map(ScheduleRow::to_api).collect(),
    }))
}

/// `POST /api/schedules` → `201` and the schedule.
pub async fn create_api(
    State(app): State<AppState>,
    user: CurrentUser,
    Json(b): Json<CreateSchedule>,
) -> ApiResult<(StatusCode, Json<Schedule>)> {
    let s = own_session(&app, &user, b.session_id).await?;
    if s.archived {
        return Err(ApiError::Conflict(
            "archived",
            "the session is archived".into(),
        ));
    }
    let r = create(
        &app,
        user.id,
        db::new_id(),
        NewSchedule {
            session_id: s.id,
            chain: None,
            created_by: None,
            cron: b.cron,
            at: b.at,
            timezone: b.timezone.unwrap_or(user.timezone),
            message: b.message,
            catch_up: b.catch_up,
        },
    )
    .await
    .map_err(Refused::api)?;
    Ok((StatusCode::CREATED, Json(r.to_api())))
}

/// `PATCH /api/schedules/{id}` {enabled?, message?, cron?, at?, timezone?}: pause, resume,
/// replace the text or change the time ([`decide`]). A refusal (`400` for what `create` would
/// refuse, `409` over the limit) writes nothing. A `cron` resumed runs next after now: the runs
/// it missed while paused are not sent. A paused schedule given a new time stays paused.
pub async fn patch(
    State(app): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
    Json(b): Json<PatchSchedule>,
) -> ApiResult<Json<Schedule>> {
    let _lock = app.owner_lock("schedule", user.id).await;
    // The row stays locked, so a run of the cron loop is wholly before or after the change.
    let mut tx = app.db.begin().await?;
    let r: ScheduleRow = sqlx::query_as(
        "SELECT * FROM scheduled_messages WHERE id = $1 AND owner_id = $2 FOR UPDATE",
    )
    .bind(id)
    .bind(user.id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ApiError::NotFound)?;
    let Some(new) = planned(&app, &mut *tx, &r, &b)
        .await
        .map_err(Refused::api)?
    else {
        return Ok(Json(r.to_api()));
    };
    let stored: ScheduleRow = sqlx::query_as(
        "UPDATE scheduled_messages SET cron = $2, at = $3, timezone = $4, message = $5,
         enabled = $6, next_run = $7, updated_at = now() WHERE id = $1 RETURNING *",
    )
    .bind(id)
    .bind(&new.cron)
    .bind(new.at)
    .bind(&new.timezone)
    .bind(&new.message)
    .bind(new.enabled)
    .bind(new.next_run)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    if new.enabled != r.enabled {
        tracing::info!(%id, enabled = new.enabled, "schedule changed");
    }
    if new.message != r.message {
        tracing::info!(%id, "schedule text changed");
    }
    if (&new.cron, new.at, &new.timezone) != (&r.cron, r.at, &r.timezone) {
        tracing::info!(%id, next_run = ?new.next_run, "schedule time changed");
    }
    changed(&app, r.session_id).await;
    Ok(Json(stored.to_api()))
}

/// `DELETE /api/schedules/{id}` → `204`.
pub async fn delete(
    State(app): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    let r = own_schedule(&app, &user, id).await?;
    sqlx::query("DELETE FROM scheduled_messages WHERE id = $1")
        .bind(id)
        .execute(&app.db)
        .await?;
    tracing::info!(%id, "schedule deleted");
    changed(&app, r.session_id).await;
    Ok(StatusCode::NO_CONTENT)
}

// ---------------------------------------------------------------- the loop

/// Looks for due runs every [`TICK`].
pub async fn cron_loop(app: AppState) {
    let mut tick = tokio::time::interval(TICK);
    loop {
        tick.tick().await;
        if let Err(e) = pass(&app, None).await {
            tracing::error!(error = %e, "hub cron");
        }
    }
}

/// Sends (or skips) every run due by [`Clock::now`], and wakes the triggers due
/// ([`crate::triggers::pass`]); the number of schedule runs sent. A trigger's run starts in a
/// task of its own.
pub async fn run_due(app: &AppState) -> anyhow::Result<usize> {
    pass(app, Some(app.clock.now())).await
}

/// One pass at `now`; `None`: the loop's, on the system clock, which leaves the runs to a
/// test once it has set the clock (a pass already under way too: [`fire`] checks again).
async fn pass(app: &AppState, now: Option<DateTime<Utc>>) -> anyhow::Result<usize> {
    let from_loop = now.is_none();
    if from_loop && app.clock.is_set() {
        return Ok(0);
    }
    let now = now.unwrap_or_else(Utc::now);
    let due: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM scheduled_messages WHERE enabled AND next_run <= $1
         ORDER BY next_run LIMIT 500",
    )
    .bind(now)
    .fetch_all(&app.db)
    .await?;
    let mut sent = 0;
    for id in due {
        match fire(app, id, now, from_loop).await {
            Ok(Some(session_id)) => {
                sent += 1;
                delivery::kick(app, session_id, false).await;
            }
            Ok(None) => {}
            Err(e) => tracing::error!(%id, error = %e, "scheduled run failed"),
        }
    }
    crate::triggers::pass(app, now, from_loop).await?;
    Ok(sent)
}

/// The `event_id` of the run of schedule `id` due at `run`.
pub fn run_event_id(id: Uuid, run: DateTime<Utc>) -> Uuid {
    crate::mcp::once_id("schedule.run", id, &run.timestamp().to_string())
}

/// One due run of schedule `id`: sent or skipped, then the next run set. The row stays
/// locked meanwhile, so a pause or a delete waits for it and the loop does not run it twice.
/// The session the message went to, if it went.
async fn fire(
    app: &AppState,
    id: Uuid,
    now: DateTime<Utc>,
    from_loop: bool,
) -> anyhow::Result<Option<Uuid>> {
    let mut tx = app.db.begin().await?;
    let r: Option<ScheduleRow> = sqlx::query_as(
        "SELECT * FROM scheduled_messages WHERE id = $1 AND enabled AND next_run <= $2
         FOR UPDATE",
    )
    .bind(id)
    .bind(now)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(r) = r else {
        return Ok(None);
    };
    if from_loop && app.clock.is_set() {
        // A test set the clock before it created this row: the run is the test's.
        return Ok(None);
    }
    let due = r.next_run.unwrap_or(now);
    let missed = now - due > MISSED_AFTER;
    let mut sent = None;
    if missed && !r.catch_up {
        tracing::warn!(%id, %due, "scheduled run missed, skipped");
    } else {
        sent = send(app, &r, due).await?;
    }
    sqlx::query(
        "UPDATE scheduled_messages SET next_run = $2, last_run = COALESCE($3, last_run),
         updated_at = now() WHERE id = $1",
    )
    .bind(id)
    .bind(r.next_after(now))
    .bind(sent.map(|_| now))
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    changed(app, r.session_id).await;
    Ok(sent)
}

/// The run's `user.message` in the session, unless the session takes no input now.
async fn send(app: &AppState, r: &ScheduleRow, due: DateTime<Utc>) -> anyhow::Result<Option<Uuid>> {
    let Some(s) = db::session(&app.db, r.session_id).await? else {
        return Ok(None);
    };
    if s.archived || s.system || s.locked_by == "vscode" {
        tracing::warn!(id = %r.id, session_id = %s.id, archived = s.archived, locked_by = %s.locked_by,
            "scheduled run skipped: the session takes no input");
        return Ok(None);
    }
    // An approver takes no message of another session, and a run is the owner's message to it: one
    // an agent set, other than the approver itself, is skipped (SPEC 0.300).
    if r.chain.is_some() && r.created_by != Some(s.id) && db::is_approver(&app.db, s.id).await? {
        tracing::warn!(id = %r.id, session_id = %s.id, "scheduled run skipped: the session decides other sessions' permissions and takes no messages from sessions");
        return Ok(None);
    }
    if s.paused_at.is_some() && r.cron.is_some() {
        // Its runs would pile up for the resume; an `at` runs once and waits (SPEC §16, §17.3).
        tracing::warn!(id = %r.id, session_id = %s.id, "scheduled run skipped: the session is paused");
        return Ok(None);
    }
    if r.cron.is_some() && waits(app, r).await? {
        // A turn that waits for a usage limit takes hours: its runs would go one after another
        // once it ends (SPEC §16).
        tracing::warn!(id = %r.id, session_id = %s.id, "scheduled run skipped: the one before it still waits");
        return Ok(None);
    }
    db::clear_turn_error(&app.db, s.id).await?;
    let chain = r.chain.clone();
    let payload: Value = json!({"text": r.message, "artifact_ids": [], "schedule_id": r.id});
    let stored = events::store_hub_event_with_id(
        app,
        &s,
        run_event_id(r.id, due),
        events::user_author(r.owner_id),
        "user.message",
        payload,
        Some("pending"),
        chain,
    )
    .await?;
    if stored.is_some() {
        tracing::info!(id = %r.id, session_id = %s.id, %due, "scheduled message sent");
    }
    Ok(Some(s.id))
}

/// Whether a run of the schedule is stored and not yet taken by the session's agent.
async fn waits(app: &AppState, r: &ScheduleRow) -> anyhow::Result<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM events WHERE session_id = $1 AND delivery = 'pending'
                          AND payload->>'schedule_id' = $2)",
    )
    .bind(r.session_id)
    .bind(r.id.to_string())
    .fetch_one(&app.db)
    .await?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Limits;

    fn utc(s: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
    }

    fn runs(pattern: &str, tz: &str, from: &str, n: usize) -> Vec<String> {
        let cron = parse_cron(pattern).unwrap();
        let tz = parse_tz(tz).unwrap();
        let mut t = utc(from);
        (0..n)
            .map(|_| {
                t = next_cron(&cron, tz, t).unwrap();
                t.to_rfc3339()
            })
            .collect()
    }

    #[test]
    fn five_fields_only() {
        assert!(parse_cron("0 9 * * 1-5").is_ok());
        assert!(parse_cron("@daily").is_ok());
        assert!(parse_cron("0 0 9 * * *").is_err(), "seconds");
        assert!(parse_cron("0 9 * *").is_err());
        assert!(parse_cron("61 * * * *").is_err());
        assert!(parse_tz("Europe/Berlin").is_ok());
        assert!(parse_tz("Mars/Olympus").is_err());
    }

    #[test]
    fn a_daily_time_keeps_the_wall_clock_across_dst() {
        // Berlin: CET → CEST on 2026-03-29, CEST → CET on 2026-10-25.
        assert_eq!(
            runs("0 9 * * *", "Europe/Berlin", "2026-03-27T12:00:00Z", 3),
            [
                "2026-03-28T08:00:00+00:00",
                "2026-03-29T07:00:00+00:00",
                "2026-03-30T07:00:00+00:00"
            ]
        );
        assert_eq!(
            runs("0 9 * * *", "Europe/Berlin", "2026-10-24T12:00:00Z", 2),
            ["2026-10-25T08:00:00+00:00", "2026-10-26T08:00:00+00:00"]
        );
    }

    #[test]
    fn the_skipped_and_the_repeated_hour() {
        // 02:30 does not exist on 2026-03-29: right after the gap, 03:00 CEST.
        assert_eq!(
            runs("30 2 * * *", "Europe/Berlin", "2026-03-28T12:00:00Z", 2),
            ["2026-03-29T01:00:00+00:00", "2026-03-30T00:30:00+00:00"]
        );
        // 02:30 happens twice on 2026-10-25: once, the first time (CEST).
        assert_eq!(
            runs("30 2 * * *", "Europe/Berlin", "2026-10-24T12:00:00Z", 2),
            ["2026-10-25T00:30:00+00:00", "2026-10-26T01:30:00+00:00"]
        );
    }

    #[test]
    fn minimum_interval() {
        let tz = parse_tz("UTC").unwrap();
        let now = utc("2026-10-25T12:00:00Z");
        let min = Limits::default().schedule_min_interval;
        let check = |p: &str| check_cron(&parse_cron(p).unwrap(), tz, now, min);
        assert!(check("*/5 * * * *").is_ok());
        assert!(check("*/4 * * * *").is_err());
        assert!(check("* * * * *").is_err());
        // Close runs once a day are found too.
        assert!(check("0,1 9 * * *").is_err());
        assert!(check("0 0 30 2 *").is_err(), "never runs");
        // No minimum (`HQC_SCHEDULE_MIN_INTERVAL_MIN=off`): every minute is allowed.
        let none = |p: &str| check_cron(&parse_cron(p).unwrap(), tz, now, TimeDelta::zero());
        assert!(none("* * * * *").is_ok());
        assert!(none("0 0 30 2 *").is_err(), "never runs");
        assert_eq!(check("0 13 * * *").unwrap(), utc("2026-10-25T13:00:00Z"));
    }

    /// Cron input from an agent (T36): sparse and long patterns are checked in bounded time.
    #[test]
    fn hostile_patterns_are_cheap() {
        let tz = parse_tz("Pacific/Chatham").unwrap();
        let now = utc("2026-10-25T12:00:00Z");
        let long = (0..60).map(|m| m.to_string()).collect::<Vec<_>>().join(",");
        for p in [
            "0 0 29 2 1".to_string(),
            "0 0 31 4 *".to_string(),
            format!("{long} 0 1 1 *"),
            "59 23 31 12 0".to_string(),
        ] {
            let t = std::time::Instant::now();
            let _ = parse_cron(&p)
                .map(|c| check_cron(&c, tz, now, Limits::default().schedule_min_interval));
            assert!(
                t.elapsed() < Duration::from_secs(1),
                "{p}: {:?}",
                t.elapsed()
            );
        }
        assert!(parse_cron(&"1,".repeat(30_000)).is_err());
    }

    #[test]
    fn fake_clock() {
        let c = Clock::default();
        assert!((Utc::now() - c.now()).num_seconds().abs() < 5);
        c.set(utc("2026-01-01T00:00:00Z"));
        assert_eq!(c.now(), utc("2026-01-01T00:00:00Z"));
    }
}
