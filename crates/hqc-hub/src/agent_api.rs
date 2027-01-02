//! The agent's call of the hub's own API (SPEC 0.314 `hqc_api`, §7, §20): `hqc_api(method, path,
//! body?)` runs a request through the hub's router as the session's owner, so an agent need not
//! drive the owner's browser on the web client.
//!
//! - Off unless the hub has `HQC_AGENT_API=1`; only for a session that is not a room's agent
//!   ([`offered`]). The hub says so in
//!   `session.start.agent_api`, and the worker lists the tool then.
//! - The path is `/api/` and segments of a few characters, a query may follow ([`check`]).
//!   Every GET but a few is a read and runs at once. A change is on a list, by method and route:
//!   what the user does with the web client's buttons. Refused, naming the method and path:
//!   what has a tool of its own (a message in the user's name, a new session, room, schedule or
//!   trigger), the answer to a request, a secret and a live card's button.
//! - A change follows the session's mode as `hqc_card` does ([`crate::peers::asks_owner`]):
//!   in `ask`, and in a session with an approver, the owner is asked (a request of kind
//!   [`KIND`], one at a time per session); in `auto` and `allow_all` it runs at once. Some
//!   changes ask in every mode ([`Class::AlwaysAsk`]).
//! - The owner is asked only about a change that can be made: a body the route would refuse is
//!   the agent's error before any card ([`can_be_made`]). A change that runs at once has the
//!   route's own answer.
//! - The call runs through `router(app)` as a service, with the owner's user id in a hub-private
//!   extension ([`AgentCaller`]) instead of a sign-in, off the connection's loop and, for a
//!   change, in a task of its own: a route that asks the caller's own worker would otherwise
//!   wait for a frame the loop does not read, and a change must not be cut off with the
//!   connection. The answer is `{status, body}`.
//! - A change acts once per `request_id`: its closed request keeps the result. After a hub
//!   restart an allowed change without a result is not made again ([`left_on_start`]).

use axum::{
    body::Body,
    http::{header, Method, Request},
};
use hqc_proto::{
    api::{
        AddWorkspaceRules, AgentMcpReconnectRequest, CreateProject, CreateWorkspaceImport,
        EnrollConfirmRequest, McpServerRequest, PatchMe, PatchProject, PatchSchedule,
        PatchWorkspace, ProviderRequest, PutProjectOrder, PutSessionOrder, SkillFromArtifact,
        SkillRequest,
    },
    event::CancelReason,
    frame::{worker_approval, McpCall, McpError, McpResult, PermissionMode},
    mcp::{error_code, ApiCall, API},
};
use serde::de::DeserializeOwned;
use serde_json::{json, Value};
use tokio::sync::oneshot;
use tower::ServiceExt;
use uuid::Uuid;

use crate::{
    api::{BackgroundRequest, ForkSession, MoveSession, PatchSession, ReadCursor},
    app::AppState,
    auth::AgentCaller,
    claude_login::CodeBody,
    db::{self, PendingRow, SessionRow},
    error::ApiError,
    events,
    mcp::{args, internal, Answer},
    mcp_servers, providers, requests, schedules, skills,
};

/// `kind` of the PendingRequest of an `hqc_api` change that waits for the owner (SPEC §3).
pub const KIND: &str = "api";
/// What the answer keeps of a response body, in bytes.
const MAX_ANSWER: usize = 64 * 1024;
/// The longest pause before the result of an allowed call is stored again.
const MAX_STORE_PAUSE: std::time::Duration = std::time::Duration::from_secs(60);

fn unavailable(m: impl Into<String>) -> McpError {
    McpError::new(error_code::UNAVAILABLE, m)
}

fn invalid(m: impl Into<String>) -> McpError {
    McpError::new(error_code::INVALID_ARGS, m)
}

/// How a call is run (SPEC 0.314).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Class {
    /// A GET: at once, no card.
    Read,
    /// A change the session's mode decides: asked in `ask`, at once in `auto` and `allow_all`.
    Change,
    /// A change the owner is asked for in every mode.
    AlwaysAsk,
}

/// For a route that takes a JSON body, [`body`] of the type its handler takes, so a missing or
/// wrong body is refused; `None` for a route without one, whatever an agent sends it.
type BodyCheck = Option<fn(&Value) -> Result<(), String>>;

/// Whether `v` reads as `T`; the error is serde's.
fn body<T: DeserializeOwned>(v: &Value) -> Result<(), String> {
    T::deserialize(v).map(drop).map_err(|e| e.to_string())
}

