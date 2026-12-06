//! `hqc_card` on the worker (SPEC 0.313): the daemon checks the call, uploads the page like
//! `hqc_attach` does, and, once the hub allowed it, runs the script ([`crate::cards`]).
//!
//! Before anything is uploaded or sent:
//! - a session without a working folder (`restricted`: it has no tool that runs commands) is
//!   refused;
//! - a command that a `deny` rule of the session's environment stops is refused, as the same
//!   command of a Bash call is ([`Policy::denied_by`]): the rules of `[permissions]` in
//!   `worker.toml`, the whole command and each part of it between shell operators; the commands in
//!   a script file or inside `sh -c '…'` it does not see;
//! - the page is read by the rules of `hqc_attach` ([`super::attach::resolve`]) and is at most
//!   [`MAX_PAGE`] bytes.
//!
//! The hub's answer to the call is `{card, run: true, page}` once the owner allowed it
//! (`{denied: true}` if not). The daemon takes the call out of its open ones first, and only a call
//! that was still open starts the script; the agent gets `{card}`.

use std::path::Path;
use std::sync::Arc;

use hqc_proto::event::ArtifactKind;
use hqc_proto::frame::McpError;
use hqc_proto::mcp::{error_code, CardCall};
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use super::attach::{open_regular, resolve, Attacher, Folders};
use crate::cards::Launch;
use crate::config::Environment;
use crate::link::HubLink;
use crate::permissions::Policy;

/// The largest page file.
pub const MAX_PAGE: u64 = 256 * 1024;

/// What the daemon knows of a session besides its folders, for `hqc_card`.
#[derive(Debug, Clone, PartialEq)]
pub struct CardHome {
    /// The environment of the session's folder: its `deny` rules and what the script runs with.
    pub environment: Arc<Environment>,
    /// The session has no working folder and no tool that runs commands.
    pub restricted: bool,
    /// The session runs on a model provider.
    pub provider: bool,
}

/// The arguments as the agent gives them (the `inputSchema` of [`hqc_proto::mcp::CARD`]).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    title: String,
    command: String,
    page_file: String,
    replaces: Option<String>,
}

/// What the script is run by after the hub's answer: kept from the call, since the session's
/// agent may be gone by then.
pub struct CardRun {
    pub title: String,
    pub command: String,
    pub workdir: std::path::PathBuf,
    pub environment: Arc<Environment>,
    pub provider: bool,
}

fn invalid(m: impl Into<String>) -> McpError {
    McpError::new(error_code::INVALID_ARGS, m)
}

impl Attacher {
    /// Checks the call and uploads the page for `session_id`: the arguments of the `mcp.call`
    /// that follows, and what the script is run by when the hub allows it.
    pub async fn prepare_card(
        &self,
        session_id: Uuid,
        folders: &Folders,
        home: &CardHome,
        args: Value,
    ) -> Result<(Value, CardRun), McpError> {
        let a: Args = serde_json::from_value(if args.is_null() {
            Value::Object(Default::default())
        } else {
            args
        })
        .map_err(|e| invalid(e.to_string()))?;
        if home.restricted {
            return Err(invalid(
                "this session has no working folder: it runs no commands, so no card",
            ));
        }
        let policy = Policy::new(&home.environment.permissions);
        if let Some(rule) = policy.denied_by("Bash", &json!({ "command": a.command })) {
            return Err(invalid(format!(
                "the worker's rule {rule} stops this command: a card runs it like a Bash call"
            )));
        }
        let real = resolve(&self.allowed_roots, folders, &a.page_file)?;
        let (file, size) = open_regular(&real, MAX_PAGE)?;
        let name = Path::new(&a.page_file)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let artifact_id = self
            .client
            .upload(session_id, file, size, &name, Some(ArtifactKind::Html))
            .await
            .inspect_err(|e| {
                tracing::warn!(%session_id, path = %real.display(), code = %e.code, "card page upload: {}", e.message);
            })?;
        tracing::info!(%session_id, path = %real.display(), %artifact_id, "page uploaded for hqc_card");
        let call = CardCall {
            artifact_id,
            title: a.title.clone(),
            command: a.command.clone(),
            page_file: real.display().to_string(),
            replaces: a.replaces,
        };
        Ok((
            serde_json::to_value(call).expect("CardCall serializes"),
            CardRun {
                title: a.title,
                command: a.command,
                workdir: folders.workdir.clone(),
                environment: home.environment.clone(),
                provider: home.provider,
            },
        ))
    }
}

/// The hub allowed the call: runs the script. The result for the agent is `{card}`; the hub's
/// `{denied: true}` and every other answer go back as they are.
pub async fn run(
    link: &HubLink,
    session_id: Uuid,
    request_id: Uuid,
    card: CardRun,
    answer: Value,
) -> Result<Value, McpError> {
    if answer.get("run") != Some(&Value::Bool(true)) {
        return Ok(answer);
    }
    let id = |k: &str| {
        answer
            .get(k)
            .and_then(Value::as_str)
            .and_then(|s| s.parse::<Uuid>().ok())
    };
    let (Some(card_id), Some(artifact_id)) = (id("card"), id("page")) else {
        return Err(McpError::new(
            error_code::INTERNAL,
            "the hub's answer to hqc_card names no card and page",
        ));
    };
    // The cap of the turn that made the card, as the hub stored it: `null` for none. An answer
    // without the key (an older hub's, which sent it only for a capped turn) and a cap this
    // worker cannot read are held as the lowest mode.
    let cap = match answer.get("cap") {
        Some(Value::Null) => None,
        Some(c) => Some(
            serde_json::from_value::<hqc_proto::frame::PermissionMode>(c.clone())
                .unwrap_or_default(),
        ),
        None => Some(hqc_proto::frame::PermissionMode::Ask),
    };
    link.cards()
        .start(
            link,
            Launch {
                session_id,
                card_id,
                request_id: request_id.to_string(),
                title: card.title,
                command: card.command,
                artifact_id,
                workdir: card.workdir,
                environment: card.environment,
                provider: card.provider,
                cap,
            },
        )
        .await?;
    Ok(json!({ "card": card_id }))
}
