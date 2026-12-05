//! A session's decision on the MCP calls its scripts make (SPEC 0.321, §7.2).
//!
//! A script the agent started, or a live card's script, calls a tool of one of the hub's MCP
//! servers through the daemon's socket ([`crate::mcp::daemon`]); the daemon puts the call to the
//! session's task ([`ScriptAsk`]), which holds it to what the agent's own call is held to. The
//! rules are those of `[permissions]`, the Claude Code settings files the agent is started with
//! and hqc's rules of the folder ([`permissions::tool_rules`]; not managed settings, nor the
//! `.claude/settings.local.json` of a repository nested inside the workspace), decided in the
//! CLI's order:
//!
//! 1. a deny rule of any source refuses it;
//! 2. an ask rule of any source asks the owner, in every mode, as the CLI does even in `allow_all`;
//! 3. an allow rule of `[permissions]` or of the user's settings file, hqc's rules of the folder,
//!    and what the owner allowed for the rest of the session (the runtime's session rules,
//!    [`Adapter::allowed_for_session`], and the ones an earlier card of a script gave) run it;
//!    the workspace's settings files, which the agent writes as it works there, give no allow
//!    rule (the user's file is trusted although a script, running as the worker's user, can
//!    write it too);
//! 4. otherwise the mode decides: the session's mode lowered by the cap of the agent's running
//!    turn (for a script of the agent) or by the cap of the turn that made the card (for a card's
//!    script). The owner is asked with a permission card unless the mode is `allow_all` and no
//!    approver decides the session's requests: `auto` is held as `ask`, since a script's call has
//!    no classifier and no owner behind it; only `allow_all` runs it.
//!
//! The decision of a call that may run carries why it may ([`Why`]); the daemon builds the text of
//! the `script_call` line (who called, what, why, with which arguments) and sends it in the
//! `mcp.upstream` frame, and the hub stores it when it dispatches the call, after its limits, so a
//! call it refuses leaves no line and one it sent to the server leaves one.
//!
//! One card is open at a time; the other calls wait, and are decided again when it is answered. A
//! card whose script is gone is withdrawn. The card is an ordinary `approval.request` of the
//! session, answered by the owner like the agent's own, but it never reaches the runtime: its
//! answer is taken here before the adapter.

use hqc_proto::event::{
    ApprovalCanonical, ApprovalOption, Author, CancelReason, EventKind, OPTION_SERVER_ALWAYS,
    OPTION_SERVER_SESSION,
};
use hqc_proto::frame::PermissionMode;
use hqc_proto::mcp::error_code;
use serde_json::Value;
use tokio::sync::oneshot;
use uuid::Uuid;

use super::Session;
use crate::mcp::{ScriptAsk, ScriptSource};
use crate::permissions;

/// Resolves when the script that asked about the open card is gone; never when no card is open.
pub(super) async fn card_gone(
    reply: Option<&mut oneshot::Sender<Result<String, hqc_proto::frame::McpError>>>,
) {
    match reply {
        Some(r) => r.closed().await,
        None => std::future::pending().await,
    }
}

/// The permission card open for a script's call.
pub(super) struct ScriptCard {
    request_id: String,
    tool: String,
    args: Value,
    /// The option ids the card offered: only these are taken.
    offered: Vec<String>,
    pub(super) reply: oneshot::Sender<Result<String, hqc_proto::frame::McpError>>,
}

/// Why a script's call was let run, for its line in the chat.
enum Why {
    /// An allow rule of `[permissions]`, the user's settings or hqc's folder rules, with its
    /// source.
    Rule(String),
    /// The owner allowed it, or the tool, for the rest of the session.
    Session,
    /// The owner allowed every tool of this server for the rest of the session.
    Server(String),
    /// The session runs in `allow_all`.
    AllowAll,
    /// The owner allowed this call on its card.
    Once,
}

impl Why {
    fn text(&self) -> String {
        match self {
            Why::Rule(rule) => format!("the rule {}", crate::mcp::code_span(rule, 128)),
            Why::Session => "allowed for this session by the owner".into(),
            Why::Server(server) => format!("all {server} tools allowed by the owner"),
            Why::AllowAll => "the session runs in Allow all".into(),
            Why::Once => "allowed once by the owner".into(),
        }
    }
}

enum Verdict {
    Run(Why),
    Refuse(String),
    /// The mode or an approver asks the owner: the card offers the usual answers.
    Ask,
    /// An ask rule (with its source) asks: only once and deny are offered, since nothing the owner
    /// allows for later outranks the rule.
    AskRule(String),
}

