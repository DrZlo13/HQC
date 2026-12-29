//! What the owner's sessions spent and how long their agents worked (SPEC §6 "Usage"):
//! `GET /api/usage`, from their `usage` events and `session_work`.
//!
//! - Columns are of the time zone's calendar: the hours of today, the last 7 days, the days of
//!   this month, or all the time since the first `usage`, but no less than the other periods, by
//!   day, week or month. The current one is last.
//! - The calendar is counted here, not by Postgres: a browser may send an old name of its zone
//!   (`Asia/Calcutta`), which the zones of Postgres on Debian do not have.
//! - A cell is what one session spent and how long its agent worked in one column, a row of
//!   `models` what one model spent in the whole period, `model_cells` the same by column, and
//!   `hours` all of it by the hour of the zone's day. A `usage` with `cost_models` counts each
//!   of its models.
//! - Cost, at API prices: the runtime's own where it is there, the model is a Claude one and
//!   the session has no model provider (Claude Code prices a model it does not know at a
//!   made-up rate), else by the price table ([`crate::prices`]).
//! - A `usage` whose `cost_usd` is the session's running total and not the turn's cost counts by
//!   the turn's own tokens, at the table's prices: one without `session_cost_usd`, as workers
//!   before SPEC 0.28 sent, and one of a fork with both the same, the first turn of a fork whose
//!   runtime went on from its source's total. After a `/clear` of the fork both are the turn's.
//! - Only events of the session's own: what a fork copied is its source's. Sessions with no
//!   agent (rooms, the workers' service sessions) are left out.
//! - The events are read through the partial index `events_usage` (migration `0089`); the
//!   working time is kept by [`crate::db::insert_event_in`].

use std::collections::{BTreeMap, HashMap};

use axum::{
    extract::{Query, State},
    Json,
};
use chrono::{
    DateTime, Datelike, Months, NaiveDate, NaiveTime, TimeDelta, TimeZone, Timelike, Utc,
};
use chrono_tz::Tz;
use hqc_proto::{
    api::{
        CostParts, UsageCell, UsageHour, UsageModel, UsageModelCell, UsageProject, UsageReport,
        UsageSession, UsageStep,
    },
    event::CostTokens,
};
use serde::Deserialize;
use sqlx::PgPool;
use tokio::sync::Semaphore;
use uuid::Uuid;

use crate::{
    app::AppState,
    auth::CurrentUser,
    error::{ApiError, ApiResult},
    prices::{self, Price},
};

/// The reports whose events are read at once; the rest wait, so that reports do not take the
/// database connections the workers' events are stored over.
static READING: Semaphore = Semaphore::const_new(2);

#[derive(Debug, Deserialize)]
pub struct UsageQuery {
    pub period: Option<String>,
    pub tz: Option<String>,
}

#[derive(Debug, Clone, Copy)]
enum Period {
    Day,
    Week,
    Month,
    All,
}

/// The tokens of one session, column, quarter of an hour and model whose cost comes from one
/// place.
#[derive(sqlx::FromRow)]
struct Group {
    session_id: Uuid,
    column: i32,
    /// Its start: zones are whole quarters of an hour from UTC.
    quarter: DateTime<Utc>,
    model: Option<String>,
    /// The runtime's own cost counts: `cost` is it.
    own: bool,
    /// The runtime's cost was the session's running total.
    total: bool,
    input: i64,
    output: i64,
    cache_read: i64,
    cache_write: i64,
    cost: Option<f64>,
}

/// A row of `models` as its groups add up.
#[derive(Default)]
struct Model {
    tokens: CostTokens,
    cost: Option<f64>,
    parts: Option<CostParts>,
    /// A part of `cost` has no parts, so `parts` do not sum up to it.
    unsplit: bool,
}

