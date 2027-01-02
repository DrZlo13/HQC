//! Computed session state and queue length (SPEC §17.1). Neither is stored: both are derived
//! on every read from the session row, its events, open requests and worker presence.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use hqc_proto::{
    api::{
        Agent, ApproverInfo, RoomMode, Session, SessionMove, SessionTrigger, SpawnedBy, TriggerKind,
    },
    event::SessionState,
    frame::{LockedBy, PermissionMode, ProcessState, Runtime, SlashCommand, TitleSource},
};
use serde::de::DeserializeOwned;
use serde_json::Value;
use sqlx::{FromRow, PgPool};
use uuid::Uuid;

use crate::{
    app::AppState,
    db::{SessionRow, UNANSWERED_FAILED_INPUT},
};

/// Inputs of the §17.1 table.
#[derive(Debug, Clone, Copy, Default)]
pub struct StateInputs {
    pub archived: bool,
    pub locked_vscode: bool,
    /// The session runs on a worker that is not connected.
    pub worker_offline: bool,
    pub open_request: bool,
    pub failed_input: bool,
    pub last_turn_error: bool,
    pub turn_open: bool,
    /// `paused_at` is set (SPEC §17.3).
    pub paused: bool,
    pub queue_len: i64,
}

/// Priority top-down, first true wins (SPEC §17.1).
pub fn compute_state(i: StateInputs) -> SessionState {
    if i.archived {
        SessionState::Archived
    } else if i.locked_vscode {
        SessionState::LockedVscode
    } else if i.worker_offline {
        SessionState::WorkerOffline
    } else if i.open_request {
        SessionState::Waiting
    } else if i.failed_input || i.last_turn_error {
        SessionState::Error
    } else if i.turn_open {
        SessionState::Running
    } else if i.paused {
        SessionState::Paused
    } else if i.queue_len > 0 {
        SessionState::Queued
    } else {
        SessionState::Idle
    }
}

/// Events that count as unread (SPEC §6): the final `agent.message`, requests, peer
/// messages and `system`, except the worker's log lines in its service session (SPEC
/// §10.2) and the lines of a script's MCP calls (`script_call`, SPEC 0.321): they would keep
/// the badge lit. Where approvers decide permission requests (SPEC
/// 0.300) the owner is told of what comes to him: a request given to an approver, the hub's
/// request to an approver and the approver's reply do not count; a request handed over
/// (`approval.handover`) and a session an approver stopped do. Another session's reaction (SPEC
/// 0.311) does not count either.
const UNREAD_FILTER: &str = "((((e.type = 'approval.request' AND e.payload->'approver' IS NULL)
        OR e.type IN ('clarify.request', 'approval.handover'))
    OR (e.type = 'peer.message' AND e.payload->'approval' IS NULL
        AND e.payload->>'mode' IS DISTINCT FROM 'reaction')
    OR (e.type = 'approval.response' AND e.payload->>'by' = 'approver'
        AND e.payload->>'stopped' = 'true')
    OR (e.type = 'system' AND e.payload->>'code' IS DISTINCT FROM 'worker_log'
        AND e.payload->>'code' IS DISTINCT FROM 'script_call'))
    OR (e.type = 'agent.message' AND e.payload->>'final' = 'true'
        AND e.payload->>'approval_turn' IS DISTINCT FROM 'true'))";

#[derive(Debug, FromRow)]
struct Aggregates {
    id: Uuid,
    queue_len: i64,
    has_failed: bool,
    has_open_request: bool,
    last_read_seq: i64,
    unread: i64,
    /// The address of `spawned_by` (SPEC §7).
    spawned_by_address: Option<String>,
    /// The user's (`session_favorites`).
    favorite_at: Option<DateTime<Utc>>,
    /// The user's (`session_mutes`).
    muted_at: Option<DateTime<Utc>>,
    /// The user's (`session_inputs`).
    input_at: Option<DateTime<Utc>>,
    /// The label of the session's provider (SPEC 0.144).
    provider_label: Option<String>,
    /// The address and the title of the session's approver (SPEC 0.300), none for a deleted one.
    approver_address: Option<String>,
    approver_title: Option<String>,
    /// How many sessions that are not archived give their permission requests to this one.
    approver_for: i64,
    /// The session has a trigger (SPEC §16), with these of it.
    armed: bool,
    trigger_cron: Option<String>,
    trigger_timezone: Option<String>,
    trigger_next_run: Option<DateTime<Utc>>,
    trigger_running: bool,
}