/// The changes an agent may make, by method and route (`{id}` is one segment), and how each is
/// run: what the user does with the web client's buttons. Any other route that is not a read is
/// refused: a message in the user's name, a new session, room, schedule or trigger have tools of
/// their own, the answer to a request and a secret are the user's. A body or a query can make a
/// listed change ask in every mode ([`raised`]). The last of an entry is how its body is checked
/// before the owner is asked ([`BodyCheck`]).
const CHANGES: &[(&str, &str, Class, BodyCheck)] = &[
    // Sessions.
    ("POST", "/api/sessions/{id}/archive", Class::Change, None),
    ("POST", "/api/sessions/{id}/unarchive", Class::Change, None),
    ("POST", "/api/sessions/{id}/stop", Class::Change, None),
    ("POST", "/api/sessions/{id}/pause", Class::Change, None),
    ("POST", "/api/sessions/{id}/resume", Class::Change, None),
    ("POST", "/api/sessions/{id}/restart", Class::Change, None),
    (
        "PATCH",
        "/api/sessions/{id}",
        Class::Change,
        Some(body::<PatchSession>),
    ),
    ("PUT", "/api/sessions/{id}/favorite", Class::Change, None),
    ("DELETE", "/api/sessions/{id}/favorite", Class::Change, None),
    ("PUT", "/api/sessions/{id}/unread", Class::Change, None),
    ("PUT", "/api/sessions/{id}/mute", Class::Change, None),
    ("DELETE", "/api/sessions/{id}/mute", Class::Change, None),
    (
        "PUT",
        "/api/sessions/{id}/read_cursor",
        Class::Change,
        Some(body::<ReadCursor>),
    ),
    (
        "POST",
        "/api/sessions/{id}/fork",
        Class::Change,
        Some(body::<ForkSession>),
    ),
    ("POST", "/api/sessions/{id}/takeover", Class::Change, None),
    (
        "POST",
        "/api/sessions/{id}/background",
        Class::Change,
        Some(body::<BackgroundRequest>),
    ),
    (
        "POST",
        "/api/sessions/{id}/tasks/{id}/stop",
        Class::Change,
        None,
    ),
    (
        "POST",
        "/api/sessions/{id}/mcp/reconnect",
        Class::Change,
        Some(body::<AgentMcpReconnectRequest>),
    ),
    ("POST", "/api/sessions/{id}/retry", Class::Change, None),
    (
        "POST",
        "/api/sessions/{id}/inputs/{id}/now",
        Class::Change,
        None,
    ),
    // A live card's ■, but not its buttons: the script cannot tell an agent's press from the
    // user's.
    ("POST", "/api/cards/{id}/stop", Class::Change, None),
    // Projects, the lists and the user's settings: the order and the sections of a project's
    // session list are its `session_order`.
    (
        "POST",
        "/api/projects",
        Class::Change,
        Some(body::<CreateProject>),
    ),
    (
        "PATCH",
        "/api/projects/{id}",
        Class::Change,
        Some(body::<PatchProject>),
    ),
    ("POST", "/api/projects/{id}/archive", Class::Change, None),
    ("POST", "/api/projects/{id}/unarchive", Class::Change, None),
    ("PUT", "/api/projects/{id}/favorite", Class::Change, None),
    ("DELETE", "/api/projects/{id}/favorite", Class::Change, None),
    (
        "PUT",
        "/api/projects/{id}/session_order",
        Class::Change,
        Some(body::<PutSessionOrder>),
    ),
    (
        "PUT",
        "/api/me/project_order",
        Class::Change,
        Some(body::<PutProjectOrder>),
    ),
    ("PATCH", "/api/me", Class::Change, Some(body::<PatchMe>)),
    // Workspaces, schedules, MCP servers.
    (
        "PATCH",
        "/api/workspaces/{id}",
        Class::Change,
        Some(body::<PatchWorkspace>),
    ),
    (
        "PATCH",
        "/api/schedules/{id}",
        Class::Change,
        Some(body::<PatchSchedule>),
    ),
    ("POST", "/api/mcp/servers/{id}/test", Class::Change, None),
    // A delete the owner cannot undo: asked in every mode. A session's or a project's goes from
    // the hub for good (a project's with its sessions, whose agents are stopped); a workspace's,
    // also of the record alone; a workspace key's removes a credential on the worker that holds
    // the workspace; a schedule's. A publication's link answers 404 for good (publishing again
    // gives a new one), and a waiting message of the owner taken back is shown by no client and
    // delivered to nobody.
    ("DELETE", "/api/sessions/{id}", Class::AlwaysAsk, None),
    ("DELETE", "/api/projects/{id}", Class::AlwaysAsk, None),
    ("DELETE", "/api/workspaces/{id}", Class::AlwaysAsk, None),
    (
        "DELETE",
        "/api/workspaces/{id}/keys/{id}",
        Class::AlwaysAsk,
        None,
    ),
    ("DELETE", "/api/schedules/{id}", Class::AlwaysAsk, None),
    (
        "DELETE",
        "/api/artifacts/{id}/publication",
        Class::AlwaysAsk,
        None,
    ),
    (
        "POST",
        "/api/sessions/{id}/inputs/{id}/withdraw",
        Class::AlwaysAsk,
        None,
    ),
    // What gives agents more, or reaches past the session's own machine: asked in every mode.
    // A move may land a session in another environment or a folder that is no workspace yet,
    // which `hqc_move` asks the owner for in every mode.
    (
        "POST",
        "/api/sessions/{id}/move",
        Class::AlwaysAsk,
        Some(body::<MoveSession>),
    ),
    (
        "POST",
        "/api/workspaces",
        Class::AlwaysAsk,
        Some(body::<CreateWorkspaceImport>),
    ),
    (
        "POST",
        "/api/workspaces/{id}/rules",
        Class::AlwaysAsk,
        Some(body::<AddWorkspaceRules>),
    ),
    (
        "DELETE",
        "/api/workspaces/{id}/rules/{id}",
        Class::AlwaysAsk,
        None,
    ),
    (
        "POST",
        "/api/workers/enroll/confirm",
        Class::AlwaysAsk,
        Some(body::<EnrollConfirmRequest>),
    ),
    ("DELETE", "/api/workers/{id}", Class::AlwaysAsk, None),
    (
        "POST",
        "/api/workers/{id}/claude/login",
        Class::AlwaysAsk,
        None,
    ),
    (
        "POST",
        "/api/workers/{id}/claude/login/{id}",
        Class::AlwaysAsk,
        Some(body::<CodeBody>),
    ),
    (
        "DELETE",
        "/api/workers/{id}/claude/login/{id}",
        Class::AlwaysAsk,
        None,
    ),
    (
        "POST",
        "/api/mcp/servers",
        Class::AlwaysAsk,
        Some(body::<McpServerRequest>),
    ),
    (
        "PATCH",
        "/api/mcp/servers/{id}",
        Class::AlwaysAsk,
        Some(body::<McpServerRequest>),
    ),
    ("DELETE", "/api/mcp/servers/{id}", Class::AlwaysAsk, None),
    (
        "POST",
        "/api/mcp/servers/{id}/sign_in",
        Class::AlwaysAsk,
        None,
    ),
    (
        "DELETE",
        "/api/mcp/servers/{id}/sign_in",
        Class::AlwaysAsk,
        None,
    ),
    (
        "POST",
        "/api/mcp/probe",
        Class::AlwaysAsk,
        Some(body::<mcp_servers::ProbeBody>),
    ),
    (
        "PATCH",
        "/api/skills/{id}",
        Class::AlwaysAsk,
        Some(body::<SkillRequest>),
    ),
    ("DELETE", "/api/skills/{id}", Class::AlwaysAsk, None),
    (
        "POST",
        "/api/skills/from_artifact",
        Class::AlwaysAsk,
        Some(body::<SkillFromArtifact>),
    ),
    (
        "POST",
        "/api/providers",
        Class::AlwaysAsk,
        Some(body::<ProviderRequest>),
    ),
    (
        "POST",
        "/api/providers/probe",
        Class::AlwaysAsk,
        Some(body::<providers::ProbeBody>),
    ),
    (
        "PATCH",
        "/api/providers/{id}",
        Class::AlwaysAsk,
        Some(body::<ProviderRequest>),
    ),
    ("DELETE", "/api/providers/{id}", Class::AlwaysAsk, None),
];