/// `GET /api/usage?period=&tz=` (SPEC §6 "Usage"): `period` is `day`, `week`, `month` or `all`,
/// `tz` an IANA time zone; the user's sessions only.
pub async fn usage(
    State(app): State<AppState>,
    user: CurrentUser,
    Query(q): Query<UsageQuery>,
) -> ApiResult<Json<UsageReport>> {
    let bad = |m: &str| ApiError::BadRequest(m.into());
    let period = match q.period.as_deref() {
        Some("day") => Period::Day,
        Some("week") => Period::Week,
        Some("month") => Period::Month,
        Some("all") => Period::All,
        _ => return Err(bad("period is one of day, week, month, all")),
    };
    let tz: Tz =
        q.tz.as_deref()
            .and_then(|t| t.parse().ok())
            .ok_or_else(|| bad("tz is not an IANA time zone"))?;
    let slot = READING.acquire().await.expect("never closed");
    let (step, mut columns) = columns(&app.db, user.id, period, tz).await?;
    let groups = groups(&app.db, user.id, &columns).await?;
    let work = work(&app.db, user.id, &columns).await?;
    drop(slot);
    // The last bound only closes the last column.
    columns.pop();
    let table = prices::table(&app).await;

    // (session, column) -> its cell, without the session's index yet.
    let mut cells: BTreeMap<(Uuid, usize), UsageCell> = BTreeMap::new();
    let mut models: HashMap<Option<String>, Model> = HashMap::new();
    // (column, model) -> what the model spent in it.
    let mut spent: BTreeMap<(usize, Option<String>), (f64, u64)> = BTreeMap::new();
    let mut hours = vec![UsageHour::default(); 24];
    let hour_of_day = |t: DateTime<Utc>| t.with_timezone(&tz).hour() as usize;
    let empty = |column| UsageCell {
        session: 0,
        column,
        cost_usd: 0.0,
        tokens: 0,
        work_ms: 0,
    };
    for g in groups {
        let count = |n: i64| u64::try_from(n).unwrap_or(0);
        let tokens = CostTokens {
            input: count(g.input),
            output: count(g.output),
            cache_read: count(g.cache_read),
            cache_write: count(g.cache_write),
        };
        let price = g
            .model
            .as_deref()
            .and_then(|m| table.as_ref().and_then(|t| t.price(m)))
            .map(|p| if g.total { p.of_main_agent() } else { *p });
        let (cost, parts) = priced(g.cost.filter(|_| g.own), &tokens, price.as_ref());

        let column = usize::try_from(g.column).unwrap_or(0);
        let cell = cells
            .entry((g.session_id, column))
            .or_insert_with(|| empty(column));
        let total = tokens.input + tokens.output + tokens.cache_read + tokens.cache_write;
        cell.cost_usd += cost.unwrap_or(0.0);
        cell.tokens += total;
        let in_column = spent.entry((column, g.model.clone())).or_default();
        in_column.0 += cost.unwrap_or(0.0);
        in_column.1 += total;
        let hour = &mut hours[hour_of_day(g.quarter)];
        hour.cost_usd += cost.unwrap_or(0.0);
        hour.tokens += total;

        let model = models.entry(g.model).or_default();
        model.tokens.input += tokens.input;
        model.tokens.output += tokens.output;
        model.tokens.cache_read += tokens.cache_read;
        model.tokens.cache_write += tokens.cache_write;
        if let Some(cost) = cost {
            *model.cost.get_or_insert(0.0) += cost;
            model.unsplit |= parts.is_none() && cost > 0.0;
        }
        if let Some(p) = parts {
            let sum = model.parts.get_or_insert_with(CostParts::default);
            sum.input += p.input;
            sum.output += p.output;
            sum.cache_read += p.cache_read;
            sum.cache_write += p.cache_write;
        }
    }
    for (session, column, hour, ms) in work {
        let column = usize::try_from(column).unwrap_or(0);
        let ms = u64::try_from(ms).unwrap_or(0);
        let cell = cells
            .entry((session, column))
            .or_insert_with(|| empty(column));
        cell.work_ms += ms;
        hours[hour_of_day(hour)].work_ms += ms;
    }
    cells.retain(|_, c| c.cost_usd > 0.0 || c.tokens > 0 || c.work_ms > 0);

    let mut ids: Vec<Uuid> = cells.keys().map(|(s, _)| *s).collect();
    ids.dedup();
    let rows: Vec<(Uuid, String, Uuid, String)> = sqlx::query_as(
        "SELECT s.id, COALESCE(NULLIF(s.title, ''), s.slug), p.id, p.name
         FROM sessions s JOIN projects p ON p.id = s.project_id
         WHERE s.id = ANY($1) ORDER BY p.name, p.id, s.id",
    )
    .bind(&ids)
    .fetch_all(&app.db)
    .await?;
    let mut projects: Vec<UsageProject> = Vec::new();
    let mut sessions = Vec::new();
    let mut index = HashMap::new();
    for (id, title, project, name) in rows {
        if projects.last().is_none_or(|p| p.id != project) {
            projects.push(UsageProject { id: project, name });
        }
        index.insert(id, sessions.len());
        sessions.push(UsageSession {
            id,
            project: projects.len() - 1,
            title,
        });
    }
    let mut cells: Vec<UsageCell> = cells
        .into_iter()
        // A session deleted since its events were read is in no list.
        .filter_map(|((id, _), cell)| {
            let session = *index.get(&id)?;
            Some(UsageCell { session, ..cell })
        })
        .collect();
    cells.sort_by_key(|c| (c.session, c.column));

    let mut models: Vec<UsageModel> = models
        .into_iter()
        .map(|(model, m)| UsageModel {
            model,
            tokens: m.tokens,
            cost_usd: m.cost,
            cost_parts: m.parts.filter(|_| !m.unsplit),
        })
        .collect();
    // The biggest cost first, the models without a price last.
    models.sort_by(|a, b| {
        let cost = |m: &UsageModel| m.cost_usd.unwrap_or(-1.0);
        cost(b)
            .total_cmp(&cost(a))
            .then_with(|| a.model.cmp(&b.model))
    });
    let index: HashMap<&Option<String>, usize> = models
        .iter()
        .enumerate()
        .map(|(i, m)| (&m.model, i))
        .collect();
    let mut model_cells: Vec<UsageModelCell> = spent
        .into_iter()
        .filter(|(_, (cost, tokens))| *cost > 0.0 || *tokens > 0)
        .filter_map(|((column, model), (cost_usd, tokens))| {
            Some(UsageModelCell {
                model: *index.get(&model)?,
                column,
                cost_usd,
                tokens,
            })
        })
        .collect();
    model_cells.sort_by_key(|c| (c.column, c.model));

    Ok(Json(UsageReport {
        step,
        columns,
        projects,
        sessions,
        cells,
        models,
        model_cells,
        hours,
    }))
}

