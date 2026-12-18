//! Secrets and ssh keys for a session's agent (SPEC §6, §7, since 0.147). The hub keeps none
//! of them: a value goes from the client's request straight into the worker's `secret.put`
//! and is in no event, row, log line or error; the worker decides whether it takes it
//! (`session_secrets` in its `worker.toml`, an agent that runs).
//!
//! - `POST /api/sessions/{id}/secrets` ([`give`]): the owner gives a secret or a key, on their
//!   own or as the answer to the agent's `hqc_secret` (`request_id`). The answer is what the
//!   worker told the agent's side (the path, the fingerprint), which the client puts into the
//!   message being written; the feed gets `system secret_given` with the name only.
//! - `hqc_secret(name, purpose, kind?, vault?, vault_field?)` ([`tool`]): a PendingRequest of
//!   kind [`KIND`] with an `approval.request` card (`tool: hqc_secret`, `secret {name, kind,
//!   vault?, vault_field?, reads_vault?}`, the option `deny`);
//!   the owner's [`give`] closes it with the call's result and `approval.response {option_id:
//!   give}`, "Decline" with an error. Deferred as `hqc_move` is.
//! - The vault: where the worker reads Vaultwarden (`capabilities.vault` of its `hello`), the
//!   agent may name the entry that holds the secret (`vault`); where it also reads a field of
//!   an entry (`capabilities.vault_fields`), the card offers that (`reads_vault`) and the agent
//!   may name the field (`vault_field`, the password when absent). The owner gives the entry
//!   in place of a value; the worker reads it with `rbw` and the value does not pass through
//!   the hub. Elsewhere the agent's `vault` and `vault_field` are dropped.
//! - `GET /api/sessions/{id}/vault` ([`vault_entries`]): the entries of that Vaultwarden by
//!   name, for the owner to pick the `vault` of a give; only on a worker that lists them
//!   (`capabilities.vault_list`). Not for an agent's `hqc_api` (it would learn the owner's
//!   entries and could make the worker ask for the unlock).
//! - `hqc_ssh_keygen(name, comment?)` ([`keygen`]): the worker makes an ed25519 key for the
//!   session's workspace and loads it; the agent gets the public half. No card: the agent gets
//!   nothing it could not make with `ssh-keygen`, and the private half stays out of the
//!   workspace.
//! - `hqc_share_secret(name, purpose)` ([`share`]): the agent made a secret and wrote it to
//!   `$HQC_SECRETS/<name>`; the worker reads it and the hub keeps it in memory ([`Shared`]),
//!   telling the feed only its name and purpose (`system secret_shared`). The owner's card
//!   fetches the value with `POST /api/sessions/{id}/secrets/{secret_id}/value`
//!   ([`shared_value`]); the agent never gets it back.
//! - `GET /api/workspaces/{id}/keys`, `DELETE /api/workspaces/{id}/keys/{name}`: the keys the
//!   worker keeps for a workspace ([`keys`], [`delete_key`]).

use std::time::Duration;

use axum::{
    extract::{Path, State},
    http::StatusCode,
    Json,
};
use hqc_proto::{
    api::{SecretGiven, SecretRequest, SharedSecretValue, VaultEntryList, WorkspaceKeyList},
    frame::{
        check_vault_entry, check_vault_field, shown_line, HubFrame, McpCall, McpError, McpResult,
        ResultBody, SecretKind, SecretOutcome, SecretPut, SecretValue, VaultListRequest,
        WorkspaceKeyDelete, WorkspaceKeysRequest, MAX_SECRET,
    },
    mcp::error_code,
};
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::{
    api,
    app::AppState,
    auth::CurrentUser,
    db::{self, PendingRow, SessionRow, WorkerRow},
    error::{ApiError, ApiResult},
    events,
    mcp::{args, internal, Answer},
    requests,
    worker_ws::RequestError,
};

/// `kind` of the PendingRequest of an `hqc_secret` (SPEC §3).
pub const KIND: &str = "secret";
/// `system.code` of a secret or key given (SPEC §4).
pub const GIVEN: &str = "secret_given";
/// `system.code` of a secret the agent shared with the owner (SPEC §4).
pub const SHARED: &str = "secret_shared";
/// The option id the owner's give writes into `approval.response` (not among the card's
/// options: "Give" is the `POST`, not an answer).
pub const GIVE: &str = "give";
/// How long the hub waits for the worker's answer to `secret.put`: an ssh-add of a key.
const PUT_TIMEOUT: Duration = Duration::from_secs(30);
/// Longest `purpose` of `hqc_secret`, in characters.
const MAX_PURPOSE: usize = 300;