/// Whether the body of a listed change makes it ask in every mode (SPEC 0.314): a session's
/// permission mode, auto-approval, approver, browser or agent settings (any field of its `PATCH`
/// but the title, the model and the provider); a text that reaches agents later in the user's name
/// or in every agent's tool description (the user's reactions, agent reactions and quick
/// messages, a project's quick messages, a schedule's text); the switch that gives every
/// Claude Code agent of the user the task tools (`task_tools`); the switches that keep notices
/// from the owner (`notify_requests`, `notify_questions`, `notify_finished`); the phrase that ends the
/// owner's dictation (`dictation_stop_phrase`), which sends what he said; the model names of
/// the owner's menus (`models`).
fn raised(method: &str, pattern: &str, body: Option<&Value>) -> bool {
    let has_any = |keys: &[&str]| {
        body.and_then(Value::as_object)
            .is_some_and(|b| keys.iter().any(|k| b.contains_key(*k)))
    };
    match (method, pattern) {
        ("PATCH", "/api/sessions/{id}") => body.and_then(Value::as_object).is_some_and(|b| {
            b.keys()
                .any(|k| !matches!(k.as_str(), "title" | "model" | "provider_id"))
        }),
        ("PATCH", "/api/me") => has_any(&[
            "reactions",
            "agent_reactions",
            "agent_reactions_enabled",
            "task_tools",
            "notify_requests",
            "notify_questions",
            "notify_finished",
            "quick_messages",
            "dictation_stop_phrase",
            "models",
        ]),
        ("PATCH", "/api/projects/{id}") => has_any(&["quick_messages"]),
        ("PATCH", "/api/schedules/{id}") => has_any(&["message"]),
        _ => false,
    }
}

/// A call that passed [`check`].
#[derive(Debug)]
struct Checked {
    method: &'static str,
    /// The route of [`CHANGES`] and how its body is checked; empty and `None` for a read.
    pattern: &'static str,
    body_check: BodyCheck,
    /// The path and the query, as the request carries them.
    target: String,
    class: Class,
    /// The route is under `/api/mcp/servers`: every `url` of its answers is its host only.
    mcp_servers: bool,
}

/// Whether the session may call the API at all: the hub has it on and the session is not a
/// room's agent. The error says why not.
pub fn offered(app: &AppState, s: &SessionRow) -> Result<(), McpError> {
    if !app.config.agent_api {
        return Err(unavailable(
            "hqc_api is off on this hub (HQC_AGENT_API is not set)",
        ));
    }
    if s.room_mode.is_some() || s.room_id.is_some() {
        return Err(unavailable(
            "a room's agent has no hqc_api: the user reads the room, not its agent's session",
        ));
    }
    Ok(())
}

fn segment_fits(s: &str) -> bool {
    !s.is_empty()
        && s != "."
        && s != ".."
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'~' | b':' | b'-'))
}

/// A route pattern of [`CHANGES`] matches the segments (`{id}` is one segment).
fn matches(pattern: &str, segs: &[&str]) -> bool {
    let want: Vec<&str> = pattern.trim_start_matches('/').split('/').collect();
    want.len() == segs.len() && want.iter().zip(segs).all(|(w, s)| *w == "{id}" || w == s)
}