/// The step of the report's columns, the start of each, oldest first, then the end of the
/// last one.
async fn columns(
    db: &PgPool,
    owner: Uuid,
    period: Period,
    tz: Tz,
) -> sqlx::Result<(UsageStep, Vec<DateTime<Utc>>)> {
    let now = Utc::now();
    let today = now.with_timezone(&tz).date_naive();
    let week = today - TimeDelta::days(6);
    let month = today - TimeDelta::days(today.day0().into());
    let (step, first) = match period {
        Period::Day => {
            // In absolute time: a day of a DST change has 23 or 25 hours.
            let start = midnight(tz, today);
            let columns = (0..=(now - start).num_hours() + 1)
                .map(|h| start + TimeDelta::hours(h))
                .collect();
            return Ok((UsageStep::Hour, columns));
        }
        Period::Week => (UsageStep::Day, week),
        Period::Month => (UsageStep::Day, month),
        Period::All => {
            let first: Option<DateTime<Utc>> = sqlx::query_scalar(
                "SELECT min(e.ts)
                 FROM events e JOIN sessions s ON s.id = e.session_id
                 WHERE e.type = 'usage' AND e.origin_id IS NULL
                   AND s.owner_id = $1 AND s.runtime <> 'none'",
            )
            .bind(owner)
            .fetch_one(db)
            .await?;
            let first = first
                .map_or(today, |t| t.min(now).with_timezone(&tz).date_naive())
                .min(week)
                .min(month);
            match (today - first).num_days() + 1 {
                ..=60 => (UsageStep::Day, first),
                61..=420 => {
                    let monday = first.weekday().num_days_from_monday();
                    (UsageStep::Week, first - TimeDelta::days(monday.into()))
                }
                _ => (
                    UsageStep::Month,
                    first - TimeDelta::days(first.day0().into()),
                ),
            }
        }
    };
    let mut day = first;
    let mut columns = vec![midnight(tz, day)];
    while day <= today {
        day = match step {
            UsageStep::Hour | UsageStep::Day => day + TimeDelta::days(1),
            UsageStep::Week => day + TimeDelta::days(7),
            UsageStep::Month => day + Months::new(1),
        };
        columns.push(midnight(tz, day));
    }
    Ok((step, columns))
}

