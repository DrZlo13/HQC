//! Transcript records to SPEC §4 events, for the mirror and the import (SPEC §9.1, §9.2).
//!
//! Only main-chain `user`/`assistant` records ([`Message::is_main`]) and messages typed during
//! a turn; every content block is one event with the id of SPEC §3 Event
//! ([`Event::id_from_claude_block`]), the same the adapter gives the same block in stream-json:
//! - `user` text (a typed prompt) → `user.message` with `delivery: delivered`;
//! - `attachment` `queued_command` a person typed while a turn ran
//!   ([`Attachment::queued_prompt`]) → `user.message` the same way, at the time it was typed;
//! - `user` `tool_result` → `tool.result`; of an answered `AskUserQuestion` (`toolUseResult`
//!   with `questions` and `answers`) also `clarify.request` and `clarify.response`, ids
//!   [`Event::id_from_claude_part`], which the client draws as the closed question card;
//! - `assistant` text, or a `thinking` block the API tagged narration (`is_narration` of the
//!   adapter) → `agent.message`, `final` when the record's `stop_reason` is `end_turn` (2.1.308
//!   writes it on every block of the turn's last message), `in_reply_to` the last prompt of
//!   the file;
//! - `assistant` `tool_use` → `tool.call`, any other non-empty `thinking` → `agent.thinking`;
//! - `assistant` text with `model` `<synthetic>` (the CLI's own reply) → `agent.message`
//!   with `runtime: true`, and with `stop_reason` `refusal` (its reply to a model refusal)
//!   also `refusal: true`; none for "No response requested." without `isApiErrorMessage`,
//!   the placeholder it writes on a resume for a turn that ended without a reply (lost or
//!   interrupted);
//! - `user` with `origin.kind` `task-notification` (a background task ended; the CLI writes
//!   `<task-notification>…<summary>…</summary>` as its text), and an `attachment`
//!   `queued_command` with `commandMode: task-notification` (one that came while a turn ran,
//!   only a task's end, with `<status>`: a Monitor's event gives none) → `system
//!   task_notification` with the summary, and `<tool-use-id>`, `<status>` and `<task-id>` of
//!   the text before `<summary>` as `call_id`, `status` and `task_id`. While the worker's own
//!   process runs the session the mirror does not emit it: the adapter reported the
//!   stream-json line, whose uuid differs;
//! - the CLI's own lines written as `user` text: `[Request interrupted by user]` and `[Request
//!   interrupted by user for tool use]` → `system turn_interrupted` "Interrupted";
//!   `<command-name>/x</command-name>…<command-args>a</command-args>` (or with
//!   `<command-message>` first) → `user.message` `/x a`;
//!   `<local-command-stdout>…` / `<local-command-stderr>…` → `system command_output` with the
//!   output, none for an empty one; never a `user.message` with the tags;
//! - `system` `local_command` (a slash command's output, 2.1.312) → `system command_output`
//!   the same way;
//! - an `attachment` `goal_status` (the session's goal set, checked, met, failed or cleared)
//!   → `system goal`, the event the adapter sends for the same record ([`goal_event`]; SPEC
//!   0.218). While the worker's own process runs the session the mirror does not emit it: the
//!   adapter read the record from the transcript and reported it;
//! - the summary record after a `system` `compact_boundary` → `system context_compacted` with
//!   the summary ([`compaction`]), as from the adapter but without its `trigger` and token
//!   counts.
//!
//! Empty thinking (2.1.308 writes only a signature), an `assistant` text that is the CLI's
//! [`NO_CONTENT`], images and unknown blocks give no event.
//! `session_id` and the author ids are nil: the worker does not know the hqc session, the
//! hub fills them in (`mirror.event`, SPEC §5.4). Timestamps are the records' own.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use hqc_claude_jsonl::{goal_of, Attachment, Message, Record};
use hqc_proto::event::{Author, ClarifyAnswer, Delivery, Event, EventKind};
use hqc_proto::frame::{MAX_SUBAGENT_HISTORY, MAX_SUBAGENT_HISTORY_BYTES};
use uuid::Uuid;

use crate::adapter::claude_code::engine::{
    args_preview, goal_event, parse_questions, patch, preview, prose, result_text, text,
    COMMAND_OUTPUT, CONTEXT_COMPACTED, CONTEXT_COMPACTED_TEXT, ERROR_TEXT_LIMIT, NO_CONTENT,
    PREVIEW_LIMIT, REFUSAL, SYNTHETIC_MODEL, TASK_NOTIFICATION, TURN_INTERRUPTED,
    TURN_INTERRUPTED_TEXT,
};

/// `origin.kind` of the `user` record of a background task's notification (2.1.312), and
/// `commandMode` of the `queued_command` of one that came while a turn ran.
const TASK_NOTIFICATION_ORIGIN: &str = "task-notification";

/// The texts of the `user` record the CLI writes when an interrupt stops a turn (2.1.312).
const INTERRUPTED: [&str; 2] = [
    "[Request interrupted by user]",
    "[Request interrupted by user for tool use]",
];

/// The text of the CLI's synthetic reply to a turn cut short (2.1.312).
const NO_RESPONSE_REQUESTED: &str = "No response requested.";

/// A main-chain record of a background task's notification: a `user` record, or an
/// `attachment` of a task's end that came while a turn ran ([`queued_notification`]).
pub fn is_task_notification(record: &Record) -> bool {
    match record {
        Record::User(m) => m.is_main() && m.origin_kind() == Some(TASK_NOTIFICATION_ORIGIN),
        Record::Attachment(a) => queued_notification(a).is_some(),
        _ => false,
    }
}

/// The content blocks of a background task's end that came while a turn ran: a main-chain
/// `attachment` `queued_command` with `commandMode: task-notification` (2.1.312, `prompt` a
/// string, as one `text` block) whose text has `<status>` before `<summary>`; `None` for any
/// other attachment, a Monitor's event among them (it has no `<status>` there).
fn queued_notification(a: &Attachment) -> Option<Vec<serde_json::Value>> {
    let q = &a.attachment;
    if a.is_sidechain
        || q["type"] != "queued_command"
        || q["commandMode"] != TASK_NOTIFICATION_ORIGIN
    {
        return None;
    }
    let blocks = match &q["prompt"] {
        serde_json::Value::String(s) => vec![serde_json::json!({"type": "text", "text": s})],
        serde_json::Value::Array(b) => b.clone(),
        _ => return None,
    };
    let body = blocks
        .iter()
        .filter(|b| b["type"] == "text")
        .find_map(|b| b["text"].as_str())
        .unwrap_or("");
    tag(head(body), "status").is_some().then_some(blocks)
}

/// A message a person typed while a turn ran ([`Attachment::queued_prompt`]).
pub fn is_queued_prompt(record: &Record) -> bool {
    matches!(record, Record::Attachment(a) if a.queued_prompt().is_some())
}

/// The events of one record; `in_reply_to`: event id of the file's last prompt.
pub fn record_events(record: &Record, in_reply_to: Option<Uuid>) -> Vec<Event> {
    match record {
        Record::User(m) if m.is_main() => user(m),
        Record::Assistant(m) if m.is_main() => assistant(m, in_reply_to),
        Record::Attachment(a) if goal_of(a).is_some() => goal(a).into_iter().collect(),
        Record::Attachment(a) => match (a.uuid, queued_notification(a)) {
            (Some(uuid), Some(blocks)) => {
                vec![notification(
                    uuid,
                    parse_ts(a.timestamp.as_deref()),
                    &blocks,
                )]
            }
            _ => queued(a),
        },
        Record::System(s) => local_command(s),
        _ => vec![],
    }
}

/// A main-chain `attachment` `goal_status` record: the CLI wrote about the session's goal.
pub fn is_goal_status(record: &Record) -> bool {
    matches!(record, Record::Attachment(a) if goal_of(a).is_some())
}

/// `system goal` of a goal record, at the record's own time ([`goal_event`] otherwise).
fn goal(a: &Attachment) -> Option<Event> {
    let g = goal_of(a)?;
    let mut e = goal_event(Uuid::nil(), &g);
    e.ts = parse_ts(g.timestamp.as_deref());
    Some(e)
}

/// A main-chain `system` `local_command` record: a slash command's output.
pub fn is_local_command(record: &Record) -> bool {
    matches!(record, Record::System(s) if s.subtype.as_deref() == Some("local_command") && !s.is_sidechain)
}