/// Checks the call: the method, the path (`/api/` and segments of letters, digits and `._~:-`,
/// no empty or dot segment, no `%`), a query, the body, and which class of route it is.
fn check(a: &ApiCall) -> Result<Checked, McpError> {
    let method: &'static str = match a.method.to_ascii_uppercase().as_str() {
        "GET" => "GET",
        "POST" => "POST",
        "PUT" => "PUT",
        "PATCH" => "PATCH",
        "DELETE" => "DELETE",
        _ => return Err(invalid("method is GET, POST, PUT, PATCH or DELETE")),
    };
    let what = format!("{method} {}", a.path);
    let (path, query) = match a.path.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (a.path.as_str(), None),
    };
    let segs: Vec<&str> = path.strip_prefix('/').unwrap_or("").split('/').collect();
    if segs.first() != Some(&"api") || segs.len() < 2 || !segs.iter().all(|s| segment_fits(s)) {
        return Err(invalid(format!(
            "{what}: the path is /api/ and segments of letters, digits and `._~:-`, none empty or a dot; a query may follow"
        )));
    }
    if query.is_some_and(|q| q.contains('#')) {
        return Err(invalid(format!("{what}: no fragment")));
    }
    match (&a.body, method) {
        (None, _) => {}
        (Some(Value::Object(_)), "POST" | "PUT" | "PATCH") => {}
        (Some(Value::Object(_)), _) => {
            return Err(invalid(format!("{what}: {method} takes no body")))
        }
        (Some(_), _) => return Err(invalid(format!("{what}: the body is a JSON object"))),
    }
    let mcp_servers = segs.get(1) == Some(&"mcp") && segs.get(2) == Some(&"servers");
    let target = a.path.clone();
    if method == "GET" {
        let excluded = matches!(
            &segs[1..],
            ["native", ..]
                | ["ws"]
                | ["mcp", "oauth", "callback"]
                | ["artifacts", _, "url"]
                | ["sessions", _, "vault"]
        );
        if excluded {
            return Err(unavailable(format!(
                "{what}: this read is not for an agent (a signed link, a socket, a sign-in or the vault)"
            )));
        }
        return Ok(Checked {
            method,
            pattern: "",
            body_check: None,
            target,
            class: Class::Read,
            mcp_servers,
        });
    }
    let Some((_, pattern, class, body_check)) = CHANGES
        .iter()
        .find(|(m, p, ..)| *m == method && matches(p, &segs))
    else {
        return Err(unavailable(format!(
            "{what}: not a call an agent may make with hqc_api (a message in the user's name, a new session, room, schedule or trigger have their own tools; answering a request, a secret and a live card's button are the user's)"
        )));
    };
    // A move to another machine goes with `hqc_move` and `worker`: only that call carries the
    // turn's chain into the note that wakes the agent there.
    if *pattern == "/api/sessions/{id}/move"
        && a.body
            .as_ref()
            .and_then(|b| b.get("worker_id"))
            .is_some_and(|w| !w.is_null())
    {
        return Err(unavailable(format!(
            "{what} with worker_id: a move to another machine goes with hqc_move and `worker`"
        )));
    }
    let class = if raised(method, pattern, a.body.as_ref()) {
        &Class::AlwaysAsk
    } else {
        class
    };
    Ok(Checked {
        method,
        pattern,
        body_check: *body_check,
        target,
        class: *class,
        mcp_servers,
    })
}

// ---------------------------------------------------------------- before the card

/// Refuses a change its route would refuse for the body (and, for a schedule, for what it asks
/// of the owner's row; for a skill from an artifact, for what is in the artifact), so the owner
/// is asked only about a change that can be made. The call is not run to find out: a wrong check
/// must not make a change without the card.
async fn can_be_made(
    app: &AppState,
    owner: Uuid,
    call: &Checked,
    body: Option<&Value>,
) -> Result<(), McpError> {
    let Some(check_body) = call.body_check else {
        return Ok(());
    };
    let refused = |mut e: McpError| {
        e.message = format!(
            "{} {}: {}; the user was not asked",
            call.method, call.target, e.message
        );
        e
    };
    let body = body.ok_or_else(|| refused(invalid("the call needs a body")))?;
    check_body(body).map_err(|m| refused(invalid(m)))?;
    if (call.method, call.pattern) == ("PATCH", "/api/schedules/{id}") {
        let path = call.target.split('?').next().unwrap_or_default();
        let row = match path.rsplit('/').next().and_then(|s| s.parse().ok()) {
            Some(id) => schedules::row(app, id).await.map_err(internal)?,
            None => None,
        };
        let row = row
            .filter(|r| r.owner_id == owner)
            .ok_or_else(|| refused(invalid("no such schedule")))?;
        let change: PatchSchedule = serde_json::from_value(body.clone()).map_err(internal)?;
        schedules::planned(app, &app.db, &row, &change)
            .await
            .map_err(|e| refused(e.mcp()))?;
    }
    if (call.method, call.pattern) == ("POST", "/api/skills/from_artifact") {
        let b: SkillFromArtifact = serde_json::from_value(body.clone()).map_err(internal)?;
        skills::packed_artifact(app, owner, &b).await.map_err(|e| {
            refused(match e {
                ApiError::Internal(e) => internal(e),
                e => invalid(e.to_string()),
            })
        })?;
    }
    Ok(())
}

// ---------------------------------------------------------------- the tool

/// `hqc_api(method, path, body?)` as the worker sends it (SPEC 0.314 §7). A read answers under
/// the call's frame id from a task off the connection's loop. A change asks the owner or runs at
/// once, as `hqc_card` does; a repeat finds the request it opened.
pub async fn tool(app: &AppState, caller: &SessionRow, c: &McpCall) -> Result<Answer, McpError> {
    let a: ApiCall = args(c.args.clone())?;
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
    offered(app, caller)?;
    let call = check(&a)?;
    let owner = caller.owner_id;
    if call.class == Class::Read {
        let app = app.clone();
        return Ok(Answer::Wait(Box::pin(async move {
            execute(&app, owner, &call, a.body.as_ref()).await.map(Some)
        })));
    }
    let ask = call.class == Class::AlwaysAsk || crate::peers::asks_owner(caller);
    if ask {
        can_be_made(app, owner, &call, a.body.as_ref()).await?;
    }
    let mut shown = json!({"method": call.method, "path": call.target});
    let mut stored = json!({
        "request_id": c.request_id,
        "tool": API,
        "description": format!("{} {}", call.method, call.target),
        "options": [
            {"id": worker_approval::ONCE, "label": "Run", "canonical": "once"},
            {"id": worker_approval::DENY, "label": "Deny", "canonical": "deny"},
        ],
    });
    if let Some(b) = &a.body {
        stored["args_preview"] = json!(b.to_string());
    }
    let mut event_payload = stored.clone();
    event_payload["api"] = shown.clone();
    if let Some(b) = a.body {
        shown["body"] = b;
    }
    stored["api"] = shown;
    hqc_proto::replace_nul_json(&mut stored);
    hqc_proto::replace_nul_json(&mut event_payload);
    if ask {
        ask_owner(app, caller, &c.request_id, &stored, event_payload).await?;
        Ok(Answer::Later)
    } else {
        let mode = crate::peers::session_mode(caller);
        run_at_once(app, caller, &c.request_id, &stored, mode).await
    }
}