/// When `day` starts in `tz`: its midnight, or the first quarter of an hour there is where the
/// clock skips midnight.
fn midnight(tz: Tz, day: NaiveDate) -> DateTime<Utc> {
    let local = day.and_time(NaiveTime::MIN);
    (0..=96)
        .find_map(|n| {
            tz.from_local_datetime(&(local + TimeDelta::minutes(15 * n)))
                .earliest()
        })
        .map_or(local.and_utc(), |t| t.with_timezone(&Utc))
}

/// The `usage` events of `owner`'s sessions within `bounds` that carry tokens or a cost, each
/// as one part per model, summed by session, column, quarter of an hour, model and by whether
/// the runtime's own cost counts or was a running total. An event with a running total is one
/// part, of the turn's own tokens: its `cost_tokens` and `cost_models` are of the same total. A
/// count is taken as no more than 10¹², more than any turn has: an agent that counts below zero
/// reports close to 2⁶⁴, which no `bigint` holds.
async fn groups(db: &PgPool, owner: Uuid, bounds: &[DateTime<Utc>]) -> sqlx::Result<Vec<Group>> {
    sqlx::query_as(
        r"SELECT s.id AS session_id,
                 width_bucket(e.ts, $2[1:cardinality($2) - 1]) - 1 AS column,
                 date_bin('15 minutes', e.ts, 'epoch') AS quarter,
                 regexp_replace(p.model, '\[[^]]*\]$', '') AS model,
                 COALESCE(p.cost IS NOT NULL AND p.model LIKE '%claude%'
                          AND s.provider_id IS NULL AND NOT t.total, false) AS own,
                 t.total,
                 SUM(LEAST(p.input, 1e12))::bigint AS input,
                 SUM(LEAST(p.output, 1e12))::bigint AS output,
                 SUM(LEAST(p.cache_read, 1e12))::bigint AS cache_read,
                 SUM(LEAST(p.cache_write, 1e12))::bigint AS cache_write,
                 SUM(p.cost) AS cost
          FROM events e
          JOIN sessions s ON s.id = e.session_id
          CROSS JOIN LATERAL (
              SELECT e.payload ->> 'cost_usd' IS NOT NULL
                     AND (e.payload ->> 'session_cost_usd' IS NULL
                          OR s.fork IS NOT NULL
                             AND abs((e.payload ->> 'cost_usd')::float8
                                     - (e.payload ->> 'session_cost_usd')::float8) < 1e-6
                             AND NOT EXISTS (
                                 SELECT FROM events c
                                 WHERE c.session_id = e.session_id AND c.seq < e.seq
                                   AND c.origin_id IS NULL AND c.type = 'system'
                                   AND c.payload ->> 'code' = 'conversation_cleared'))
                     AS total
          ) AS t
          CROSS JOIN LATERAL (
              SELECT CASE WHEN NOT t.total THEN e.payload -> 'cost_tokens' END AS tokens,
                     CASE WHEN NOT t.total AND jsonb_typeof(e.payload -> 'cost_models') = 'array'
                          THEN e.payload -> 'cost_models' ELSE '[]' END AS models
          ) AS c
          CROSS JOIN LATERAL (
              SELECT m ->> 'model' AS model,
                     COALESCE(m -> 'tokens' ->> 'input', '0')::numeric AS input,
                     COALESCE(m -> 'tokens' ->> 'output', '0')::numeric AS output,
                     COALESCE(m -> 'tokens' ->> 'cache_read', '0')::numeric AS cache_read,
                     COALESCE(m -> 'tokens' ->> 'cache_write', '0')::numeric AS cache_write,
                     (m ->> 'cost_usd')::float8 AS cost
              FROM jsonb_array_elements(c.models) AS m
              UNION ALL
              SELECT e.payload ->> 'model',
                     COALESCE(c.tokens ->> 'input',
                              e.payload ->> 'input_tokens', '0')::numeric,
                     COALESCE(c.tokens ->> 'output',
                              e.payload ->> 'output_tokens', '0')::numeric,
                     COALESCE(c.tokens ->> 'cache_read',
                              e.payload ->> 'cache_read', '0')::numeric,
                     COALESCE(c.tokens ->> 'cache_write',
                              e.payload ->> 'cache_write', '0')::numeric,
                     (e.payload ->> 'cost_usd')::float8
              WHERE jsonb_array_length(c.models) = 0
          ) AS p
          WHERE e.type = 'usage'
            AND e.ts >= $2[1] AND e.ts < $2[cardinality($2)]
            AND e.origin_id IS NULL
            AND s.owner_id = $1 AND s.runtime <> 'none'
            AND (e.payload ->> 'cost_usd' IS NOT NULL
                 OR COALESCE(e.payload ->> 'input_tokens', '0') <> '0'
                 OR COALESCE(e.payload ->> 'output_tokens', '0') <> '0'
                 OR COALESCE(e.payload ->> 'cache_read', '0') <> '0'
                 OR COALESCE(e.payload ->> 'cache_write', '0') <> '0')
          GROUP BY 1, 2, 3, 4, 5, 6",
    )
    .bind(owner)
    .bind(bounds)
    .fetch_all(db)
    .await
}