/// A secret an agent shared, held until the hub restarts. `Debug` shows the value's length only.
#[derive(Debug)]
pub struct Shared {
    session_id: Uuid,
    value: SecretValue,
}

/// A name as the worker takes it (`ssh_keys` names): letters, digits, `_`, `-`, `.`, 1 to 64,
/// not starting with `.` or `-`.
fn valid_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && !name.starts_with(['.', '-'])
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
}

/// The session's worker, if it is the session owner's and takes secrets; why not otherwise.
async fn secrets_worker(app: &AppState, s: &SessionRow) -> Result<WorkerRow, String> {
    let w = match s.worker_id {
        Some(w) => db::worker(&app.db, w).await.map_err(|e| e.to_string())?,
        None => None,
    };
    match w {
        Some(w) if w.owner_id != s.owner_id => {
            Err("the session runs on a worker of another owner: it takes no secrets".into())
        }
        Some(w) if !w.session_secrets => Err(format!(
            "worker {} takes no secrets: session_secrets is off in its worker.toml",
            w.name
        )),
        Some(w) => Ok(w),
        None => Err("the session has no worker".into()),
    }
}

/// The worker reads Vaultwarden through its `rbw` (`vault` and `session_secrets` on in its
/// `worker.toml`, which its `hello` told).
fn reads_vault(w: &WorkerRow) -> bool {
    w.capabilities["vault"] == true
}

/// The worker also reads a field of an entry (`vault_fields` of its `hello`); one that does not
/// would ignore `vault_field` and give the password.
fn reads_vault_fields(w: &WorkerRow) -> bool {
    w.capabilities["vault_fields"] == true
}

/// The worker lists the entries of Vaultwarden (`vault_list` of its `hello`).
fn lists_vault(w: &WorkerRow) -> bool {
    w.capabilities["vault_list"] == true
}

/// `secret.put` on the worker; the worker's refusal is `Err(Some(message))`, offline
/// `Err(None)`.
async fn put(
    app: &AppState,
    worker: Uuid,
    p: impl FnOnce(String) -> SecretPut,
) -> Result<SecretOutcome, PutError> {
    let conn = app.workers.get(worker).ok_or(PutError::Offline)?;
    match conn
        .request(|id| HubFrame::SecretPut(p(id)), PUT_TIMEOUT)
        .await
    {
        Ok(ResultBody::Secret(r)) => Ok(r.secret),
        Ok(other) => Err(PutError::Refused(format!(
            "the worker answered secret.put with {}",
            serde_json::to_value(&other)
                .ok()
                .and_then(|v| v.as_object().map(|o| o
                    .keys()
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(",")))
                .unwrap_or_default()
        ))),
        Err(RequestError::Offline) => Err(PutError::Offline),
        Err(RequestError::Timeout) => Err(PutError::Timeout),
        Err(RequestError::Worker(e)) => Err(PutError::Refused(e.message)),
    }
}

enum PutError {
    Offline,
    Timeout,
    Refused(String),
}

impl From<PutError> for ApiError {
    fn from(e: PutError) -> Self {
        match e {
            PutError::Offline => {
                ApiError::Conflict("worker_offline", "the worker is offline".into())
            }
            PutError::Timeout => ApiError::WorkerTimeout,
            PutError::Refused(m) => ApiError::Unprocessable("secret_refused", m),
        }
    }
}

impl From<PutError> for McpError {
    fn from(e: PutError) -> Self {
        match e {
            PutError::Offline => McpError::new(error_code::UNAVAILABLE, "the worker is offline"),
            PutError::Timeout => {
                McpError::new(error_code::UNAVAILABLE, "the worker did not answer in time")
            }
            PutError::Refused(m) => McpError::new(error_code::UNAVAILABLE, m),
        }
    }
}