fn refused(why: impl Into<String>) -> hqc_proto::frame::McpError {
    hqc_proto::frame::McpError::new(error_code::UNAUTHORIZED, why)
}

impl Session {
    /// A script's call arrives: decided now, or put behind the card that is open.
    pub(super) fn on_script_ask(&mut self, ask: ScriptAsk) {
        if ask.reply.is_closed() {
            return;
        }
        if self.script_card.is_some() {
            self.script_waiting.push_back(ask);
            return;
        }
        self.script_settle(ask);
    }

    /// Lets `ask` run, refuses it, or raises the card for it.
    fn script_settle(&mut self, ask: ScriptAsk) {
        match self.script_verdict(&ask) {
            Verdict::Run(why) => {
                let _ = ask.reply.send(Ok(why.text()));
            }
            Verdict::Refuse(why) => {
                let _ = ask.reply.send(Err(refused(why)));
            }
            Verdict::Ask => self.raise_script_card(ask, None),
            Verdict::AskRule(rule) => self.raise_script_card(ask, Some(rule)),
        }
    }

    /// The calls that waited for the card, decided again in order until one raises the next.
    fn script_next(&mut self) {
        while self.script_card.is_none() {
            let Some(ask) = self.script_waiting.pop_front() else {
                return;
            };
            if !ask.reply.is_closed() {
                self.script_settle(ask);
            }
        }
    }

    fn script_verdict(&self, ask: &ScriptAsk) -> Verdict {
        let tool = format!("mcp__{}__{}", ask.server, ask.tool);
        let hqc = self
            .spec
            .folder_rules
            .as_ref()
            .map(|r| r.list())
            .unwrap_or_default();
        let rules = permissions::tool_rules(
            &self.spec.environment.permissions,
            self.spec.environment.project_settings,
            self.claude_dir.as_deref(),
            &self.spec.workspace,
            &hqc,
            &tool,
        );
        if let Some(rule) = rules.deny {
            return Verdict::Refuse(format!("the rule {rule} stops this call"));
        }
        if let Some(rule) = rules.ask {
            return Verdict::AskRule(rule);
        }
        if let Some(rule) = rules.allow {
            return Verdict::Run(Why::Rule(rule));
        }
        if let Some(server) = self.script_rules.server_of(&tool) {
            return Verdict::Run(Why::Server(server.into()));
        }
        if self.script_rules.matches(&tool, &ask.args)
            || self.adapter.allowed_for_session(&tool, &ask.args)
        {
            return Verdict::Run(Why::Session);
        }
        // The cap of the turn holds a script as it holds the agent: of the agent's running turn
        // for a script of the agent, of the turn that made the card for a card's script.
        let cap = match ask.source {
            ScriptSource::Agent => self.turn_cap(),
            ScriptSource::Card { cap } => cap,
        };
        let mode = cap.map_or(self.spec.permission_mode, |c| {
            self.spec.permission_mode.min(c)
        });
        // No classifier and no owner stand behind a script's call: only `allow_all` runs it.
        if self.spec.approver || mode != PermissionMode::AllowAll {
            Verdict::Ask
        } else {
            Verdict::Run(Why::AllowAll)
        }
    }