/// The working time of `owner`'s sessions within `bounds`: (session, column, hour,
/// milliseconds). An hour kept in `session_work` counts in the column and the hour of the day it
/// starts in.
async fn work(
    db: &PgPool,
    owner: Uuid,
    bounds: &[DateTime<Utc>],
) -> sqlx::Result<Vec<(Uuid, i32, DateTime<Utc>, i64)>> {
    sqlx::query_as(
        "SELECT w.session_id,
                width_bucket(w.hour, $2[1:cardinality($2) - 1]) - 1,
                w.hour,
                w.ms
         FROM session_work w
         JOIN sessions s ON s.id = w.session_id
         WHERE w.hour >= $2[1] AND w.hour < $2[cardinality($2)]
           AND s.owner_id = $1 AND s.runtime <> 'none'",
    )
    .bind(owner)
    .bind(bounds)
    .fetch_all(db)
    .await
}

/// The cost of `tokens` and its parts by kind: `own`, the runtime's cost where it counts, else
/// by the table's `price`; neither without both.
fn priced(
    own: Option<f64>,
    tokens: &CostTokens,
    price: Option<&Price>,
) -> (Option<f64>, Option<CostParts>) {
    match (own, price) {
        (Some(cost), price) => (Some(cost), price.and_then(|p| split(cost, tokens, p))),
        (None, Some(p)) => {
            let parts = at_price(tokens, p);
            let sum = parts.input + parts.output + parts.cache_read + parts.cache_write;
            (Some(sum), Some(parts))
        }
        (None, None) => (None, None),
    }
}

/// `tokens` at the table's rates, cache writes at the five-minute one; a missing cache rate is
/// the input rate.
fn at_price(t: &CostTokens, p: &Price) -> CostParts {
    CostParts {
        input: t.input as f64 * p.input,
        output: t.output as f64 * p.output,
        cache_read: t.cache_read as f64 * p.cache_read.unwrap_or(p.input),
        cache_write: t.cache_write as f64 * p.cache_write.unwrap_or(p.input),
    }
}

/// The runtime's own `cost` by kind of token, in the proportions of the table's rates. Main
/// agents write the cache for an hour, subagents for five minutes, and the event does not say
/// how much of each: what the writes cost is what `cost` leaves over the rest, within those two
/// rates. The four parts are then scaled to sum up to `cost`. `None` when the table prices none
/// of these tokens.
fn split(cost: f64, t: &CostTokens, p: &Price) -> Option<CostParts> {
    let base = at_price(t, p);
    let rest = base.input + base.output + base.cache_read;
    let five_minutes = base.cache_write;
    let hour = p
        .cache_write_1h
        .map_or(five_minutes, |r| t.cache_write as f64 * r);
    let write = (cost - rest).max(five_minutes).min(hour);
    let scale = cost / (rest + write);
    (rest + write > 0.0).then_some(CostParts {
        input: base.input * scale,
        output: base.output * scale,
        cache_read: base.cache_read * scale,
        cache_write: write * scale,
    })
}