/// The uuid of a main-chain `system` `compact_boundary` record: a compaction began there.
pub fn compact_boundary(record: &Record) -> Option<Uuid> {
    match record {
        Record::System(s)
            if s.subtype.as_deref() == Some("compact_boundary") && !s.is_sidechain =>
        {
            s.uuid
        }
        _ => None,
    }
}

/// The summary record a compaction writes after its `compact_boundary` (`isCompactSummary`),
/// of the main chain; the next one after the boundary, though not always its child (2.1.312
/// puts attachments between them).
pub fn is_compact_summary(record: &Record) -> bool {
    matches!(record, Record::User(m) if m.is_compact_summary && !m.is_sidechain)
}

/// The compaction of summary record `summary`: `system context_compacted` with the summary's
/// text, "Context compacted" when it has none, the id derived from the uuid of the
/// `compact_boundary` before it as the adapter derives it, from the summary's own without
/// one.
pub fn compaction(summary: &Message, boundary: Option<Uuid>) -> Event {
    let body = summary
        .blocks()
        .iter()
        .filter(|b| b["type"] == "text")
        .filter_map(|b| b["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n");
    let t = if body.trim().is_empty() {
        CONTEXT_COMPACTED_TEXT.into()
    } else {
        text(&body)
    };
    system_at(
        boundary.unwrap_or(summary.uuid),
        ts(summary),
        0,
        CONTEXT_COMPACTED,
        t,
    )
}

/// A slash command's output of a `system` `local_command` record.
fn local_command(s: &hqc_claude_jsonl::System) -> Vec<Event> {
    let (Some(uuid), Some(t)) = (s.uuid, s.content.as_str()) else {
        return vec![];
    };
    if s.subtype.as_deref() != Some("local_command") || s.is_sidechain || s.is_meta {
        return vec![];
    }
    command_output(t)
        .map(|o| system_at(uuid, parse_ts(s.timestamp.as_deref()), 0, COMMAND_OUTPUT, o))
        .into_iter()
        .collect()
}

/// Text a slash command printed: it starts with `<local-command-stdout>` or
/// `<local-command-stderr>`.
fn is_command_output(t: &str) -> bool {
    t.starts_with("<local-command-stdout>") || t.starts_with("<local-command-stderr>")
}

/// What `<local-command-stdout>` and `<local-command-stderr>` of `t` hold, one after the
/// other, at most [`PREVIEW_LIMIT`] bytes; `None` when both are empty.
fn command_output(t: &str) -> Option<String> {
    let out: Vec<&str> = ["local-command-stdout", "local-command-stderr"]
        .iter()
        .filter_map(|name| tag(t, name))
        .collect();
    (!out.is_empty()).then(|| preview(&out.join("\n"), PREVIEW_LIMIT))
}

/// `/x a` of a slash command record, which the CLI writes as
/// `<command-name>/x</command-name> <command-message>…</command-message>
/// <command-args>a</command-args>` (a skill's, up to 2.1.309 at least, with
/// `<command-message>…` first); `None` for other text.
fn command(t: &str) -> Option<String> {
    let t = t.trim();
    if !t.starts_with("<command-name>") && !t.starts_with("<command-message>") {
        return None;
    }
    let tag = |name: &str| {
        let (open, close) = (format!("<{name}>"), format!("</{name}>"));
        let rest = &t[t.find(&open)? + open.len()..];
        Some(rest[..rest.find(&close)?].trim())
    };
    let name = tag("command-name")?;
    Some(match tag("command-args").filter(|a| !a.is_empty()) {
        Some(args) => format!("{name} {args}"),
        None => name.to_string(),
    })
}

/// The events of a subagent's transcript (`subagents/agent-<task_id>.jsonl`, SPEC §8.1) for
/// `session.subagent_history`, oldest first: the subagent's text, thinking and calls of its
/// `assistant` records and the results of its calls of its `user` records (all of them
/// `isSidechain`), as above. Its task, the text of its first `user` record, gives none, nor does
/// any other text given to it or injected by the CLI. The newest of them, at most
/// [`MAX_SUBAGENT_HISTORY`] that take at most [`MAX_SUBAGENT_HISTORY_BYTES`] as JSON together (an
/// event over that alone is left out), and whether any was left out. With `before`, the
/// newest of the events before that event; one that is not among the events gives none, left
/// out.
pub fn subagent_events(transcript: &str, before: Option<Uuid>) -> (Vec<Event>, bool) {
    let mut out = Vec::new();
    for line in transcript.lines() {
        match hqc_claude_jsonl::parse_line(line) {
            Ok(Record::User(m)) => out.extend(
                user(&m)
                    .into_iter()
                    .filter(|e| matches!(e.kind, EventKind::ToolResult { .. })),
            ),
            Ok(Record::Assistant(m)) => out.extend(assistant(&m, None)),
            _ => {}
        }
    }
    if let Some(b) = before {
        match out.iter().rposition(|e| e.event_id == b) {
            Some(i) => out.truncate(i),
            None => return (vec![], true),
        }
    }
    // Newest first, while they fit: the reply must stay under the hub's 1 MiB per message.
    let (mut kept, mut bytes, mut truncated) = (Vec::new(), 0, false);
    for e in out.into_iter().rev() {
        if kept.len() == MAX_SUBAGENT_HISTORY {
            truncated = true;
            break;
        }
        let n = serde_json::to_vec(&e).map_or(usize::MAX, |v| v.len());
        if n > MAX_SUBAGENT_HISTORY_BYTES {
            truncated = true;
            continue;
        }
        if bytes + n > MAX_SUBAGENT_HISTORY_BYTES {
            truncated = true;
            break;
        }
        bytes += n;
        kept.push(e);
    }
    kept.reverse();
    (kept, truncated)
}

/// The `user.message` among `events`: a prompt typed by a person, the `in_reply_to` of the
/// answers that follow.
pub fn prompt_id(events: &[Event]) -> Option<Uuid> {
    events
        .iter()
        .find(|e| matches!(e.kind, EventKind::UserMessage { .. }))
        .map(|e| e.event_id)
}

pub(crate) fn ts(m: &Message) -> DateTime<Utc> {
    parse_ts(m.timestamp.as_deref())
}

/// A record's `timestamp`; now when it has none or a bad one.
fn parse_ts(t: Option<&str>) -> DateTime<Utc> {
    t.and_then(|t| DateTime::parse_from_rfc3339(t).ok())
        .map(|t| t.with_timezone(&Utc))
        .unwrap_or_else(Utc::now)
}

fn event(m: &Message, index: usize, author: Author, kind: EventKind) -> Event {
    event_at(m.uuid, ts(m), index, author, kind)
}

/// The event of content block `index` of record `uuid`, written at `ts`.
fn event_at(uuid: Uuid, ts: DateTime<Utc>, index: usize, author: Author, kind: EventKind) -> Event {
    let user = matches!(kind, EventKind::UserMessage { .. });
    Event {
        session_id: Uuid::nil(),
        event_id: Event::id_from_claude_block(&uuid, index),
        seq: None,
        ts,
        author,
        kind,
        chain: None,
        client_op_id: None,
        delivery: user.then_some(Delivery::Delivered),
        delivered_at: user.then_some(ts),
        reply_delivered_at: None,
    }
}

fn agent() -> Author {
    Author::Agent { id: Uuid::nil() }
}

/// `system` `code` with `text` at `ts`, the id of content block `index` of record `uuid`.
fn system_at(uuid: Uuid, ts: DateTime<Utc>, index: usize, code: &str, text: String) -> Event {
    event_at(
        uuid,
        ts,
        index,
        Author::System,
        EventKind::System {
            level: None,
            text,
            code: code.into(),
            call_id: None,
            status: None,
            task_id: None,
            from_session_id: None,
            usage: None,
            workflow: None,
            fork: None,
            compaction: None,
            model: None,
            goal: None,
            shared_secret: None,
            mcp_servers: None,
        },
    )
}

/// The text of `<tag>…</tag>` in a notification, trimmed; `None` when absent or empty.
fn tag<'a>(s: &'a str, name: &str) -> Option<&'a str> {
    let (open, close) = (format!("<{name}>"), format!("</{name}>"));
    let rest = &s[s.find(&open)? + open.len()..];
    Some(rest[..rest.find(&close)?].trim()).filter(|t| !t.is_empty())
}

/// The text of a notification before its `<summary>`, where the CLI puts the task's tags.
fn head(body: &str) -> &str {
    &body[..body.find("<summary>").unwrap_or(body.len())]
}