/// What the feed says, without the value.
fn given_text(
    kind: SecretKind,
    name: &str,
    vault: Option<(&str, Option<&str>)>,
    o: &SecretOutcome,
) -> String {
    let fp = o.fingerprint.as_deref().unwrap_or("");
    let from = vault
        .map(|(entry, field)| match field {
            Some(f) => format!(" from Vaultwarden entry {entry}, field {f}"),
            None => format!(" from Vaultwarden entry {entry}"),
        })
        .unwrap_or_default();
    match kind {
        SecretKind::Secret => format!("Secret {name} given{from}"),
        SecretKind::SshKey if o.remembered => {
            format!("ssh key {name} ({fp}) given{from}, remembered for this workspace")
        }
        SecretKind::SshKey => format!("ssh key {name} ({fp}) given{from}"),
        SecretKind::SshKeygen => format!("ssh key {name} ({fp}) made for this workspace"),
        SecretKind::Share => format!("Secret {name} shared by the agent"),
    }
}

/// `POST /api/sessions/{id}/secrets` (SPEC §6): the session owner's, on a worker of theirs that
/// takes secrets; exactly one of `value` and `vault` (a Vaultwarden entry the worker reads
/// itself, only on a worker that reads Vaultwarden, else `409 unavailable`; `vault_field` only
/// with it); `request_id`
/// answers that session's open `hqc_secret` with the same name and kind. `200` with what the worker told the agent's side; `409 worker_offline`, `422
/// secret_refused` with the worker's reason (no running agent, a bad key, a wrong
/// passphrase), `504 worker_timeout`. A refused or failed give leaves the request open.
pub async fn give(
    State(app): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
    Json(b): Json<SecretRequest>,
) -> ApiResult<Json<SecretGiven>> {
    let s = api::session_for(&app, &user, id).await?;
    api::not_system(&s)?;
    if s.archived {
        return Err(ApiError::Conflict(
            "archived",
            "the session is archived".into(),
        ));
    }
    if matches!(b.kind, SecretKind::SshKeygen | SecretKind::Share) {
        return Err(ApiError::BadRequest(
            "kind is secret or ssh_key; ssh_keygen and share are the agent's tools (hqc_ssh_keygen, hqc_share_secret)"
                .into(),
        ));
    }
    if !valid_name(&b.name) {
        return Err(ApiError::BadRequest(
            "name is 1 to 64 letters, digits, '_', '-' and '.', not starting with '.' or '-'"
                .into(),
        ));
    }
    if b.vault_field.is_some() && b.vault.is_none() {
        return Err(ApiError::BadRequest("vault_field needs vault".into()));
    }
    if let Some(f) = &b.vault_field {
        check_vault_field(f).map_err(ApiError::BadRequest)?;
    }
    match (&b.value, &b.vault) {
        (Some(_), Some(_)) | (None, None) => {
            return Err(ApiError::BadRequest(
                "give exactly one of value and vault".into(),
            ))
        }
        (Some(v), None) if v.0.is_empty() || v.0.len() > MAX_SECRET => {
            return Err(ApiError::BadRequest(format!(
                "value is 1 byte to {} KiB",
                MAX_SECRET / 1024
            )))
        }
        (None, Some(e)) => check_vault_entry(e).map_err(ApiError::BadRequest)?,
        _ => {}
    }
    if b.kind == SecretKind::Secret && (b.remember || b.passphrase.is_some()) {
        return Err(ApiError::BadRequest(
            "remember and passphrase are for an ssh key".into(),
        ));
    }
    let worker = secrets_worker(&app, &s)
        .await
        .map_err(|m| ApiError::Conflict("unavailable", m))?;
    if b.vault.is_some() && !reads_vault(&worker) {
        return Err(ApiError::Conflict(
            "unavailable",
            format!(
                "worker {} reads no Vaultwarden: vault is off in its worker.toml",
                worker.name
            ),
        ));
    }
    if b.vault_field.is_some() && !reads_vault_fields(&worker) {
        return Err(ApiError::Conflict(
            "unavailable",
            format!(
                "worker {} reads no field of a Vaultwarden entry: update it",
                worker.name
            ),
        ));
    }
    let request = match &b.request_id {
        None => None,
        Some(rid) => {
            let p = db::find_open_request(&app.db, s.id, rid)
                .await?
                .filter(|p| p.kind == KIND)
                .ok_or_else(|| {
                    ApiError::Conflict("request_closed", "no open request for a secret".into())
                })?;
            let want = &p.payload["secret"];
            let kind = serde_json::to_value(b.kind).unwrap_or_default();
            if want["name"] != b.name.as_str() || want["kind"] != kind {
                return Err(ApiError::BadRequest(format!(
                    "the agent asked for {} {}",
                    want["kind"].as_str().unwrap_or("secret"),
                    want["name"].as_str().unwrap_or("")
                )));
            }
            Some(p)
        }
    };
    let SecretRequest {
        kind,
        name,
        value,
        vault,
        vault_field,
        passphrase,
        remember,
        ..
    } = b;
    let outcome = put(&app, worker.id, |request_id| SecretPut {
        request_id,
        session_id: s.id,
        kind,
        name: name.clone(),
        value,
        vault: vault.clone(),
        vault_field: vault_field.clone(),
        passphrase,
        remember,
        comment: None,
    })
    .await?;
    tracing::info!(session_id = %s.id, ?kind, %name, ?vault, ?vault_field, remembered = outcome.remembered, "secret given");
    events::system(
        &app,
        &s,
        GIVEN,
        &given_text(
            kind,
            &name,
            vault.as_deref().map(|e| (e, vault_field.as_deref())),
            &outcome,
        ),
    )
    .await?;
    if let Some(p) = request {
        answered(&app, &user, &s, p, &outcome).await?;
    }
    Ok(Json(outcome))
}