/// `sessions.commands` as stored: names before SPEC 0.162, `SlashCommand`s since.
fn stored_commands(v: Value) -> Option<Vec<SlashCommand>> {
    #[derive(serde::Deserialize)]
    #[serde(untagged)]
    enum Stored {
        Name(String),
        Command(SlashCommand),
    }
    let list: Vec<Stored> = serde_json::from_value(v).ok()?;
    Some(
        list.into_iter()
            .map(|c| match c {
                Stored::Name(name) => SlashCommand {
                    name,
                    description: None,
                    argument_hint: None,
                },
                Stored::Command(c) => c,
            })
            .collect(),
    )
}

/// The names of `sessions.commands` as stored ([`stored_commands`]), without the rest of each
/// command: all a list gives.
fn stored_command_names(v: &Value) -> Option<Vec<String>> {
    v.as_array()?
        .iter()
        .map(|c| c.as_str().or_else(|| c["name"].as_str()).map(str::to_owned))
        .collect()
}

/// A stored enum name (`runtime`, `process_state`, `locked_by`) as its proto type.
fn stored_enum<T: DeserializeOwned>(name: &str, fallback: T) -> T {
    serde_json::from_value(Value::String(name.to_string())).unwrap_or(fallback)
}

/// Sets the user's read cursor of the session just before its last unread-counting event, so
/// that event is unread again, and returns the cursor and the unread count it gives. Unlike
/// the cursor of a client reading, which only advances, this moves it back, and never forward:
/// a cursor already behind that event stays, so no unread event is marked read. No row is a
/// cursor of 0, as the unread count reads it, and is written as 0. `None`, nothing written,
/// when no event of the session counts as unread.
pub async fn mark_unread(
    db: &PgPool,
    user: Uuid,
    session: Uuid,
) -> sqlx::Result<Option<(i64, i64)>> {
    sqlx::query_as(&format!(
        "WITH last AS (
             SELECT max(e.seq) AS seq FROM events e WHERE e.session_id = $2 AND {UNREAD_FILTER}),
         moved AS (
             INSERT INTO read_cursors (user_id, session_id, last_read_seq)
             SELECT $1, $2, LEAST(last.seq - 1, COALESCE(r.last_read_seq, 0))
             FROM last
             LEFT JOIN read_cursors r ON r.user_id = $1 AND r.session_id = $2
             WHERE last.seq IS NOT NULL
             ON CONFLICT (user_id, session_id) DO UPDATE
               SET last_read_seq = LEAST(read_cursors.last_read_seq, EXCLUDED.last_read_seq),
                   updated_at = now()
             RETURNING last_read_seq)
         SELECT moved.last_read_seq,
                (SELECT count(*) FROM events e WHERE e.session_id = $2
                    AND e.seq > moved.last_read_seq AND {UNREAD_FILTER})
         FROM moved"
    ))
    .bind(user)
    .bind(session)
    .fetch_optional(db)
    .await
}