/// `system task_notification` of a notification's content `blocks`, of record `uuid` written
/// at `ts`, with the id of its first text block: the text is its `<summary>`, else "Background
/// task"; `call_id`, `status` and `task_id` are `<tool-use-id>`, `<status>` and `<task-id>` of
/// the text before `<summary>`. A Monitor's event has no `<tool-use-id>` nor `<status>`, and
/// its `<event>`, after the summary, holds the watched command's output, any tag included.
fn notification(uuid: Uuid, ts: DateTime<Utc>, blocks: &[serde_json::Value]) -> Event {
    let (i, body) = blocks
        .iter()
        .enumerate()
        .filter(|(_, b)| b["type"] == "text")
        .find_map(|(i, b)| Some((i, b["text"].as_str()?)))
        .unwrap_or((0, ""));
    let head = head(body);
    let field = |name: &str| tag(head, name).map(str::to_owned);
    event_at(
        uuid,
        ts,
        i,
        Author::System,
        EventKind::System {
            level: None,
            text: text(tag(body, "summary").unwrap_or("Background task")),
            code: TASK_NOTIFICATION.into(),
            call_id: field("tool-use-id"),
            status: field("status"),
            task_id: field("task-id"),
            from_session_id: None,
            usage: None,
            workflow: None,
            fork: None,
            compaction: None,
            model: None,
            goal: None,
            shared_secret: None,
            mcp_servers: None,
        },
    )
}

fn user(m: &Message) -> Vec<Event> {
    if m.origin_kind() == Some(TASK_NOTIFICATION_ORIGIN) {
        return vec![notification(m.uuid, ts(m), &m.blocks())];
    }
    let mut out = Vec::new();
    let blocks = m.blocks();
    // The record's `toolUseResult` is its `tool_result`'s only when it has one.
    let single = blocks.iter().filter(|b| b["type"] == "tool_result").count() == 1;
    for (i, b) in blocks.iter().enumerate() {
        match b["type"].as_str() {
            Some("text") => {
                let t = b["text"].as_str().unwrap_or("");
                let line = t.trim();
                if line.is_empty() {
                    continue;
                }
                // The CLI's own lines are no message a person typed.
                if INTERRUPTED.contains(&line) {
                    out.push(system_at(
                        m.uuid,
                        ts(m),
                        i,
                        TURN_INTERRUPTED,
                        TURN_INTERRUPTED_TEXT.into(),
                    ));
                    continue;
                }
                if is_command_output(line) {
                    out.extend(
                        command_output(line)
                            .map(|o| system_at(m.uuid, ts(m), i, COMMAND_OUTPUT, o)),
                    );
                    continue;
                }
                let typed = command(line);
                out.push(event(
                    m,
                    i,
                    Author::User { id: Uuid::nil() },
                    user_message(typed.as_deref().unwrap_or(t)),
                ));
            }
            Some("tool_result") => {
                let t = result_text(&b["content"]);
                let error = b["is_error"] == true;
                let call_id = b["tool_use_id"].as_str().unwrap_or("");
                out.push(event(
                    m,
                    i,
                    agent(),
                    EventKind::ToolResult {
                        call_id: call_id.into(),
                        result_preview: preview(&t, PREVIEW_LIMIT),
                        error,
                        error_text: error.then(|| preview(&t, ERROR_TEXT_LIMIT)),
                        duration_ms: None,
                        artifact_id: None,
                        artifact_ids: vec![],
                        patch: m
                            .tool_use_result
                            .as_ref()
                            .filter(|_| single && !error)
                            .and_then(patch),
                    },
                ));
                out.extend(answered(m, i, call_id));
            }
            _ => {}
        }
    }
    out
}

fn user_message(t: &str) -> EventKind {
    EventKind::UserMessage {
        human: false,
        reaction: None,
        after_turn: false,
        joined_after: None,
        text: text(t),
        artifact_ids: vec![],
        schedule_id: None,
        trigger_id: None,
        during_text: false,
        joined: false,
        quiet: false,
    }
}

/// A message typed while a turn ran: one `user.message` per non-empty text block, as for a
/// prompt.
fn queued(a: &Attachment) -> Vec<Event> {
    let (Some(uuid), Some(blocks)) = (a.uuid, a.queued_prompt()) else {
        return vec![];
    };
    let ts = parse_ts(a.timestamp.as_deref());
    blocks
        .iter()
        .enumerate()
        .filter(|(_, b)| b["type"] == "text")
        .filter_map(|(i, b)| Some((i, b["text"].as_str()?)))
        .filter(|(_, t)| !t.trim().is_empty())
        .map(|(i, t)| {
            event_at(
                uuid,
                ts,
                i,
                Author::User { id: Uuid::nil() },
                user_message(t),
            )
        })
        .collect()
}

/// The question card of an answered `AskUserQuestion`, from block `index` of its
/// `tool_result` record: `toolUseResult` holds the questions and the answers keyed by
/// question text. A multi-select answer is the labels joined with ", ", typed text included
/// ([`split_labels`]). Request and response come from the one record, so the card is never
/// open.
fn answered(m: &Message, index: usize, request_id: &str) -> Vec<Event> {
    let Some(r) = &m.tool_use_result else {
        return vec![];
    };
    let (Some((questions, texts)), Some(given)) = (parse_questions(r), r["answers"].as_object())
    else {
        return vec![];
    };
    let mut answers = BTreeMap::new();
    for (q, raw) in questions.iter().zip(&texts) {
        let Some(a) = given.get(raw).and_then(|a| a.as_str()) else {
            continue;
        };
        let a = text(a);
        let answer = if q.multi == Some(true) {
            ClarifyAnswer::Many(split_labels(&a, q.options.as_deref().unwrap_or_default()))
        } else {
            ClarifyAnswer::One(a)
        };
        answers.insert(q.id.clone(), answer);
    }
    let part = |name: &str, author: Author, kind: EventKind| Event {
        event_id: Event::id_from_claude_part(&m.uuid, index, name),
        ..event(m, index, author, kind)
    };
    vec![
        part(
            "clarify.request",
            agent(),
            EventKind::ClarifyRequest {
                request_id: request_id.into(),
                questions,
                server: None,
                message: None,
                url: None,
                subagent: None,
            },
        ),
        part(
            "clarify.response",
            Author::User { id: Uuid::nil() },
            EventKind::ClarifyResponse {
                request_id: request_id.into(),
                answers,
                action: None,
            },
        ),
    ]
}

/// A multi-select answer back into its parts: labels may hold ", " themselves, so at each
/// point the longest label followed by the end or ", " is taken; where none fits, the rest is
/// one part, the text typed as Other (the client shows parts that are not options there).
fn split_labels(answer: &str, labels: &[String]) -> Vec<String> {
    // The split is quadratic in the answer's length; real answers are short (at most 332
    // characters and 4 options in 2147 answered cards), so a longer one stays whole.
    if answer.len() > 4096 || labels.len() > 32 {
        return vec![answer.to_string()];
    }
    let mut longest_first: Vec<&String> = labels.iter().collect();
    longest_first.sort_by_key(|l| std::cmp::Reverse(l.len()));
    let mut parts = Vec::new();
    let mut rest = answer;
    while !rest.is_empty() {
        let label = longest_first.iter().find(|l| {
            rest.strip_prefix(l.as_str())
                .is_some_and(|after| after.is_empty() || after.starts_with(", "))
        });
        let Some(label) = label else {
            parts.push(rest.to_string());
            break;
        };
        parts.push(label.to_string());
        rest = &rest[label.len()..];
        rest = rest.strip_prefix(", ").unwrap_or(rest);
    }
    parts
}

fn assistant(m: &Message, in_reply_to: Option<Uuid>) -> Vec<Event> {
    let end_turn = m.stop_reason() == Some("end_turn");
    let synthetic = m.model() == Some(SYNTHETIC_MODEL);
    let refusal = synthetic && m.stop_reason() == Some(REFUSAL);
    let mut out = Vec::new();
    for (i, b) in m.blocks().iter().enumerate() {
        let kind = match (prose(b), b["type"].as_str()) {
            (Some(t), _) => {
                if t.is_empty() || t == NO_CONTENT {
                    continue;
                }
                // The CLI's placeholder for a turn that ended without a reply (its process died
                // in it, or it was interrupted), written when it resumes the session; it draws
                // nothing for it (2.1.312). The same text as an API error (its fallback for a
                // rate limit) is a reply.
                if synthetic && !m.is_api_error_message && t == NO_RESPONSE_REQUESTED {
                    continue;
                }
                EventKind::AgentMessage {
                    text: text(t),
                    r#final: end_turn,
                    in_reply_to,
                    runtime: synthetic,
                    interrupted: false,
                    refusal,
                    approval_turn: false,
                }
            }
            (None, Some("tool_use")) => EventKind::ToolCall {
                call_id: b["id"].as_str().unwrap_or("").into(),
                tool: b["name"].as_str().unwrap_or("").into(),
                args_preview: args_preview(b["name"].as_str().unwrap_or(""), &b["input"]),
            },
            (None, Some("thinking")) => {
                let t = b["thinking"].as_str().unwrap_or("");
                if t.is_empty() {
                    continue;
                }
                EventKind::AgentThinking {
                    text: text(t),
                    duration_ms: m.thinking_duration_ms,
                }
            }
            _ => continue,
        };
        out.push(event(m, i, agent(), kind));
    }
    out
}