/// The owner gave what request `p` asked for: the request closes with the call's result, the
/// card with `approval.response {option_id: give}`.
async fn answered(
    app: &AppState,
    user: &CurrentUser,
    s: &SessionRow,
    p: PendingRow,
    o: &SecretOutcome,
) -> ApiResult<()> {
    let frame = json!({"type": "mcp.result", "payload": McpResult::ok(&p.request_id, json!({
        "name": p.payload["secret"]["name"],
        "note": o.note,
        "path": o.path,
        "fingerprint": o.fingerprint,
        "remembered": o.remembered,
    }))});
    if !db::close_request(&app.db, p.id, Some(&frame)).await? {
        // Closed meanwhile (the runtime gave up): the agent has the secret, the card is done.
        return Ok(());
    }
    events::store_hub_event(
        app,
        s,
        events::user_author(user.id),
        "approval.response",
        json!({"request_id": p.request_id, "option_id": GIVE, "by": user.id.to_string()}),
        None,
        None,
    )
    .await?;
    requests::deliver_result(
        app,
        &PendingRow {
            result: Some(frame),
            ..p
        },
    )
    .await;
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SecretArgs {
    name: String,
    purpose: String,
    #[serde(default)]
    kind: Option<SecretKind>,
    #[serde(default)]
    vault: Option<String>,
    #[serde(default)]
    vault_field: Option<String>,
}

/// `hqc_secret(name, purpose, kind?, vault?, vault_field?)` (SPEC §7): the owner is asked with a
/// card in the session's feed; the call is answered when they give it ([`give`]) or decline.
/// Once per `request_id`: a repeat finds its request, waiting or answered. `vault`, the entry
/// the agent proposes, goes on the card only where the worker reads Vaultwarden; `vault_field`
/// and `reads_vault` (whether the agent named an entry or not) only where it also reads fields
/// ([`reads_vault_fields`]), since an older worker would ignore a field and give the password.
/// Elsewhere they are dropped.
pub async fn tool(app: &AppState, caller: &SessionRow, c: &McpCall) -> Result<Answer, McpError> {
    let a: SecretArgs = args(c.args.clone())?;
    let kind = a.kind.unwrap_or(SecretKind::Secret);
    if matches!(kind, SecretKind::SshKeygen | SecretKind::Share) {
        return Err(McpError::new(
            error_code::INVALID_ARGS,
            "kind is secret or ssh_key; make a key with hqc_ssh_keygen, give the user a secret with hqc_share_secret",
        ));
    }
    if !valid_name(&a.name) {
        return Err(McpError::new(
            error_code::INVALID_ARGS,
            "name is 1 to 64 letters, digits, '_', '-' and '.', not starting with '.' or '-'",
        ));
    }
    if a.vault_field.is_some() && a.vault.is_none() {
        return Err(McpError::new(
            error_code::INVALID_ARGS,
            "vault_field needs vault",
        ));
    }
    if let Some(e) = &a.vault {
        check_vault_entry(e).map_err(|m| McpError::new(error_code::INVALID_ARGS, m))?;
    }
    if let Some(f) = &a.vault_field {
        check_vault_field(f).map_err(|m| McpError::new(error_code::INVALID_ARGS, m))?;
    }
    let purpose = a.purpose.trim();
    if purpose.is_empty() || purpose.chars().count() > MAX_PURPOSE || !shown_line(purpose) {
        return Err(McpError::new(
            error_code::INVALID_ARGS,
            format!("purpose is one line of 1 to {MAX_PURPOSE} characters"),
        ));
    }
    if let Some(p) = db::request_by_id(&app.db, caller.id, KIND, &c.request_id)
        .await
        .map_err(internal)?
    {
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
    let worker = secrets_worker(app, caller)
        .await
        .map_err(|m| McpError::new(error_code::UNAVAILABLE, m))?;
    let mut secret = json!({"name": a.name, "kind": kind});
    if reads_vault(&worker) {
        let fields = reads_vault_fields(&worker);
        if fields {
            secret["reads_vault"] = json!(true);
        }
        if let Some(e) = a.vault {
            secret["vault"] = json!(e);
            if let (true, Some(f)) = (fields, a.vault_field) {
                secret["vault_field"] = json!(f);
            }
        }
    }
    let payload = json!({
        "request_id": c.request_id,
        "tool": hqc_proto::mcp::SECRET,
        "description": purpose,
        "secret": secret,
        "options": [
            {"id": hqc_proto::frame::worker_approval::DENY, "label": "Decline", "canonical": "deny"},
        ],
    });
    match db::open_request_as(
        &app.db,
        KIND,
        caller.id,
        &c.request_id,
        &payload,
        None,
        caller.worker_id,
    )
    .await
    .map_err(internal)?
    {
        db::Opened::New => {}
        db::Opened::Repeat => return Ok(Answer::Later),
        db::Opened::Taken => {
            return Err(McpError::new(error_code::UNAVAILABLE, db::REQUEST_ID_TAKEN))
        }
    }
    tracing::info!(session_id = %caller.id, request_id = %c.request_id, name = %a.name, "hqc_secret asks the owner");
    events::store_hub_event(
        app,
        caller,
        json!({"kind": "system"}),
        "approval.request",
        payload,
        None,
        None,
    )
    .await
    .map_err(internal)?;
    Ok(Answer::Later)
}

/// The `mcp.result` of an `hqc_secret` the owner declined.
pub fn declined(request_id: &str) -> Value {
    json!({"type": "mcp.result", "payload": McpResult::err(
        request_id,
        error_code::UNAVAILABLE,
        "the user declined to give the secret; go on without it or ask them in the chat",
    )})
}

/// The `mcp.result` of an `hqc_secret` whose request the hub cancelled.
pub fn cancelled(request_id: &str, reason: hqc_proto::event::CancelReason) -> Value {
    let why = serde_json::to_value(reason).unwrap_or_default();
    json!({"type": "mcp.result", "payload": McpResult::err(
        request_id,
        error_code::UNAVAILABLE,
        format!(
            "the request for the secret was cancelled ({})",
            why.as_str().unwrap_or("cancelled")
        ),
    )})
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct KeygenArgs {
    name: String,
    #[serde(default)]
    comment: Option<String>,
}

/// `hqc_ssh_keygen(name, comment?)` (SPEC §7): `{name, fingerprint, public_key, note}`, off the
/// connection's loop (the worker answers `secret.put` on the connection the call came by).
pub async fn keygen(app: &AppState, caller: &SessionRow, c: &McpCall) -> Result<Answer, McpError> {
    let a: KeygenArgs = args(c.args.clone())?;
    if !valid_name(&a.name) {
        return Err(McpError::new(
            error_code::INVALID_ARGS,
            "name is 1 to 64 letters, digits, '_', '-' and '.', not starting with '.' or '-'",
        ));
    }
    if let Some(cm) = &a.comment {
        if cm.chars().count() > 100 || !shown_line(cm) {
            return Err(McpError::new(
                error_code::INVALID_ARGS,
                "comment is one line of at most 100 characters",
            ));
        }
    }
    if caller.workspace_id.is_none() {
        return Err(McpError::new(
            error_code::UNAVAILABLE,
            "this session has no workspace to keep a key for",
        ));
    }
    let worker = secrets_worker(app, caller)
        .await
        .map_err(|m| McpError::new(error_code::UNAVAILABLE, m))?;
    let (app, caller) = (app.clone(), caller.clone());
    Ok(Answer::Wait(Box::pin(async move {
        let name = a.name.clone();
        let o = put(&app, worker.id, |request_id| SecretPut {
            request_id,
            session_id: caller.id,
            kind: SecretKind::SshKeygen,
            name: a.name,
            value: None::<SecretValue>,
            vault: None,
            vault_field: None,
            passphrase: None,
            remember: true,
            comment: a.comment,
        })
        .await?;
        tracing::info!(session_id = %caller.id, %name, "ssh key made for the workspace");
        events::system(
            &app,
            &caller,
            GIVEN,
            &given_text(SecretKind::SshKeygen, &name, None, &o),
        )
        .await
        .map_err(internal)?;
        Ok(Some(json!({
            "name": name,
            "fingerprint": o.fingerprint,
            "public_key": o.public_key,
            "note": o.note,
        })))
    })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ShareArgs {
    name: String,
    purpose: String,
}

/// `hqc_share_secret(name, purpose)` (SPEC §7): `{name, note}`. The worker reads
/// `$HQC_SECRETS/<name>` of the running agent; the value stays in [`AppState::shared_secrets`]
/// under the id of the card in the feed and goes nowhere else: not into an event, a log line,
/// an error or the answer to the agent. Off the connection's loop, like [`keygen`].
pub async fn share(app: &AppState, caller: &SessionRow, c: &McpCall) -> Result<Answer, McpError> {
    let a: ShareArgs = args(c.args.clone())?;
    if !valid_name(&a.name) {
        return Err(McpError::new(
            error_code::INVALID_ARGS,
            "name is 1 to 64 letters, digits, '_', '-' and '.', not starting with '.' or '-'",
        ));
    }
    let purpose = a.purpose.trim().to_string();
    if purpose.is_empty() || purpose.chars().count() > MAX_PURPOSE || !shown_line(&purpose) {
        return Err(McpError::new(
            error_code::INVALID_ARGS,
            format!("purpose is one line of 1 to {MAX_PURPOSE} characters"),
        ));
    }
    let worker = secrets_worker(app, caller)
        .await
        .map_err(|m| McpError::new(error_code::UNAVAILABLE, m))?;
    let (app, caller) = (app.clone(), caller.clone());
    Ok(Answer::Wait(Box::pin(async move {
        let name = a.name;
        let o = put(&app, worker.id, |request_id| SecretPut {
            request_id,
            session_id: caller.id,
            kind: SecretKind::Share,
            name: name.clone(),
            value: None::<SecretValue>,
            vault: None,
            vault_field: None,
            passphrase: None,
            remember: false,
            comment: None,
        })
        .await?;
        let value = o
            .value
            .clone()
            .ok_or_else(|| internal("the worker gave no value for secret.put share"))?;
        let secret_id = Uuid::now_v7();
        app.shared_secrets.lock().unwrap().insert(
            secret_id,
            Shared {
                session_id: caller.id,
                value,
            },
        );
        tracing::info!(session_id = %caller.id, %name, "secret shared with the owner");
        events::system_with(
            &app,
            &caller,
            json!({
                "text": given_text(SecretKind::Share, &name, None, &o),
                "code": SHARED,
                "shared_secret": {"secret_id": secret_id, "name": name, "purpose": purpose},
            }),
        )
        .await
        .map_err(internal)?;
        Ok(Some(json!({"name": name, "note": o.note})))
    })))
}

/// `POST /api/sessions/{id}/secrets/{secret_id}/value` (SPEC §6): the value of a secret the
/// session's agent shared, for the owner's Copy; `404` for another session's id and for one the
/// hub no longer holds (it restarted). A `POST`, so that no `GET` an agent may call through
/// `hqc_api` returns it.
pub async fn shared_value(
    State(app): State<AppState>,
    user: CurrentUser,
    Path((id, secret_id)): Path<(Uuid, Uuid)>,
) -> ApiResult<Json<SharedSecretValue>> {
    let s = api::session_for(&app, &user, id).await?;
    let held = app.shared_secrets.lock().unwrap();
    match held.get(&secret_id) {
        Some(h) if h.session_id == s.id => Ok(Json(SharedSecretValue {
            value: h.value.clone(),
        })),
        _ => Err(ApiError::NotFound),
    }
}

/// A request to the worker `worker`, online, with the errors of a secret's request: offline
/// `409 worker_offline`, no answer `504`, the worker's refusal `422 secret_refused`.
async fn ask_worker(
    app: &AppState,
    worker: Uuid,
    build: impl FnOnce(String) -> HubFrame,
) -> ApiResult<ResultBody> {
    let conn = app
        .workers
        .get(worker)
        .ok_or_else(|| ApiError::Conflict("worker_offline", "the worker is offline".into()))?;
    match conn.request(build, PUT_TIMEOUT).await {
        Ok(b) => Ok(b),
        Err(RequestError::Offline) => Err(ApiError::Conflict(
            "worker_offline",
            "the worker is offline".into(),
        )),
        Err(RequestError::Timeout) => Err(ApiError::WorkerTimeout),
        Err(RequestError::Worker(e)) => Err(ApiError::Unprocessable("secret_refused", e.message)),
    }
}

/// `GET /api/sessions/{id}/vault`: the entries of the Vaultwarden the session's worker reads
/// (`{vault_entries: [{id, name, user?, folder?, kind}]}`, never a value), for the owner to pick
/// one as the `vault` of [`give`]. The session owner's, a session that takes secrets as `give`
/// asks (not a system or an archived one); `409 unavailable` on a worker that does not list the
/// entries, `409 worker_offline`, `422 secret_refused` with the worker's reason (Vaultwarden
/// locked and not unlocked, `rbw` missing), `504 worker_timeout`.
pub async fn vault_entries(
    State(app): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<VaultEntryList>> {
    let s = api::session_for(&app, &user, id).await?;
    api::not_system(&s)?;
    if s.archived {
        return Err(ApiError::Conflict(
            "archived",
            "the session is archived".into(),
        ));
    }
    let worker = secrets_worker(&app, &s)
        .await
        .map_err(|m| ApiError::Conflict("unavailable", m))?;
    if !lists_vault(&worker) {
        return Err(ApiError::Conflict(
            "unavailable",
            format!(
                "worker {} lists no Vaultwarden entries: vault is off in its worker.toml, or update it",
                worker.name
            ),
        ));
    }
    match ask_worker(&app, worker.id, |request_id| {
        HubFrame::VaultList(VaultListRequest { request_id })
    })
    .await?
    {
        ResultBody::VaultEntries(r) => Ok(Json(r)),
        _ => Err(anyhow::anyhow!("vault.list answered with another result").into()),
    }
}

/// `GET /api/workspaces/{id}/keys` (SPEC §6): the names and fingerprints of the ssh keys the
/// worker keeps for the owner's workspace.
pub async fn keys(
    State(app): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<WorkspaceKeyList>> {
    let ws = api::workspace_for(&app, &user, id).await?;
    let path = ws.path.clone();
    match ask_worker(&app, ws.worker_id, |request_id| {
        HubFrame::WorkspaceKeys(WorkspaceKeysRequest { request_id, path })
    })
    .await?
    {
        ResultBody::WorkspaceKeys(r) => Ok(Json(r)),
        _ => Err(anyhow::anyhow!("workspace.keys answered with another result").into()),
    }
}

/// `DELETE /api/workspaces/{id}/keys/{name}`: `204`, `404` for a key the workspace has not.
pub async fn delete_key(
    State(app): State<AppState>,
    user: CurrentUser,
    Path((id, name)): Path<(Uuid, String)>,
) -> ApiResult<StatusCode> {
    let ws = api::workspace_for(&app, &user, id).await?;
    if !valid_name(&name) {
        return Err(ApiError::NotFound);
    }
    let path = ws.path.clone();
    match ask_worker(&app, ws.worker_id, |request_id| {
        HubFrame::WorkspaceKeyDelete(WorkspaceKeyDelete {
            request_id,
            path,
            name,
        })
    })
    .await?
    {
        ResultBody::WorkspaceKeyDeleted(r) if r.key_deleted => Ok(StatusCode::NO_CONTENT),
        ResultBody::WorkspaceKeyDeleted(_) => Err(ApiError::NotFound),
        _ => Err(anyhow::anyhow!("workspace.key_delete answered with another result").into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_shown_lines() {
        for ok in ["WIFI_PASS", "pi-lab", "a.b", "x"] {
            assert!(valid_name(ok), "{ok}");
        }
        for bad in ["", ".x", "-x", "a/b", "a b", &"x".repeat(65)] {
            assert!(!valid_name(bad), "{bad}");
        }
        assert!(shown_line("the Wi-Fi password of the camera"));
        for bad in ["a\nb", "a\u{202E}b", "a\u{2028}b", "a\u{0007}"] {
            assert!(!shown_line(bad), "{bad:?}");
        }
    }
}