async fn aggregates(db: &PgPool, user: Uuid, ids: &[Uuid]) -> sqlx::Result<Vec<Aggregates>> {
    sqlx::query_as(&format!(
        "SELECT s.id,
            (SELECT count(*) FROM events e WHERE e.session_id = s.id AND e.delivery = 'pending') AS queue_len,
            {UNANSWERED_FAILED_INPUT} AS has_failed,
            EXISTS (SELECT 1 FROM pending_requests p WHERE p.session_id = s.id AND p.closed_at IS NULL
                    AND p.approver_id IS NULL
                    AND p.kind IN ('approval', 'clarify', 'worker_approval', 'move', 'secret', 'follow', 'publish', 'card', 'api')) AS has_open_request,
            COALESCE(r.last_read_seq, 0) AS last_read_seq,
            (SELECT count(*) FROM events e WHERE e.session_id = s.id
                AND e.seq > COALESCE(r.last_read_seq, 0) AND {UNREAD_FILTER}) AS unread,
            (SELECT p.slug || '/' || sp.slug FROM sessions sp JOIN projects p ON p.id = sp.project_id
                WHERE sp.id = s.spawned_by) AS spawned_by_address,
            f.created_at AS favorite_at,
            m.created_at AS muted_at,
            v.at AS input_at,
            (SELECT pr.label FROM providers pr WHERE pr.id = s.provider_id) AS provider_label,
            (SELECT p.slug || '/' || ap.slug FROM sessions ap JOIN projects p ON p.id = ap.project_id
                WHERE ap.id = s.approver_id) AS approver_address,
            (SELECT ap.title FROM sessions ap WHERE ap.id = s.approver_id) AS approver_title,
            (SELECT count(*) FROM sessions ap WHERE ap.approver_id = s.id AND NOT ap.archived) AS approver_for,
            t.session_id IS NOT NULL AS armed,
            t.cron AS trigger_cron,
            t.timezone AS trigger_timezone,
            t.next_run AS trigger_next_run,
            t.run_started_at IS NOT NULL AS trigger_running
         FROM sessions s
         LEFT JOIN read_cursors r ON r.session_id = s.id AND r.user_id = $1
         LEFT JOIN session_favorites f ON f.session_id = s.id AND f.user_id = $1
         LEFT JOIN session_mutes m ON m.session_id = s.id AND m.user_id = $1
         LEFT JOIN session_inputs v ON v.session_id = s.id AND v.user_id = $1
         LEFT JOIN triggers t ON t.session_id = s.id
         WHERE s.id = ANY($2)"
    ))
    .bind(user)
    .bind(ids)
    .fetch_all(db)
    .await
}

/// The sessions' `move` by session id: [`crate::transfers::moves`].
pub type Moves = HashMap<Uuid, SessionMove>;

/// The session objects (SPEC §6) of the given rows for `user` (unread, favorite_at, muted_at and
/// input_at are per user), in the order given, as a list gives them: without `command_info`,
/// which only the answer about one session carries ([`view`]). `moves` is taken before the rows
/// are read (see [`crate::transfers::moves`]).
pub async fn views(
    app: &AppState,
    user: Uuid,
    moves: &Moves,
    rows: Vec<SessionRow>,
) -> sqlx::Result<Vec<Session>> {
    build(app, user, moves, rows, false).await
}