/// The owner is asked: an `approval.request` of the hub in the feed with the call and the options
/// `once` ("Run") / `deny`, and an open request of kind [`KIND`] that keeps what the run needs.
/// A repeat opens none. One such request per session: while one of another call waits, the call
/// is `unavailable`.
async fn ask_owner(
    app: &AppState,
    s: &SessionRow,
    request_id: &str,
    stored: &Value,
    payload: Value,
) -> Result<(), McpError> {
    {
        // Held until the request is stored: parallel calls of one session open one request.
        let _lock = app.owner_lock("api request", s.owner_id).await;
        let open = db::open_requests_of_session(&app.db, s.id)
            .await
            .map_err(internal)?;
        if open
            .iter()
            .any(|p| p.kind == KIND && p.request_id != request_id)
        {
            return Err(unavailable(
                "an hqc_api call already waits for the user's answer; call again once it is answered",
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
    tracing::info!(session_id = %s.id, %request_id, "hqc_api asks the owner");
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

/// A change that needs no answer (`auto`, `allow_all`): the request is written closed, marked as
/// allowed by the `mode` the call runs in (not by the owner, who was not asked), in one statement,
/// so a repeat reads the one record and its result is the call's answer; no event of the request
/// is written. The call runs in a task of its own ([`spawn_run`]) that this answer waits for.
async fn run_at_once(
    app: &AppState,
    s: &SessionRow,
    request_id: &str,
    stored: &Value,
    mode: PermissionMode,
) -> Result<Answer, McpError> {
    match db::open_request_allowed(&app.db, KIND, s.id, request_id, stored, s.worker_id, mode)
        .await
        .map_err(internal)?
    {
        db::Opened::New => {}
        db::Opened::Repeat => return Err(unavailable("the call was cancelled")),
        db::Opened::Taken => return Err(unavailable(db::REQUEST_ID_TAKEN)),
    }
    let p = db::request_by_id(&app.db, s.id, KIND, request_id)
        .await
        .map_err(internal)?
        .ok_or_else(|| internal("the request of the call vanished"))?;
    let id = p.id;
    let (tx, rx) = oneshot::channel();
    spawn_run(app, p, Some(tx));
    let app = app.clone();
    Ok(Answer::Wait(Box::pin(async move {
        let r = rx
            .await
            .map_err(|_| internal("the task of the call ended without an answer"))?;
        // Answered under the call's own frame: nothing to send again after a `hello`.
        db::result_delivered(&app.db, id).await.map_err(internal)?;
        r.map(Some)
    })))
}

/// The owner allowed the request `p` (closed already, without a result): the call is made and
/// its answer goes to the agent as an `mcp.result` of its own.
pub fn allowed(app: &AppState, p: PendingRow) {
    spawn_run(app, p, None);
}

/// Makes the call of `p` in a task of its own, stores its result in the request, and gives it to
/// `reply`, the waiting call. With no one waiting (the owner answered, or the connection of the
/// call closed) the stored result is sent as a frame of its own, and sent again after the
/// worker's `hello` until it is acknowledged.
fn spawn_run(
    app: &AppState,
    p: PendingRow,
    reply: Option<oneshot::Sender<Result<Value, McpError>>>,
) {
    let app = app.clone();
    tokio::spawn(async move {
        let r = carry_out(&app, &p).await;
        let result = match &r {
            Ok(v) => McpResult::ok(&p.request_id, v.clone()),
            Err(e) => McpResult::err(&p.request_id, &e.code, e.message.clone()),
        };
        tracing::info!(session_id = %p.session_id, request_id = %p.request_id, ok = r.is_ok(), "hqc_api call made");
        let frame = json!({"type": "mcp.result", "payload": result});
        let mut pause = std::time::Duration::from_secs(1);
        while let Err(e) = db::set_request_result(&app.db, p.id, &frame).await {
            tracing::error!(request_id = %p.request_id, error = %e, retry_in_s = pause.as_secs(), "the result of an hqc_api call not stored; storing it again");
            tokio::time::sleep(pause).await;
            pause = (pause * 2).min(MAX_STORE_PAUSE);
        }
        let unanswered = match reply {
            Some(tx) => tx.send(r).is_err(),
            None => true,
        };
        if unanswered {
            requests::deliver_result(
                &app,
                &PendingRow {
                    result: Some(frame),
                    ..p
                },
            )
            .await;
        }
    });
}

/// On hub start, before it serves anything: a change the owner allowed (or that ran at once)
/// whose result the previous process did not store is not made again: it may have been made.
/// Its call gets an error that says so.
pub async fn left_on_start(app: &AppState) {
    let rows = match db::allowed_without_result(&app.db, KIND).await {
        Ok(rows) => rows,
        Err(e) => {
            tracing::error!(error = %e, "allowed hqc_api calls without a result");
            return;
        }
    };
    for p in rows {
        tracing::warn!(session_id = %p.session_id, request_id = %p.request_id, "an hqc_api call was cut off by a hub restart");
        let frame = json!({"type": "mcp.result", "payload": McpResult::err(
            &p.request_id,
            error_code::UNAVAILABLE,
            "the hub restarted while this call ran: it may or may not have been made; read the \
             state before calling again",
        )});
        if let Err(e) = db::set_request_result(&app.db, p.id, &frame).await {
            tracing::error!(request_id = %p.request_id, error = %e, "the result of a cut off hqc_api call not stored");
        }
    }
}

/// The call of the allowed request `p`: `{status, body}`.
async fn carry_out(app: &AppState, p: &PendingRow) -> Result<Value, McpError> {
    let s = db::session(&app.db, p.session_id)
        .await
        .map_err(internal)?
        .ok_or_else(|| unavailable("the session is gone"))?;
    let call: ApiCall = serde_json::from_value(p.payload["api"].clone()).map_err(internal)?;
    let checked = check(&call).map_err(|e| internal(e.message))?;
    execute(app, s.owner_id, &checked, call.body.as_ref()).await
}

/// The result of a call the owner denied: nothing is made.
pub fn denied(request_id: &str) -> Value {
    json!({"type": "mcp.result", "payload": McpResult::ok(request_id, json!({"denied": true}))})
}

/// The `mcp.result` of a call whose request the hub cancelled (SPEC §10.1).
pub fn cancelled(request_id: &str, reason: CancelReason) -> Value {
    let why = serde_json::to_value(reason).unwrap_or_default();
    json!({"type": "mcp.result", "payload": McpResult::err(
        request_id,
        error_code::UNAVAILABLE,
        format!(
            "the request to the user to make the hqc_api call was cancelled ({}); nothing was done",
            why.as_str().unwrap_or("cancelled")
        ),
    )})
}

// ---------------------------------------------------------------- the call

/// Makes the call through the hub's router as `owner`: a request of the method and target, a
/// JSON body, no header of the agent's. The answer is [`answer`].
async fn execute(
    app: &AppState,
    owner: Uuid,
    call: &Checked,
    body: Option<&Value>,
) -> Result<Value, McpError> {
    let mut req = Request::builder()
        .method(Method::from_bytes(call.method.as_bytes()).map_err(internal)?)
        .uri(&call.target);
    let content = match body {
        Some(b) => {
            req = req.header(header::CONTENT_TYPE, "application/json");
            Body::from(serde_json::to_vec(b).map_err(internal)?)
        }
        None => Body::empty(),
    };
    let mut req = req
        .body(content)
        .map_err(|_| invalid("the path or the query is not a valid request target"))?;
    req.extensions_mut().insert(AgentCaller(owner));
    let resp = crate::router(app.clone())
        .oneshot(req)
        .await
        .unwrap_or_else(|never| match never {});
    let status = resp.status().as_u16();
    let is_json = resp
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|t| t.starts_with("application/json"));
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .map_err(internal)?;
    Ok(answer(status, is_json, &bytes, call.mcp_servers))
}

/// `{status, body}`: `body` is the JSON of a JSON response, else its text (`null` when it has
/// none). Over [`MAX_ANSWER`] bytes it is cut to that as text, with `truncated: true` and
/// `bytes`, the full size of the response. With `cut_urls` every `url` string is cut to its
/// scheme and host first ([`host_only`]).
fn answer(status: u16, is_json: bool, bytes: &[u8], cut_urls: bool) -> Value {
    let text = match is_json
        .then(|| serde_json::from_slice::<Value>(bytes).ok())
        .flatten()
    {
        Some(mut v) => {
            if cut_urls {
                urls_to_hosts(&mut v);
            }
            let text = v.to_string();
            if text.len() <= MAX_ANSWER {
                return json!({"status": status, "body": v});
            }
            text
        }
        None if bytes.is_empty() => return json!({"status": status, "body": Value::Null}),
        None => String::from_utf8_lossy(bytes).into_owned(),
    };
    if text.len() <= MAX_ANSWER {
        return json!({"status": status, "body": text});
    }
    let mut end = MAX_ANSWER;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    json!({"status": status, "body": &text[..end], "truncated": true, "bytes": bytes.len()})
}

/// Every `url` string of `v`, however deep, as its scheme and host only: the address of a remote
/// MCP server may carry a key in its user part, its path (`…/s/<key>/mcp`) or its query. A cut
/// path is `/…`.
fn urls_to_hosts(v: &mut Value) {
    match v {
        Value::Object(m) => {
            for (k, x) in m.iter_mut() {
                match x {
                    Value::String(u) if k == "url" => host_only(u),
                    _ => urls_to_hosts(x),
                }
            }
        }
        Value::Array(a) => a.iter_mut().for_each(urls_to_hosts),
        _ => {}
    }
}

/// `scheme://host[:port]` of `u`, with `/…` where a path, query or fragment other than a bare
/// `/` was. Expects a URL as the `url` crate writes it (`check_url` stores it so): the first
/// `://` is the scheme's, and `/ ? # @` of a user part are percent-encoded.
fn host_only(u: &mut String) {
    let start = u.find("://").map_or(0, |i| i + 3);
    let end = u[start..]
        .find(['/', '?', '#'])
        .map_or(u.len(), |i| start + i);
    let rest = match &u[end..] {
        "" => "",
        "/" => "/",
        _ => "/…",
    };
    u.truncate(end);
    // The user part of the authority (`user:password@`) goes too.
    if let Some(at) = u[start..].rfind('@') {
        u.replace_range(start..start + at + 1, "");
    }
    u.push_str(rest);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(method: &str, path: &str, body: Option<Value>) -> ApiCall {
        ApiCall {
            method: method.into(),
            path: path.into(),
            body,
        }
    }

    fn class(method: &str, path: &str) -> Result<Class, String> {
        check(&call(method, path, None))
            .map(|c| c.class)
            .map_err(|e| e.message)
    }

    #[test]
    fn paths_are_checked_by_their_segments() {
        for bad in [
            "/api",
            "/api/",
            "/api//workers",
            "/api/workers/",
            "/api/../x",
            "/api/./workers",
            "/api/work%65rs",
            "/apix/workers",
            "api/workers",
            "/api/work ers",
            "/api/a;b",
            "/api/workers?x=1#frag",
            "https://x/api/workers",
            "/api/workers%3Fx",
        ] {
            assert!(class("GET", bad).is_err(), "{bad}");
        }
        for good in [
            "/api/workers",
            "/api/workspaces?project_id=0199",
            "/api/search?q=a%20b",
            "/api/sessions/0199-x_y.z~1:2/events?limit=5",
        ] {
            assert_eq!(class("GET", good), Ok(Class::Read), "{good}");
        }
    }

    #[test]
    fn reads_skip_the_links_the_sockets_the_sign_ins_and_the_vault() {
        for bad in [
            "/api/artifacts/x/url",
            "/api/mcp/oauth/callback?code=1",
            "/api/ws",
            "/api/native/login",
            "/api/native/x/y",
            "/api/sessions/x/vault",
        ] {
            assert!(class("GET", bad).is_err(), "{bad}");
        }
        assert_eq!(class("GET", "/api/artifacts/x"), Ok(Class::Read));
        assert_eq!(class("GET", "/api/artifacts/x/other"), Ok(Class::Read));
    }

    #[test]
    fn changes_are_listed_by_method_and_route() {
        assert_eq!(class("POST", "/api/sessions/x/archive"), Ok(Class::Change));
        assert_eq!(class("POST", "/api/projects"), Ok(Class::Change));
        assert_eq!(class("PATCH", "/api/schedules/x"), Ok(Class::Change));
        assert_eq!(class("POST", "/api/mcp/servers/x/test"), Ok(Class::Change));
        assert_eq!(class("POST", "/api/workspaces"), Ok(Class::AlwaysAsk));
        assert_eq!(
            class("POST", "/api/workers/enroll/confirm"),
            Ok(Class::AlwaysAsk)
        );
        assert_eq!(class("POST", "/api/mcp/servers"), Ok(Class::AlwaysAsk));
        assert_eq!(class("DELETE", "/api/mcp/servers/x"), Ok(Class::AlwaysAsk));
        // The web client's buttons.
        for (m, p) in [
            ("PUT", "/api/sessions/x/favorite"),
            ("PUT", "/api/sessions/x/mute"),
            ("PUT", "/api/sessions/x/unread"),
            ("delete", "/api/sessions/x/mute"),
            ("delete", "/api/projects/x/favorite"),
            ("PUT", "/api/projects/x/session_order"),
            ("PUT", "/api/me/project_order"),
            ("PATCH", "/api/me"),
            ("PATCH", "/api/sessions/x"),
            ("POST", "/api/sessions/x/inputs/y/now"),
            ("POST", "/api/sessions/x/archive"),
            ("PUT", "/api/sessions/x/read_cursor"),
            ("POST", "/api/sessions/x/stop"),
            ("POST", "/api/sessions/x/pause"),
        ] {
            assert_eq!(class(m, p), Ok(Class::Change), "{m} {p}");
        }
        for (m, p) in [
            ("POST", "/api/workspaces/x/rules"),
            ("POST", "/api/sessions/x/move"),
            ("DELETE", "/api/workspaces/x/rules/y"),
            ("PATCH", "/api/providers/x"),
            ("DELETE", "/api/workers/x"),
            ("PATCH", "/api/skills/x"),
            // Deletes a skill and (SPEC 0.315) an agent.
            ("DELETE", "/api/skills/x"),
            ("POST", "/api/skills/from_artifact"),
        ] {
            assert_eq!(class(m, p), Ok(Class::AlwaysAsk), "{m} {p}");
        }
        for bad in [
            ("POST", "/api/sessions/x/input"),
            ("POST", "/api/sessions/x/side_question"),
            ("POST", "/api/sessions/x/requests/y"),
            ("POST", "/api/sessions/x/secrets"),
            // The value of a secret an agent shared: a `GET` would be open to agents.
            ("POST", "/api/sessions/x/secrets/y/value"),
            ("POST", "/api/projects/x/sessions"),
            ("POST", "/api/projects/x/rooms"),
            ("POST", "/api/schedules"),
            // Disarming and a new URL of a trigger are `hqc_trigger`'s.
            ("DELETE", "/api/sessions/x/trigger"),
            ("POST", "/api/sessions/x/trigger/url"),
            // The owner's manual control over the notes that wake the agent; an agent could
            // switch off the reminder about its own long-running task.
            ("POST", "/api/sessions/x/tasks/y/long_run_notes"),
            ("PUT", "/api/me"),
            ("POST", "/api/sessions/x/archive/y"),
            ("GET2", "/api/me"),
            ("POST", "/api/skills"),
        ] {
            let e = class(bad.0, bad.1).unwrap_err();
            assert!(e.contains(bad.1) || e.contains("method"), "{bad:?}: {e}");
        }
    }

    /// A delete the owner cannot undo asks in every mode, whatever its query.
    #[test]
    fn a_delete_always_asks() {
        for p in [
            "/api/sessions/x",
            "/api/projects/x",
            "/api/workspaces/x",
            "/api/workspaces/x?archive_sessions=true",
            "/api/workspaces/x?remove_folder=1",
            "/api/workspaces/x/keys/id_ed25519",
            "/api/schedules/x",
            "/api/artifacts/x/publication",
        ] {
            assert_eq!(class("DELETE", p), Ok(Class::AlwaysAsk), "{p}");
        }
        assert_eq!(
            class("POST", "/api/sessions/x/inputs/y/withdraw"),
            Ok(Class::AlwaysAsk)
        );
    }

    #[test]
    fn a_body_that_gives_more_always_asks() {
        let c = |m: &str, p: &str, b: Value| check(&call(m, p, Some(b))).map(|c| c.class);
        let patch = |b: Value| c("PATCH", "/api/sessions/x", b);
        assert_eq!(patch(json!({"title": "t"})), Ok(Class::Change));
        assert_eq!(
            patch(json!({"title": "t", "model": "opus", "provider_id": null})),
            Ok(Class::Change)
        );
        for k in [
            "permission_mode",
            "auto_approve",
            "approver",
            "browser",
            "agent_config",
            "unknown",
        ] {
            let mut b = json!({"title": "t"});
            b[k] = Value::Null;
            assert_eq!(patch(b), Ok(Class::AlwaysAsk), "{k}");
        }
        let me = |b: Value| c("PATCH", "/api/me", b);
        assert_eq!(
            me(json!({"theme": "warm", "look": "compact"})),
            Ok(Class::Change)
        );
        for k in [
            "reactions",
            "agent_reactions",
            "agent_reactions_enabled",
            "task_tools",
            "notify_requests",
            "notify_questions",
            "notify_finished",
            "quick_messages",
            "dictation_stop_phrase",
            "models",
        ] {
            let mut b = json!({"theme": "warm"});
            b[k] = json!([]);
            assert_eq!(me(b), Ok(Class::AlwaysAsk), "{k}");
        }
        let project = |b: Value| c("PATCH", "/api/projects/x", b);
        assert_eq!(project(json!({"name": "n"})), Ok(Class::Change));
        assert_eq!(
            project(json!({"name": "n", "quick_messages": ["merge it"]})),
            Ok(Class::AlwaysAsk)
        );
        let schedule = |b: Value| c("PATCH", "/api/schedules/x", b);
        assert_eq!(schedule(json!({"enabled": false})), Ok(Class::Change));
        assert_eq!(schedule(json!({"message": "x"})), Ok(Class::AlwaysAsk));
    }

    #[test]
    fn a_move_to_another_machine_is_hqc_move_s() {
        let c = |b: Value| check(&call("POST", "/api/sessions/x/move", Some(b)));
        let refused = c(json!({"path": "/w", "worker_id": "0199"})).unwrap_err();
        assert!(refused.message.contains("hqc_move"), "{}", refused.message);
        assert_eq!(
            c(json!({"path": "/w"})).map(|c| c.class),
            Ok(Class::AlwaysAsk)
        );
        assert_eq!(
            c(json!({"path": "/w", "worker_id": null})).map(|c| c.class),
            Ok(Class::AlwaysAsk)
        );
    }

    #[test]
    fn a_body_is_an_object_of_a_post_a_put_or_a_patch() {
        let c = |m: &str, b: Value| check(&call(m, "/api/projects", Some(b)));
        assert!(c("POST", json!({"name": "x"})).is_ok());
        assert!(check(&call("PUT", "/api/me/project_order", Some(json!({})))).is_ok());
        assert!(c("POST", json!([1])).is_err());
        assert!(c("POST", json!("x")).is_err());
        assert!(check(&call("GET", "/api/workers", Some(json!({})))).is_err());
        assert!(check(&call("DELETE", "/api/sessions/x", Some(json!({})))).is_err());
    }

    #[test]
    fn an_answer_is_json_or_text_and_cut_at_64_kib() {
        let a = answer(200, true, br#"{"a":1}"#, false);
        assert_eq!(a, json!({"status": 200, "body": {"a": 1}}));
        let a = answer(404, false, b"no such thing", false);
        assert_eq!(a, json!({"status": 404, "body": "no such thing"}));
        assert_eq!(
            answer(204, false, b"", false),
            json!({"status": 204, "body": null})
        );
        // Not JSON though it says so: its text.
        assert_eq!(
            answer(200, true, b"{oops", false),
            json!({"status": 200, "body": "{oops"})
        );
        let big = serde_json::to_vec(&json!({"x": "é".repeat(40_000)})).unwrap();
        let a = answer(200, true, &big, false);
        assert_eq!(a["truncated"], json!(true));
        assert_eq!(a["bytes"], json!(big.len()));
        let text = a["body"].as_str().unwrap();
        assert!(
            text.len() <= MAX_ANSWER && text.len() > MAX_ANSWER - 4,
            "{}",
            text.len()
        );
        let a = answer(200, false, &vec![b'a'; MAX_ANSWER + 1], false);
        assert_eq!(a["body"].as_str().unwrap().len(), MAX_ANSWER);
        assert_eq!(a["bytes"], json!(MAX_ANSWER + 1));
        assert!(answer(200, false, &vec![b'a'; MAX_ANSWER], false)
            .get("truncated")
            .is_none());
    }

    #[test]
    fn a_servers_url_is_its_host_only() {
        let body = json!([{"id": 1, "url": "https://x.example/mcp?key=s3cret#f",
                           "nested": {"url": "https://y.example/?t=1"}, "name": "a?b",
                           "more": [{"url": "https://u:p@z.example:8443/api/mcp/s/k3y/mcp"},
                                    {"url": "https://w.example/"}, {"url": "https://v.example"}]}]);
        let a = answer(200, true, body.to_string().as_bytes(), true);
        assert_eq!(a["body"][0]["url"], "https://x.example/…");
        assert_eq!(a["body"][0]["nested"]["url"], "https://y.example/…");
        assert_eq!(a["body"][0]["more"][0]["url"], "https://z.example:8443/…");
        assert_eq!(a["body"][0]["more"][1]["url"], "https://w.example/");
        assert_eq!(a["body"][0]["more"][2]["url"], "https://v.example");
        for (u, want) in [("http://[::1]:8080/s/k?x", "http://[::1]:8080/…"), ("", "")] {
            let mut u = u.to_string();
            host_only(&mut u);
            assert_eq!(u, want);
        }
        assert_eq!(a["body"][0]["name"], "a?b");
        let a = answer(200, true, body.to_string().as_bytes(), false);
        assert_eq!(a["body"][0]["url"], "https://x.example/mcp?key=s3cret#f");
    }
}