    /// The owner is asked about `ask`, as about the agent's own call.
    fn raise_script_card(&mut self, ask: ScriptAsk, ask_rule: Option<String>) {
        let tool = format!("mcp__{}__{}", ask.server, ask.tool);
        let option = |id: &str, label: &str, canonical| ApprovalOption {
            id: id.into(),
            label: label.into(),
            canonical,
            grant: None,
        };
        let mut options = vec![option("once", "Allow once", ApprovalCanonical::Once)];
        // An ask rule outranks every later allowance, and "always" would write a rule the
        // agent's own engine may then apply to its own ask-rule requests: once and deny only.
        if ask_rule.is_none() {
            options.push(option(
                "session",
                "Allow for this session",
                ApprovalCanonical::Session,
            ));
        }
        // Not for a server name another server's tools could share: the rule would cover both.
        if let Some(server) =
            hqc_proto::rules::unambiguous_mcp_server(&tool).filter(|_| ask_rule.is_none())
        {
            options.push(option(
                OPTION_SERVER_SESSION,
                &format!("Allow all {server} tools for this session"),
                ApprovalCanonical::Session,
            ));
            if self.spec.folder_rules.is_some() && !self.spec.restricted {
                options.push(option(
                    OPTION_SERVER_ALWAYS,
                    &format!("Always allow all {server} tools in this folder"),
                    ApprovalCanonical::Always,
                ));
            }
        }
        options.push(option("deny", "Deny", ApprovalCanonical::Deny));
        let request_id = format!("script-mcp-{}", Uuid::now_v7());
        let turn_cap = match ask.source {
            ScriptSource::Agent => self.turn_cap(),
            ScriptSource::Card { cap } => cap,
        };
        let ev = crate::adapter::new_event(
            self.id,
            Author::Agent { id: self.id },
            EventKind::ApprovalRequest {
                request_id: request_id.clone(),
                tool: tool.clone(),
                description: format!("A script of this session calls {tool}"),
                args_preview: Some(crate::adapter::claude_code::engine::args_preview(
                    &tool, &ask.args,
                )),
                options: options.clone(),
                expires_at: None,
                policy_hint: None,
                rule_suggestions: None,
                secret: None,
                reason: Some(match &ask_rule {
                    Some(rule) => format!("An ask rule {rule} requires approval for this call"),
                    None => "A script the agent started (Bash, Monitor) or a live card's script \
                             asks to call a tool of one of the hub's MCP servers"
                        .into(),
                }),
                display_name: None,
                // Every card of a script is the owner's alone: the hub's `auto_approve` would answer
                // `once` to one that is not, and a script's call in Auto has no one else behind it.
                human_only: true,
                subagent: None,
                turn_cap,
                // The owner answers: a script's call is not the approver's to decide (SPEC 0.321).
                approver_mode: false,
                ask_rule: ask_rule.is_some(),
                safety_check: false,
                approver: None,
                handover: None,
            },
        );
        tracing::info!(session_id = %self.id, %tool, "a script's call asks the owner");
        self.send_event(ev);
        self.script_card = Some(ScriptCard {
            request_id,
            tool,
            args: ask.args,
            offered: options.into_iter().map(|o| o.id).collect(),
            reply: ask.reply,
        });
    }

    /// The script of the open card is gone: the card is withdrawn, the next call goes on.
    pub(super) fn script_card_gone(&mut self) {
        let Some(card) = self.script_card.take() else {
            return;
        };
        tracing::info!(session_id = %self.id, tool = %card.tool, "a script's call is gone, its card withdrawn");
        let ev = crate::adapter::new_event(
            self.id,
            Author::Agent { id: self.id },
            EventKind::ApprovalCancel {
                request_id: card.request_id,
                reason: CancelReason::Withdrawn,
            },
        );
        self.send_event(ev);
        self.script_next();
    }

    /// The hub's answer to a request: `None` when it is not the open script card's, `Some` the
    /// outcome of taking it (an option the card did not offer leaves the card open).
    pub(super) fn script_answer(
        &mut self,
        request_id: &str,
        option_id: &str,
        message: Option<&str>,
    ) -> Option<anyhow::Result<()>> {
        if self.script_card.as_ref()?.request_id != request_id {
            return None;
        }
        if !self
            .script_card
            .as_ref()
            .is_some_and(|c| c.offered.iter().any(|o| o == option_id))
        {
            return Some(Err(anyhow::anyhow!(
                "approval option {option_id:?} was not offered"
            )));
        }
        let card = self.script_card.take()?;
        let outcome = match option_id {
            "once" => Ok(Why::Once.text()),
            "session" => {
                // The whole tool, whatever its arguments.
                let grant = serde_json::json!({"toolName": card.tool});
                self.script_rules.add(&card.tool, &card.args, &[grant]);
                Ok(Why::Session.text())
            }
            OPTION_SERVER_SESSION | OPTION_SERVER_ALWAYS => {
                // Offered only for an unambiguous server name.
                let server = hqc_proto::rules::unambiguous_mcp_server(&card.tool);
                if let Some(server) = server {
                    self.script_rules.add_server(server);
                }
                let why = server.map_or(Why::Once, |s| Why::Server(s.into()));
                Ok(why.text())
            }
            _ => Err(refused(match message {
                Some(m) => format!("the owner denied this call: {m}"),
                None => "the owner denied this call, or the request was closed".to_string(),
            })),
        };
        tracing::info!(session_id = %self.id, tool = %card.tool, option = option_id, "a script's call answered");
        let _ = card.reply.send(outcome);
        self.script_next();
        Some(Ok(()))
    }
}