/// [`views`], with `command_info` when `info`.
async fn build(
    app: &AppState,
    user: Uuid,
    moves: &Moves,
    rows: Vec<SessionRow>,
    info: bool,
) -> sqlx::Result<Vec<Session>> {
    let ids: Vec<Uuid> = rows.iter().map(|r| r.id).collect();
    let aggs = aggregates(&app.db, user, &ids).await?;
    Ok(rows
        .into_iter()
        // A prepared session is in no list and no summary (SPEC §6).
        .filter(|s| !s.prepared)
        .filter_map(|s| {
            let a = aggs.iter().find(|a| a.id == s.id)?;
            let worker_offline = s.worker_id.is_some_and(|w| !app.workers.is_online(w));
            let state = compute_state(StateInputs {
                archived: s.archived,
                locked_vscode: s.locked_by == "vscode",
                worker_offline,
                open_request: a.has_open_request,
                failed_input: a.has_failed,
                last_turn_error: s.last_turn_error,
                turn_open: s.turn_open,
                paused: s.paused_at.is_some(),
                queue_len: a.queue_len,
            });
            let count = |n: i64| n.max(0) as u64;
            let (commands, command_info) = match s.commands {
                Some(v) if info => {
                    let list = stored_commands(v);
                    let names = list
                        .as_ref()
                        .map(|c| c.iter().map(|c| c.name.clone()).collect());
                    (names, list)
                }
                Some(v) => (stored_command_names(&v), None),
                None => (None, None),
            };
            Some(Session {
                id: s.id,
                project_id: s.project_id,
                owner_id: s.owner_id,
                workspace_id: s.workspace_id,
                worker_id: s.worker_id,
                cwd: s.cwd,
                title: s.title,
                title_source: stored_enum(&s.title_source, TitleSource::Default),
                slug: s.slug,
                agent: Agent {
                    runtime: stored_enum(&s.runtime, Runtime::ClaudeCode),
                    acp_agent: s.acp_agent,
                    model: s.model,
                    agent_config: serde_json::from_value(s.agent_config).unwrap_or_default(),
                    runtime_session_id: s.runtime_session_id,
                    process_state: stored_enum(&s.process_state, ProcessState::Stopped),
                    system_prompt: s.system_prompt,
                    disallowed_tools: serde_json::from_value(s.disallowed_tools)
                        .unwrap_or_default(),
                    start_failures: s.start_failures.max(0) as u32,
                    provider: s
                        .provider_id
                        .zip(a.provider_label.clone())
                        .map(|(id, label)| hqc_proto::api::ProviderRef { id, label }),
                    browser: s.browser,
                },
                auto_approve: s.auto_approve,
                wake_on_send: s.wake_on_send,
                locked_by: stored_enum(&s.locked_by, LockedBy::None),
                last_seq: count(s.last_seq),
                archived: s.archived,
                archived_at: s.archived_at,
                state,
                queue_len: count(a.queue_len),
                last_read_seq: count(a.last_read_seq),
                unread: count(a.unread),
                created_at: s.created_at,
                updated_at: s.updated_at,
                held_by: s.held_by.and_then(|v| serde_json::from_value(v).ok()),
                commands,
                command_info,
                system: s.system,
                permission_mode: s.permission_mode.as_deref().and_then(PermissionMode::parse),
                effective_permission_mode: s
                    .effective_permission_mode
                    .as_deref()
                    .and_then(PermissionMode::parse),
                subagents: s.subagents.max(0) as u32,
                background_tasks: s.background_tasks.max(0) as u32,
                background_quiet: app.background_quiet(s.id),
                output_per_s: app.token_rate(s.id),
                foreground_calls: app.foreground_calls(s.id),
                activity: app.activity(s.id),
                agent_cwd: app.agent_cwd(s.id),
                agent_options: app.agent_options(s.id),
                spawned_by: s.spawned_by.zip(a.spawned_by_address.clone()).map(
                    |(session_id, address)| SpawnedBy {
                        session_id,
                        address,
                    },
                ),
                favorite_at: a.favorite_at,
                muted_at: a.muted_at,
                input_at: a.input_at,
                paused_at: s.paused_at,
                room_mode: s.room_mode.as_deref().and_then(RoomMode::parse),
                room_id: s.room_id,
                approver: s.approver_id.map(|id| ApproverInfo {
                    id,
                    address: a.approver_address.clone(),
                    title: a.approver_title.clone(),
                }),
                approver_for: count(a.approver_for) as u32,
                r#move: moves.get(&s.id).cloned(),
                trigger: a.armed.then(|| SessionTrigger {
                    kind: TriggerKind::Hook,
                    timezone: a.trigger_cron.as_ref().and(a.trigger_timezone.clone()),
                    cron: a.trigger_cron.clone(),
                    next_run: a.trigger_next_run,
                    running: a.trigger_running,
                }),
            })
        })
        .collect())
}

/// The session object of `row` with `command_info`; `moves` as for [`views`].
pub async fn view(
    app: &AppState,
    user: Uuid,
    moves: &Moves,
    row: SessionRow,
) -> sqlx::Result<Option<Session>> {
    Ok(build(app, user, moves, vec![row], true).await?.pop())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn priority_order() {
        let all = StateInputs {
            archived: true,
            locked_vscode: true,
            worker_offline: true,
            open_request: true,
            failed_input: true,
            last_turn_error: true,
            turn_open: true,
            paused: true,
            queue_len: 1,
        };
        assert_eq!(compute_state(all), SessionState::Archived);
        let i = StateInputs {
            archived: false,
            ..all
        };
        assert_eq!(compute_state(i), SessionState::LockedVscode);
        let i = StateInputs {
            locked_vscode: false,
            ..i
        };
        assert_eq!(compute_state(i), SessionState::WorkerOffline);
        let i = StateInputs {
            worker_offline: false,
            ..i
        };
        assert_eq!(compute_state(i), SessionState::Waiting);
        let i = StateInputs {
            open_request: false,
            ..i
        };
        assert_eq!(compute_state(i), SessionState::Error);
        let i = StateInputs {
            failed_input: false,
            ..i
        };
        assert_eq!(compute_state(i), SessionState::Error);
        let i = StateInputs {
            last_turn_error: false,
            ..i
        };
        assert_eq!(compute_state(i), SessionState::Running);
        let i = StateInputs {
            turn_open: false,
            ..i
        };
        assert_eq!(compute_state(i), SessionState::Paused);
        let i = StateInputs { paused: false, ..i };
        assert_eq!(compute_state(i), SessionState::Queued);
        let i = StateInputs { queue_len: 0, ..i };
        assert_eq!(compute_state(i), SessionState::Idle);
    }
}