/// What a person typed to get prompt record `record`, to match it with the adapter's inputs
/// ([`crate::mirror::OwnRecords::claim`]): the text of its first text block, and for a slash
/// command, which 2.1.308 writes as `<command-name>/compact</command-name>
/// <command-message>…</command-message> <command-args>…</command-args>`, the command and its
/// arguments; for a message typed while a turn ran, its first text block too. `None` for other
/// records.
pub fn typed_text(record: &Record) -> Option<String> {
    let blocks = match record {
        Record::User(m) if m.is_main() => m.blocks(),
        Record::Attachment(a) => a.queued_prompt()?,
        _ => return None,
    };
    let t = blocks
        .iter()
        .filter(|b| b["type"] == "text")
        .find_map(|b| b["text"].as_str())?
        .trim();
    Some(command(t).unwrap_or_else(|| t.to_string()))
}

/// `uuid` of a record that counts for the foreign-writer check (SPEC §9.3): a main-chain
/// `user`/`assistant` record, a message typed while a turn ran or a `system` record that maps
/// to at least one event, and a compaction's summary record. A signature-only thinking
/// record, which stream-json may not repeat, is not evidence of another writer.
pub fn counted_uuid(record: &Record) -> Option<Uuid> {
    match record {
        Record::User(m) if is_compact_summary(record) => Some(m.uuid),
        Record::User(m) | Record::Assistant(m)
            if m.is_main() && !record_events(record, None).is_empty() =>
        {
            Some(m.uuid)
        }
        Record::Attachment(a) if !record_events(record, None).is_empty() => a.uuid,
        Record::System(s) if !record_events(record, None).is_empty() => s.uuid,
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hqc_claude_jsonl::parse_str;

    const VSCODE: &str =
        include_str!("../../../hqc-claude-jsonl/fixtures/vscode-takeover-2.1.308.jsonl");

    fn label(e: &Event) -> String {
        match &e.kind {
            EventKind::UserMessage { text, .. } => format!("user:{text}"),
            EventKind::AgentMessage { text, r#final, .. } => format!("agent:{text}:{final}"),
            EventKind::ToolCall { tool, .. } => format!("call:{tool}"),
            EventKind::ToolResult { error, .. } => format!("result:{error}"),
            EventKind::AgentThinking { .. } => "thinking".into(),
            other => format!("{other:?}"),
        }
    }

    /// The transcript's `toolUseResult` gives the result its patch, also in a subagent's
    /// history; not when it is of a failed call.
    #[test]
    fn a_change_has_its_patch() {
        let line = |error: bool| {
            let block = serde_json::json!({"type": "tool_result", "content": "done",
                "is_error": error, "tool_use_id": "toolu_01"});
            serde_json::json!({"type": "user", "uuid": Uuid::new_v4(), "isSidechain": true,
                "timestamp": "2026-11-08T23:55:39.726Z",
                "message": {"role": "user", "content": [block]},
                "toolUseResult": {"originalFile": "a\nb", "structuredPatch":
                    [{"oldStart": 1, "newStart": 1, "lines": [" a", "-b", "+c"]}]}})
            .to_string()
        };
        let patches: Vec<_> = subagent_events(&[line(false), line(true)].join("\n"), None)
            .0
            .into_iter()
            .map(|e| match e.kind {
                EventKind::ToolResult { patch, .. } => patch.map(|p| (p.added, p.removed)),
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(patches, [Some((1, 1)), None]);
    }

    /// The whole fixture as the import sends it: both turns, the empty thinking skipped,
    /// answers pointing at their prompts, ids as the adapter derives them.
    #[test]
    fn fixture_maps_to_the_history() {
        let (records, bad) = parse_str(VSCODE);
        assert_eq!(bad, 0);
        let mut prompt = None;
        let mut all = Vec::new();
        for r in &records {
            let evs = record_events(r, prompt);
            prompt = prompt_id(&evs).or(prompt);
            all.extend(evs);
        }
        let labels: Vec<String> = all.iter().map(label).collect();
        assert_eq!(
            labels,
            [
                "user:Run the shell command: echo hqc-vscode. Then reply with exactly: VSCODE-DONE",
                "call:Bash",
                "result:false",
                "agent:VSCODE-DONE:true",
                "user:Reply with exactly: HQC-TURN",
                "agent:HQC-TURN:true",
            ]
        );
        let EventKind::AgentMessage { in_reply_to, .. } = &all[3].kind else {
            unreachable!()
        };
        assert_eq!(*in_reply_to, Some(all[0].event_id));
        assert_eq!(all[0].delivery, Some(Delivery::Delivered));
        assert_eq!(all[0].ts.to_rfc3339(), "2026-10-23T00:10:15.931+00:00");
        // The adapter's id for the same block.
        let Record::Assistant(m) = records
            .iter()
            .find(|r| matches!(r, Record::Assistant(m) if m.stop_reason() == Some("tool_use")))
            .unwrap()
        else {
            unreachable!()
        };
        assert_eq!(
            all[1].event_id,
            crate::adapter::claude_code::engine::record_event_id(&m.uuid, 0)
        );
    }

    /// T25, fixture `resume-compact`: prompts stand for their text, the `/compact` command
    /// record for `/compact`; answers and tool results for nothing.
    #[test]
    fn typed_text_of_prompts_and_commands() {
        let (records, _) = parse_str(include_str!(
            "../../../hqc-claude-jsonl/fixtures/resume-compact-2.1.308.jsonl"
        ));
        let typed: Vec<String> = records.iter().filter_map(typed_text).collect();
        assert_eq!(
            typed,
            [
                "Reply with exactly: ONE",
                "Reply with exactly: TWO",
                "/compact",
                "<local-command-stdout>Compacted </local-command-stdout>"
            ]
        );
        let line = r#"{"type":"user","uuid":"5fb160d6-592d-4780-a2b6-ebdcb33e8070","message":{"role":"user","content":"<command-name>/model</command-name>\n<command-message>model</command-message>\n<command-args>haiku</command-args>"}}"#;
        let rec = hqc_claude_jsonl::parse_line(line).unwrap();
        assert_eq!(typed_text(&rec).as_deref(), Some("/model haiku"));
    }

    /// A background task's notification is `system task_notification` with its summary (else
    /// "Background task"), its `<tool-use-id>`, `<status>` and `<task-id>` as `call_id`,
    /// `status` and `task_id`, not a prompt; the CLI's own reply (`<synthetic>`, the record of a live run
    /// on 2.1.312 with a model the API does not know) is `agent.message` with `runtime: true`
    /// and the adapter's id for the block.
    #[test]
    fn notifications_and_runtime_replies() {
        let rec = hqc_claude_jsonl::parse_line(crate::mirror::tests::NOTIFICATION).unwrap();
        assert!(is_task_notification(&rec));
        let evs = record_events(&rec, None);
        assert_eq!(
            evs.iter().map(|e| e.kind.clone()).collect::<Vec<_>>(),
            [EventKind::System {
                level: None,
                text: "Background command \"Run background sleep and echo marker\" completed \
                       (exit code 0)"
                    .into(),
                code: "task_notification".into(),
                call_id: Some("toolu_01DNPTCZTgycgC11D8VMjfaD".into()),
                status: Some("completed".into()),
                task_id: Some("b1b20u6dl".into()),
                from_session_id: None,
                usage: None,
                workflow: None,
                fork: None,
                compaction: None,
                model: None,
                goal: None,
                shared_secret: None,
                mcp_servers: None,
            }]
        );
        assert_eq!((&evs[0].author, evs[0].delivery), (&Author::System, None));
        assert_eq!(prompt_id(&evs), None, "not a prompt");
        let bare = crate::mirror::tests::NOTIFICATION.replace(
            r#"<summary>Background command \"Run background sleep and echo marker\" completed (exit code 0)</summary>\n"#,
            "",
        );
        let evs = record_events(&hqc_claude_jsonl::parse_line(&bare).unwrap(), None);
        assert!(
            matches!(&evs[..], [Event { kind: EventKind::System { text, .. }, .. }] if text == "Background task"),
            "{evs:?}"
        );
        let typed = crate::mirror::tests::NOTIFICATION.replace(r#""origin":{"kind":"task-notification","producer":"session-task","runId":"0mw2x8jvm-af387e8f"},"#, "");
        let rec = hqc_claude_jsonl::parse_line(&typed).unwrap();
        assert!(!is_task_notification(&rec));
        assert!(prompt_id(&record_events(&rec, None)).is_some());

        let line = r#"{"parentUuid":"ce9e21ed-6734-479d-b65e-8794ac737a0b","isSidechain":false,"type":"assistant","uuid":"c294c442-b0d3-4724-94a4-17d06e405b0a","timestamp":"2026-11-05T02:26:14.254Z","message":{"id":"75495e5d-148c-41a6-8b21-25d0efd759a8","container":null,"model":"<synthetic>","role":"assistant","stop_reason":"stop_sequence","stop_sequence":"","type":"message","content":[{"type":"text","text":"There's an issue with the selected model (claude-bogus-model-9-9). It may not exist or you may not have access to it."}]},"error":"model_not_found","isApiErrorMessage":true,"apiErrorStatus":404,"cwd":"/tmp/hqc-fixture/bg","sessionId":"382723fd-060a-4dad-a3a6-e43899c86dac"}"#;
        let rec = hqc_claude_jsonl::parse_line(line).unwrap();
        let prompt = Uuid::now_v7();
        let evs = record_events(&rec, Some(prompt));
        assert_eq!(
            evs.iter().map(|e| e.kind.clone()).collect::<Vec<_>>(),
            [EventKind::AgentMessage {
                text: "There's an issue with the selected model (claude-bogus-model-9-9). It \
                       may not exist or you may not have access to it."
                    .into(),
                r#final: false,
                in_reply_to: Some(prompt),
                runtime: true,
                interrupted: false,
                refusal: false,
                approval_turn: false,
            }]
        );
        assert_eq!(evs[0].author, agent());
        assert_eq!(
            evs[0].event_id,
            crate::adapter::claude_code::engine::record_event_id(
                &"c294c442-b0d3-4724-94a4-17d06e405b0a".parse().unwrap(),
                0
            )
        );
        // The CLI's "(no content)" for a reply without text is no message (SPEC §9.1, 0.180).
        let empty = line.replace(
            "There's an issue with the selected model (claude-bogus-model-9-9). It may not exist or you may not have access to it.",
            "(no content)",
        );
        let rec = hqc_claude_jsonl::parse_line(&empty).unwrap();
        assert!(record_events(&rec, Some(prompt)).is_empty());
    }

    /// The CLI's own reply to a model refusal (`<synthetic>`, `stop_reason` `refusal` with its
    /// `stop_details`, as 2.1.312 writes it; the text shortened) is `agent.message` with
    /// `runtime` and `refusal`; the reply to an unknown model above is no refusal.
    #[test]
    fn a_runtime_reply_to_a_refusal() {
        let line = r#"{"parentUuid":"ce9e21ed-6734-479d-b65e-8794ac737a0b","isSidechain":false,"type":"assistant","uuid":"5d1f0c4e-8a2b-4f6e-9c3d-7b1a2e4f6a80","timestamp":"2026-11-15T09:12:40.118Z","message":{"id":"0b6f3d2a-4c1e-4f8a-9e7d-2a5c8b1f3e60","container":null,"model":"<synthetic>","role":"assistant","stop_reason":"refusal","stop_details":{"type":"refusal","category":"cyber"},"stop_sequence":"","type":"message","content":[{"type":"text","text":"API Error: Opus 5.5's safeguards flagged this session. Claude Code can't respond to your last message with Opus 5.5. Try rephrasing the request in a new session or change your model."}]},"error":"invalid_request","isApiErrorMessage":true,"cwd":"/tmp/hqc-fixture/bg","sessionId":"382723fd-060a-4dad-a3a6-e43899c86dac"}"#;
        let rec = hqc_claude_jsonl::parse_line(line).unwrap();
        let prompt = Uuid::now_v7();
        let evs = record_events(&rec, Some(prompt));
        assert_eq!(
            evs.iter().map(|e| e.kind.clone()).collect::<Vec<_>>(),
            [EventKind::AgentMessage {
                text: "API Error: Opus 5.5's safeguards flagged this session. Claude Code can't \
                       respond to your last message with Opus 5.5. Try rephrasing the request \
                       in a new session or change your model."
                    .into(),
                r#final: false,
                in_reply_to: Some(prompt),
                runtime: true,
                interrupted: false,
                refusal: true,
                approval_turn: false,
            }]
        );
    }

    /// The placeholder the CLI writes on a resume for a turn that ended without a reply, here
    /// one its process died in (as 2.1.312 wrote it, `usage` left out), gives no event; the
    /// same text as an API error (the CLI's fallback for a rate limit it has no message for) is
    /// the runtime's reply as before, and the same text from the model is the model's reply.
    #[test]
    fn no_event_for_the_placeholder_of_a_lost_turn() {
        let line = r#"{"parentUuid":"494211ff-e578-4ed6-bb4d-680bf8839a23","isSidechain":false,"type":"assistant","uuid":"a68165ca-6dc2-4024-8035-b3fbe88ac90b","timestamp":"2026-11-18T14:12:06.366Z","message":{"diagnostics":null,"id":"7744a738-9837-48b6-90c3-82f9dc476aee","container":null,"model":"<synthetic>","role":"assistant","stop_details":null,"stop_reason":"stop_sequence","stop_sequence":"","type":"message","content":[{"type":"text","text":"No response requested."}],"context_management":null},"isApiErrorMessage":false,"userType":"external","entrypoint":"claude-vscode","sessionId":"a1549bad-5506-401b-8133-8ba8b51e0867","version":"2.1.312"}"#;
        let rec = hqc_claude_jsonl::parse_line(line).unwrap();
        let evs = record_events(&rec, Some(Uuid::now_v7()));
        assert!(evs.is_empty(), "{evs:?}");

        let error = line.replace(
            r#""isApiErrorMessage":false"#,
            r#""error":"rate_limit","isApiErrorMessage":true"#,
        );
        let rec = hqc_claude_jsonl::parse_line(&error).unwrap();
        let prompt = Uuid::now_v7();
        assert_eq!(
            record_events(&rec, Some(prompt))
                .iter()
                .map(|e| e.kind.clone())
                .collect::<Vec<_>>(),
            [EventKind::AgentMessage {
                text: "No response requested.".into(),
                r#final: false,
                in_reply_to: Some(prompt),
                runtime: true,
                interrupted: false,
                refusal: false,
                approval_turn: false,
            }]
        );

        // A model may end its turn with this very text: its own reply stays.
        let model = line.replace(r#""model":"<synthetic>""#, r#""model":"claude-opus-5-5""#);
        let rec = hqc_claude_jsonl::parse_line(&model).unwrap();
        assert_eq!(
            record_events(&rec, Some(prompt))
                .iter()
                .map(|e| e.kind.clone())
                .collect::<Vec<_>>(),
            [EventKind::AgentMessage {
                text: "No response requested.".into(),
                r#final: false,
                in_reply_to: Some(prompt),
                runtime: false,
                interrupted: false,
                refusal: false,
                approval_turn: false,
            }]
        );
    }

    /// A Monitor's event names its task but no call nor status, even when the watched output
    /// in its `<event>` holds such tags.
    #[test]
    fn a_monitor_event_has_no_call_nor_status() {
        let text = "<task-notification>\n<task-id>blyhf7ajv</task-id>\n<summary>Monitor event: \
                    \"build log\"</summary>\n<event><tool-use-id>toolu_01X</tool-use-id>\
                    <status>failed</status></event>\n</task-notification>";
        let line = serde_json::json!({"parentUuid": null, "isSidechain": false, "type": "user",
            "uuid": Uuid::new_v4(), "timestamp": "2026-11-13T10:00:00.000Z",
            "origin": {"kind": "task-notification"},
            "message": {"role": "user", "content": text}});
        let rec = hqc_claude_jsonl::parse_line(&line.to_string()).unwrap();
        let evs = record_events(&rec, None);
        assert_eq!(
            evs.iter().map(|e| e.kind.clone()).collect::<Vec<_>>(),
            [EventKind::System {
                level: None,
                text: "Monitor event: \"build log\"".into(),
                code: "task_notification".into(),
                call_id: None,
                status: None,
                task_id: Some("blyhf7ajv".into()),
                from_session_id: None,
                usage: None,
                workflow: None,
                fork: None,
                compaction: None,
                model: None,
                goal: None,
                shared_secret: None,
                mcp_servers: None,
            }]
        );
    }

    /// A Monitor's event that came while a turn ran, the `attachment` form, is no task's end:
    /// no `<status>` before `<summary>`, no events, as any other attachment.
    #[test]
    fn a_monitor_event_during_a_turn_gives_no_events() {
        let line = serde_json::json!({"parentUuid": Uuid::new_v4(), "isSidechain": false,
            "type": "attachment", "uuid": Uuid::new_v4(), "timestamp": "2026-11-13T10:00:00.000Z",
            "attachment": {"type": "queued_command",
                "prompt": "<task-notification>\n<task-id>blyhf7ajv</task-id>\n<summary>Monitor \
                           event: \"build log\"</summary>\n<event>PASSED</event>\n\
                           </task-notification>",
                "commandMode": "task-notification", "origin": {"kind": "task-notification"}},
            "version": "2.1.319"});
        let rec = hqc_claude_jsonl::parse_line(&line.to_string()).unwrap();
        assert!(!is_task_notification(&rec));
        assert!(record_events(&rec, None).is_empty(), "{rec:?}");
        assert_eq!((typed_text(&rec), counted_uuid(&rec)), (None, None));
    }

    /// An `Agent` call's prompt goes last in its preview: a long one does not push its
    /// `subagent_type` and `run_in_background` out (SPEC §8.1).
    #[test]
    fn an_agent_calls_prompt_goes_last_in_its_preview() {
        let line = serde_json::json!({"parentUuid": null, "isSidechain": false,
            "type": "assistant", "uuid": Uuid::new_v4(), "timestamp": "2026-11-13T10:00:00.000Z",
            "message": {"role": "assistant", "content": [{"type": "tool_use", "id": "toolu_01A",
                "name": "Agent", "input": {"description": "Fix the nets",
                    "prompt": "x".repeat(70_000), "subagent_type": "general-purpose",
                    "run_in_background": true}}]}});
        let rec = hqc_claude_jsonl::parse_line(&line.to_string()).unwrap();
        let evs = record_events(&rec, None);
        let [Event {
            kind: EventKind::ToolCall { args_preview, .. },
            ..
        }] = &evs[..]
        else {
            panic!("{evs:?}")
        };
        assert_eq!(
            args_preview.len(),
            crate::adapter::claude_code::engine::AGENT_PREVIEW_LIMIT
        );
        assert!(
            args_preview.starts_with(
                "{\"run_in_background\":true,\"description\":\"Fix the nets\",\
                 \"subagent_type\":\"general-purpose\",\"prompt\":\"xxx"
            ),
            "{args_preview}"
        );
    }

    /// A subagent's transcript in 2.1.312 shapes (every record `isSidechain`, each content block
    /// a record of its own, the CLI's request records between them) as `session.subagent_history`
    /// gives it: its thinking, its calls, their results and its text, with the ids of the
    /// blocks; not its task, nor what the CLI injected, nor a text given to it later. The last
    /// 200, `truncated` when there were more.
    #[test]
    fn a_subagents_transcript_is_its_history() {
        let line = |uuid: Uuid, kind: &str, message: serde_json::Value, meta: bool| {
            serde_json::json!({"parentUuid": Uuid::new_v4(), "isSidechain": true, "isMeta": meta,
                "agentId": "a52af2b436ded4cea", "type": kind, "uuid": uuid,
                "timestamp": "2026-11-13T10:00:00.000Z", "message": message})
            .to_string()
        };
        let call = |i: usize| {
            line(
                Uuid::new_v4(),
                "assistant",
                serde_json::json!({"role": "assistant", "content": [{"type": "tool_use",
                    "id": format!("toolu_{i}"), "name": "Bash", "input": {"command": "cargo test"}}]}),
                false,
            )
        };
        let prompt = line(
            Uuid::new_v4(),
            "user",
            serde_json::json!({"role": "user", "content": "Fix the power nets of the import"}),
            false,
        );
        let ids = [
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
        ];
        let transcript = [
            prompt.clone(),
            serde_json::json!({"type": "api-request", "agentId": "a52af2b436ded4cea"}).to_string(),
            line(
                ids[0],
                "assistant",
                serde_json::json!({"role": "assistant", "content": [{"type": "thinking",
                    "thinking": "The nets come from the netlist.", "signature": "s"}]}),
                false,
            ),
            line(
                ids[1],
                "assistant",
                serde_json::json!({"role": "assistant", "content": [{"type": "tool_use",
                    "id": "toolu_02", "name": "Bash", "input": {"command": "cargo test"}}]}),
                false,
            ),
            line(
                ids[2],
                "user",
                serde_json::json!({"role": "user", "content": [{"type": "tool_result",
                    "tool_use_id": "toolu_02", "content": "test result: ok"}]}),
                false,
            ),
            line(
                Uuid::new_v4(),
                "user",
                serde_json::json!({"role": "user",
                    "content": "<task-notification>\n<task-id>b1</task-id>\n</task-notification>"}),
                true,
            ),
            line(
                Uuid::new_v4(),
                "user",
                serde_json::json!({"role": "user", "content": "Check the ground net too"}),
                false,
            ),
            line(
                ids[3],
                "assistant",
                serde_json::json!({"role": "assistant", "stop_reason": "end_turn",
                    "content": [{"type": "text", "text": "Fixed."}]}),
                false,
            ),
        ]
        .join("\n");
        let (evs, truncated) = subagent_events(&transcript, None);
        assert_eq!(
            evs.iter().map(label).collect::<Vec<_>>(),
            ["thinking", "call:Bash", "result:false", "agent:Fixed.:true"]
        );
        assert!(!truncated);
        assert_eq!(
            evs.iter().map(|e| e.event_id).collect::<Vec<_>>(),
            ids.map(|u| Event::id_from_claude_block(&u, 0))
        );
        assert_eq!(subagent_events("", None), (vec![], false));

        let many: Vec<String> = std::iter::once(prompt).chain((0..205).map(call)).collect();
        let (evs, truncated) = subagent_events(&many[..201].join("\n"), None);
        assert_eq!((evs.len(), truncated), (200, false));
        let (evs, truncated) = subagent_events(&many.join("\n"), None);
        assert_eq!((evs.len(), truncated), (200, true));
        let first = |evs: &[Event]| match &evs[0].kind {
            EventKind::ToolCall { call_id, .. } => call_id.clone(),
            other => panic!("{other:?}"),
        };
        assert_eq!(first(&evs), "toolu_5", "the last 200");

        // `before` cuts first, then the newest 200 of what is left: an event that is not
        // among them gives none, left out.
        let id_of = |i: usize| {
            let v: serde_json::Value = serde_json::from_str(&many[1 + i]).unwrap();
            Event::id_from_claude_block(&v["uuid"].as_str().unwrap().parse().unwrap(), 0)
        };
        let all = many.join("\n");
        let (evs, truncated) = subagent_events(&all, Some(id_of(5)));
        assert_eq!((evs.len(), truncated), (5, false));
        assert_eq!(first(&evs), "toolu_0");
        let (evs, truncated) = subagent_events(&all, Some(id_of(203)));
        assert_eq!((evs.len(), truncated), (200, true));
        assert_eq!(first(&evs), "toolu_3", "the 200 before it");
        assert_eq!(subagent_events(&all, Some(Uuid::new_v4())), (vec![], true));
    }

    /// The history keeps its newest events that take at most 512 KiB as JSON together, so the
    /// reply stays under the hub's 1 MiB per message; one over the budget alone is left out, the
    /// ones before it stay.
    #[test]
    fn a_subagents_history_fits_its_budget() {
        let said = |t: String| {
            serde_json::json!({"parentUuid": Uuid::new_v4(), "isSidechain": true,
                "type": "assistant", "uuid": Uuid::new_v4(), "timestamp": "2026-11-13T10:00:00.000Z",
                "message": {"role": "assistant", "content": [{"type": "text", "text": t}]}})
            .to_string()
        };
        // 200 texts of 4 KB: about 850 KB.
        let lines: Vec<String> = (0..200)
            .map(|i| said(format!("{i:03} {}", "x".repeat(4000))))
            .collect();
        let (evs, truncated) = subagent_events(&lines.join("\n"), None);
        let size: usize = evs
            .iter()
            .map(|e| serde_json::to_vec(e).unwrap().len())
            .sum();
        assert!(
            truncated && evs.len() < 200 && size <= MAX_SUBAGENT_HISTORY_BYTES,
            "{} events, {size} bytes, truncated {truncated}",
            evs.len()
        );
        let text = |e: &Event| match &e.kind {
            EventKind::AgentMessage { text, .. } => text[..3].to_owned(),
            other => panic!("{other:?}"),
        };
        assert_eq!(text(evs.last().unwrap()), "199", "the newest");
        assert_eq!(
            text(&evs[0]),
            format!("{:03}", 200 - evs.len()),
            "none between left out"
        );

        let mut huge = lines[..3].to_vec();
        huge.push(said("y".repeat(MAX_SUBAGENT_HISTORY_BYTES)));
        let (evs, truncated) = subagent_events(&huge.join("\n"), None);
        assert_eq!(
            (evs.iter().map(text).collect::<Vec<_>>(), truncated),
            (vec!["000".to_owned(), "001".into(), "002".into()], true)
        );
    }

    /// A message typed while a turn ran and an answered `AskUserQuestion`, in 2.1.318 shapes.
    /// The message is the user's, at the time it was typed, one event per text block with the
    /// block's id; a peer's message stays without events, a task's notification is its `system
    /// task_notification` with the record's id. The answer
    /// is the tool result, then the question card and its answers with ids of their own, a
    /// multi-select answer split by its labels; a declined question is the error result only.
    #[test]
    fn typed_during_a_turn_and_answered_questions() {
        use hqc_proto::event::ClarifyQuestion;
        use serde_json::json;
        let rec = |v: serde_json::Value| hqc_claude_jsonl::parse_line(&v.to_string()).unwrap();
        let queued_command = |a: serde_json::Value| {
            let uuid = Uuid::new_v4();
            let r = rec(json!({"parentUuid": Uuid::new_v4(), "isSidechain": false,
                "type": "attachment", "uuid": uuid, "timestamp": "2026-11-08T20:56:46.218Z",
                "attachment": a, "renderedRole": "system", "version": "2.1.318"}));
            (r, uuid)
        };
        let (typed, uuid) = queued_command(json!({"type": "queued_command", "prompt": [
                {"type": "text", "text": "Skip the tests folder"},
                {"type": "image",
                 "source": {"type": "base64", "media_type": "image/png", "data": ""}},
                {"type": "text", "text": "  "},
                {"type": "text", "text": "and the docs"}],
            "source_uuid": Uuid::new_v4(), "commandMode": "prompt", "origin": {"kind": "human"},
            "timestamp": "2026-11-08T20:56:46.218Z", "humanTurn": true}));
        let evs = record_events(&typed, None);
        assert_eq!(
            evs.iter().map(label).collect::<Vec<_>>(),
            ["user:Skip the tests folder", "user:and the docs"]
        );
        assert_eq!(
            evs.iter().map(|e| e.event_id).collect::<Vec<_>>(),
            [
                Event::id_from_claude_block(&uuid, 0),
                Event::id_from_claude_block(&uuid, 3)
            ]
        );
        assert_eq!(evs[0].ts.to_rfc3339(), "2026-11-08T20:56:46.218+00:00");
        assert_eq!(evs[0].author, Author::User { id: Uuid::nil() });
        assert_eq!(evs[0].delivery, Some(Delivery::Delivered));
        assert_eq!(typed_text(&typed).as_deref(), Some("Skip the tests folder"));
        assert_eq!(counted_uuid(&typed), Some(uuid));
        let (peer, _) = queued_command(json!({"type": "queued_command",
            "prompt": "<cross-session-message>hi</cross-session-message>",
            "commandMode": "prompt", "origin": {"kind": "peer"}, "isMeta": true}));
        assert!(record_events(&peer, None).is_empty(), "{peer:?}");
        assert_eq!((typed_text(&peer), counted_uuid(&peer)), (None, None));
        let (notified, uuid) = queued_command(json!({"type": "queued_command",
            "prompt": "<task-notification>\n<task-id>a52af2b436ded4cea</task-id>\n\
                <tool-use-id>toolu_01B2anRdzK42h65tA2gdwhb2</tool-use-id>\n\
                <output-file>/tmp/a52af2b436ded4cea.output</output-file>\n\
                <status>completed</status>\n\
                <summary>Agent \"Fix the nets\" completed</summary>\n\
                <result>Done</result>\n</task-notification>",
            "commandMode": "task-notification", "origin": {"kind": "task-notification"}}));
        assert!(is_task_notification(&notified));
        let evs = record_events(&notified, None);
        assert_eq!(
            evs.iter().map(|e| e.kind.clone()).collect::<Vec<_>>(),
            [EventKind::System {
                level: None,
                text: "Agent \"Fix the nets\" completed".into(),
                code: "task_notification".into(),
                call_id: Some("toolu_01B2anRdzK42h65tA2gdwhb2".into()),
                status: Some("completed".into()),
                task_id: Some("a52af2b436ded4cea".into()),
                from_session_id: None,
                usage: None,
                workflow: None,
                fork: None,
                compaction: None,
                model: None,
                goal: None,
                shared_secret: None,
                mcp_servers: None,
            }]
        );
        assert_eq!(evs[0].event_id, Event::id_from_claude_block(&uuid, 0));
        assert_eq!(evs[0].ts.to_rfc3339(), "2026-11-08T20:56:46.218+00:00");
        assert_eq!((&evs[0].author, evs[0].delivery), (&Author::System, None));
        assert_eq!(
            (typed_text(&notified), counted_uuid(&notified)),
            (None, Some(uuid))
        );

        let answer = |content: &str, error: bool, result: serde_json::Value| {
            let block = json!({"type": "tool_result", "content": content, "is_error": error,
                "tool_use_id": "toolu_01"});
            let v = json!({"parentUuid": Uuid::new_v4(), "isSidechain": false, "type": "user",
                "uuid": Uuid::new_v4(), "timestamp": "2026-11-08T23:55:39.726Z",
                "message": {"role": "user", "content": [block]},
                "toolUseResult": result, "version": "2.1.318"});
            rec(v)
        };
        let option =
            |label: &str, description: &str| json!({"label": label, "description": description});
        let answered = answer(
            "Your questions have been answered: \"Which parts?\"=\"Feed, Search\". …",
            false,
            json!({"questions": [
                {"question": "Which parts?", "header": "Parts", "multiSelect": true, "options": [
                    option("Feed", "The chat feed"), option("Search", ""), option("Settings", "")]},
                {"question": "Which order?", "header": "Order", "multiSelect": false, "options": [
                    option("Newest first", ""), option("Oldest first", "")]},
                {"question": "Which checks?", "header": "Checks", "multiSelect": true, "options": [
                    option("Always on", ""), option("Always on, with references", ""),
                    option("Service, twice a year", "")]},
                {"question": "Which else?", "header": "Else", "multiSelect": true, "options": [
                    option("Feed", ""), option("Search", "")]}],
                "answers": {"Which parts?": "Feed, Search", "Which order?": "By relevance",
                    "Which checks?": "Always on, with references, Service, twice a year",
                    "Which else?": "Feed, my own"}}),
        );
        let Record::User(m) = &answered else {
            unreachable!()
        };
        let evs = record_events(&answered, None);
        let [result, request, response] = &evs[..] else {
            panic!("{evs:?}")
        };
        assert_eq!(label(result), "result:false");
        assert_eq!(result.event_id, Event::id_from_claude_block(&m.uuid, 0));
        let EventKind::ClarifyRequest {
            request_id,
            questions,
            ..
        } = &request.kind
        else {
            panic!("{request:?}")
        };
        assert_eq!(request_id, "toolu_01");
        assert_eq!(
            questions[0],
            ClarifyQuestion {
                id: "1".into(),
                text: "Which parts?".into(),
                header: Some("Parts".into()),
                options: Some(vec!["Feed".into(), "Search".into(), "Settings".into()]),
                option_descriptions: Some(vec!["The chat feed".into(), "".into(), "".into()]),
                multi: Some(true),
                option_previews: None,
                required: false,
                input: None,
            }
        );
        assert_eq!(
            questions.iter().map(|q| q.id.as_str()).collect::<Vec<_>>(),
            ["1", "2", "3", "4"]
        );
        assert_eq!(
            response.kind,
            EventKind::ClarifyResponse {
                request_id: "toolu_01".into(),
                answers: [
                    (
                        "1".to_string(),
                        ClarifyAnswer::Many(vec!["Feed".into(), "Search".into()])
                    ),
                    ("2".to_string(), ClarifyAnswer::One("By relevance".into())),
                    // Labels that hold ", " themselves, the longest one first.
                    (
                        "3".to_string(),
                        ClarifyAnswer::Many(vec![
                            "Always on, with references".into(),
                            "Service, twice a year".into()
                        ])
                    ),
                    // A label and the text typed as Other.
                    (
                        "4".to_string(),
                        ClarifyAnswer::Many(vec!["Feed".into(), "my own".into()])
                    ),
                ]
                .into(),
                action: None,
            }
        );
        assert_eq!(
            (request.event_id, response.event_id),
            (
                Event::id_from_claude_part(&m.uuid, 0, "clarify.request"),
                Event::id_from_claude_part(&m.uuid, 0, "clarify.response")
            )
        );
        assert_eq!(
            (&request.author, &response.author),
            (&agent(), &Author::User { id: Uuid::nil() })
        );
        assert_eq!(response.ts.to_rfc3339(), "2026-11-08T23:55:39.726+00:00");

        let declined = answer(
            "The user doesn't want to proceed with this tool use.",
            true,
            json!("User rejected tool use"),
        );
        assert_eq!(
            record_events(&declined, None)
                .iter()
                .map(label)
                .collect::<Vec<_>>(),
            ["result:true"]
        );
    }

    /// A thinking block the API tagged narration is the agent's text, an ordinary one stays
    /// thinking; the tag is in the block's signature.
    #[test]
    fn a_narration_block_maps_to_an_agent_message() {
        let record = |kind: &str| {
            let line = serde_json::json!({"parentUuid": null, "isSidechain": false,
                "type": "assistant", "uuid": Uuid::new_v4(),
                "timestamp": "2026-11-13T10:00:00.000Z",
                "message": {"role": "assistant", "content": [{"type": "thinking",
                    "thinking": "Let me look.",
                    "signature": crate::adapter::claude_code::engine::test_signature(kind)}]}});
            let rec = hqc_claude_jsonl::parse_line(&line.to_string()).unwrap();
            record_events(&rec, None)
                .iter()
                .map(label)
                .collect::<Vec<_>>()
        };
        assert_eq!(record("narration"), ["agent:Let me look.:false"]);
        assert_eq!(record("thinking"), ["thinking"]);
    }

    /// A record's `thinkingDurationMs` is its thinking's time; a value that is no whole number
    /// costs the time, not the record.
    #[test]
    fn a_thinking_has_its_records_time() {
        let durations = |ms: serde_json::Value| {
            let line = serde_json::json!({"parentUuid": null, "isSidechain": false,
                "type": "assistant", "uuid": Uuid::new_v4(),
                "timestamp": "2026-11-13T10:00:00.000Z", "thinkingDurationMs": ms,
                "message": {"role": "assistant", "content":
                    [{"type": "thinking", "thinking": "Hm.", "signature": "s"}]}});
            let rec = hqc_claude_jsonl::parse_line(&line.to_string()).unwrap();
            record_events(&rec, None)
                .into_iter()
                .filter_map(|e| match e.kind {
                    EventKind::AgentThinking { duration_ms, .. } => Some(duration_ms),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(durations(12400.into()), [Some(12400)]);
        assert_eq!(durations("12400".into()), [None]);
        assert_eq!(durations(1.5.into()), [None]);
    }

    #[test]
    fn signature_only_thinking_is_not_counted() {
        let (records, _) = parse_str(VSCODE);
        let thinking = records
            .iter()
            .find(|r| {
                matches!(r, Record::Assistant(m)
                    if m.blocks().first().is_some_and(|b| b["type"] == "thinking"))
            })
            .unwrap();
        assert_eq!(counted_uuid(thinking), None);
        assert!(records.iter().filter_map(counted_uuid).count() == 6);
    }

    /// The CLI's own lines (the shapes of records on 2.1.263, 2.1.308 and 2.1.312): an interrupt
    /// is `system turn_interrupted`, a slash command `/x args`, its output `system command_output`
    /// (none when empty), also from a `system local_command` record; the caveat gives nothing;
    /// never a `user.message` with the tags.
    #[test]
    fn service_lines_of_the_cli() {
        let user = |content: serde_json::Value, meta: bool| {
            serde_json::json!({"type": "user", "uuid": Uuid::new_v4(), "isMeta": meta,
                "timestamp": "2026-11-11T22:34:41.584Z",
                "message": {"role": "user", "content": content}})
            .to_string()
        };
        let system = |subtype: &str, content: &str| {
            serde_json::json!({"type": "system", "subtype": subtype, "content": content,
                "level": "info", "isMeta": false, "uuid": Uuid::new_v4(),
                "timestamp": "2026-11-11T22:34:41.584Z"})
            .to_string()
        };
        let cases = [
            (
                user(
                    serde_json::json!([{"type": "text", "text": "[Request interrupted by user for tool use]"}]),
                    false,
                ),
                vec!["system:turn_interrupted:Interrupted"],
            ),
            (
                user(serde_json::json!("[Request interrupted by user]"), false),
                vec!["system:turn_interrupted:Interrupted"],
            ),
            (
                user(
                    serde_json::json!("<local-command-caveat>Caveat: The messages below were generated by the user while running local commands.</local-command-caveat>"),
                    true,
                ),
                vec![],
            ),
            (
                user(
                    serde_json::json!("<command-name>/cost</command-name>\n            <command-message>cost</command-message>\n            <command-args></command-args>"),
                    false,
                ),
                vec!["user:/cost"],
            ),
            (
                user(
                    serde_json::json!("<command-name>/model</command-name>\n<command-message>model</command-message>\n<command-args>haiku</command-args>"),
                    false,
                ),
                vec!["user:/model haiku"],
            ),
            (
                user(
                    serde_json::json!("<command-message>architect</command-message>\n<command-name>/architect</command-name>"),
                    false,
                ),
                vec!["user:/architect"],
            ),
            (
                user(
                    serde_json::json!("<local-command-stdout>Total cost: $0.0123</local-command-stdout>"),
                    false,
                ),
                vec!["system:command_output:Total cost: $0.0123"],
            ),
            (
                user(
                    serde_json::json!("<local-command-stdout></local-command-stdout>"),
                    false,
                ),
                vec![],
            ),
            (
                user(
                    serde_json::json!("<local-command-stderr>Unknown model</local-command-stderr>"),
                    false,
                ),
                vec!["system:command_output:Unknown model"],
            ),
            (
                system(
                    "local_command",
                    "<local-command-stdout>Design agent access granted.</local-command-stdout>",
                ),
                vec!["system:command_output:Design agent access granted."],
            ),
            (system("stop_hook_summary", ""), vec![]),
        ];
        for (line, want) in cases {
            let rec = hqc_claude_jsonl::parse_line(&line).unwrap();
            let evs = record_events(&rec, None);
            let got: Vec<String> = evs
                .iter()
                .map(|e| match &e.kind {
                    EventKind::System { code, text, .. } => format!("system:{code}:{text}"),
                    other => label(&Event {
                        kind: other.clone(),
                        ..e.clone()
                    }),
                })
                .collect();
            assert_eq!(got, want, "{line}");
            assert_eq!(counted_uuid(&rec).is_some(), !want.is_empty(), "{line}");
            let prompt = want.first().is_some_and(|w| w.starts_with("user:"));
            assert_eq!(prompt_id(&evs).is_some(), prompt, "{line}");
        }
    }

    /// A compaction is one `context_compacted` from its summary record, the id derived from the
    /// boundary's uuid as the adapter derives it (fixture `resume-compact`); without the
    /// boundary, from the summary's own.
    #[test]
    fn compaction_from_its_summary() {
        let (records, _) = parse_str(include_str!(
            "../../../hqc-claude-jsonl/fixtures/resume-compact-2.1.308.jsonl"
        ));
        let boundary = records.iter().find_map(compact_boundary).unwrap();
        let Some(Record::User(summary)) = records.iter().find(|r| is_compact_summary(r)) else {
            panic!("no summary");
        };
        let e = compaction(summary, Some(boundary));
        assert_eq!(e.event_id, Event::id_from_claude_block(&boundary, 0));
        let EventKind::System { code, text, .. } = &e.kind else {
            panic!("{:?}", e.kind)
        };
        assert_eq!(code, CONTEXT_COMPACTED);
        assert!(
            text.starts_with("This session is being continued"),
            "{text}"
        );
        assert_eq!(
            compaction(summary, None).event_id,
            Event::id_from_claude_block(&summary.uuid, 0)
        );
    }
}
