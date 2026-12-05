//! Agents' reactions (SPEC 0.311): `hqc_react`, and the emoji the owner lets agents react with.
//!
//! - The list is the owner's (`users.agent_reactions`, the defaults while null) and goes to the
//!   worker with `session.start` ([`for_start`]) and, when the owner changes it or turns agents'
//!   reactions off or on, as `session.agent_reactions` to every agent that runs ([`changed`]).
//!   Off (`users.agent_reactions_enabled`): the agent gets no `hqc_react`, and the hub refuses a
//!   call of it all the same. A room and a room's agent get none (rooms are not part of it).
//! - A reaction is on a message of the calling session that reached its agent: an owner's
//!   message (a `user.message` of the owner that is no reaction itself) or a message of another
//!   session (a `peer.message` of mode `send` or `ask`, not a room's, not the hub's request to an
//!   approver). `quote` must occur in its text (letters and digits compared, as the client finds
//!   a piece); `at` and `len` are counted as the client counts them ([`key`]).
//! - The emoji must be in the owner's list as it is now, and the meaning is taken from there and
//!   travels with the reaction: a later change of the list does not change what was said, and
//!   the receiver never reads it through its own list.
//! - The hub stores `agent.reaction` in the calling session, which the owner's client shows on
//!   the message; for a message of another session it also sends that session a `peer.message`
//!   of mode `reaction` after the checks of `hqc_send` ([`peer_target`]). It never starts a turn
//!   there: every runtime gets it from the send buffer with its next input, which takes the cap
//!   of its chain (T40). Its quote is the message's own text of the piece ([`piece`]).
//! - Once per `request_id`: a repeat answers from the stored `agent.reaction`.

use hqc_proto::{
    event::{default_agent_reactions, AgentReactionOption},
    frame::{AgentReactions, HubFrame, McpCall, McpError},
    mcp::{error_code, ReactCall, REACT},
};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::{
    app::AppState,
    db::{self, EventRow, SessionRow},
    events,
    mcp::{args, internal, Answer},
    peers,
    worker_ws::StartState,
};

/// At most this many agent reactions in the list (SPEC §3 User).
pub const MAX_AGENT_REACTIONS: usize = 8;
/// A meaning is 1 to this many characters.
pub const MAX_MEANING: usize = 80;
/// An emoji is 1 to this many characters, as in the owner's list.
const MAX_EMOJI: usize = 16;
/// The quote a session reacted to is cut to this many characters in the message it gets.
pub const PEER_QUOTE: usize = 100;
/// Reactions of one session per minute.
const PER_MINUTE: usize = 30;
/// How many of the latest messages `user` or a session's address looks through.
const LOOK_BACK: i64 = 200;

fn err(code: &str, message: impl Into<String>) -> McpError {
    McpError::new(code, message)
}

/// The list as it is stored (SPEC §3 User): at most [`MAX_AGENT_REACTIONS`], each emoji trimmed,
/// 1 to 16 characters and none twice, each meaning trimmed, 1 to [`MAX_MEANING`] characters.
pub fn check_list(list: &[AgentReactionOption]) -> Result<Vec<AgentReactionOption>, String> {
    if list.len() > MAX_AGENT_REACTIONS {
        return Err(format!("more than {MAX_AGENT_REACTIONS} agent reactions"));
    }
    let mut out: Vec<AgentReactionOption> = Vec::with_capacity(list.len());
    for o in list {
        let emoji = hqc_proto::replace_nul(o.emoji.trim());
        let meaning = hqc_proto::replace_nul(o.meaning.trim());
        if emoji.is_empty() || emoji.chars().count() > MAX_EMOJI {
            return Err(format!(
                "an agent reaction emoji is blank or longer than {MAX_EMOJI} characters"
            ));
        }
        if meaning.is_empty() || meaning.chars().count() > MAX_MEANING {
            return Err(format!(
                "an agent reaction meaning is blank or longer than {MAX_MEANING} characters"
            ));
        }
        if out.iter().any(|p| p.emoji == emoji) {
            return Err(format!("the agent reaction {emoji} is in the list twice"));
        }
        out.push(AgentReactionOption {
            emoji: emoji.into_owned(),
            meaning: meaning.into_owned(),
        });
    }
    Ok(out)
}

/// The agent reactions of user `owner`, or `None` when the user does not let agents react.
pub async fn owner_list(
    db: &sqlx::PgPool,
    owner: Uuid,
) -> anyhow::Result<Option<Vec<AgentReactionOption>>> {
    type Row = (bool, Option<sqlx::types::Json<Vec<AgentReactionOption>>>);
    let row: Option<Row> =
        sqlx::query_as("SELECT agent_reactions_enabled, agent_reactions FROM users WHERE id = $1")
            .bind(owner)
            .fetch_optional(db)
            .await?;
    Ok(match row {
        Some((true, list)) => Some(list.map_or_else(default_agent_reactions, |l| l.0)),
        _ => None,
    })
}

/// Whether the agent of `s` may react at all: not a worker's service session, a room or an
/// agent of a room.
fn may_react(s: &SessionRow) -> bool {
    !s.system && s.room_mode.is_none() && s.room_id.is_none()
}

/// `session.start.agent_reactions` of `s`: the owner's list while the owner lets agents react.
pub async fn for_start(app: &AppState, s: &SessionRow) -> anyhow::Result<Option<AgentReactions>> {
    if !may_react(s) {
        return Ok(None);
    }
    Ok(owner_list(&app.db, s.owner_id)
        .await?
        .map(|list| AgentReactions { list }))
}

/// The owner changed the list or turned agents' reactions off or on: `session.agent_reactions` to
/// every agent of theirs that runs or is being started on a connected worker (one that starts
/// later gets it with `session.start`).
pub async fn changed(app: &AppState, owner: Uuid) -> anyhow::Result<()> {
    let list = owner_list(&app.db, owner).await?;
    for s in db::sessions_of_owner(&app.db, owner).await? {
        if s.archived || !may_react(&s) {
            continue;
        }
        let Some(conn) = s.worker_id.and_then(|w| app.workers.get(w)) else {
            continue;
        };
        let runs = conn
            .st
            .lock()
            .await
            .sessions
            .get(&s.id)
            .is_some_and(|c| c.start != StartState::NotStarted);
        if runs {
            conn.send(HubFrame::SessionAgentReactions {
                session_id: s.id,
                agent_reactions: list.clone().map(|list| AgentReactions { list }),
            });
        }
    }
    Ok(())
}

/// The letters and digits of `text`, lowercased: what the client counts `at` and `len` in and
/// finds a piece by (`client/src/ui/keychars.ts`; without its NFKC step, which the client's
/// search for the nearest occurrence makes up for).
pub fn key(text: &str) -> Vec<char> {
    text.chars()
        .flat_map(char::to_lowercase)
        .filter(|c| c.is_alphanumeric())
        .collect()
}

/// The piece of `text` that holds its key characters `at..at + len` ([`key`]): from the first of
/// them to the last, the text's own characters between them included. The quote a reaction keeps
/// and sends is this, never the agent's own string, whose characters other than letters and
/// digits the match does not check (SPEC 0.311).
pub fn piece(text: &str, at: usize, len: usize) -> Option<&str> {
    let spans: Vec<(usize, usize)> = text
        .char_indices()
        .flat_map(|(i, c)| {
            c.to_lowercase()
                .filter(|l| l.is_alphanumeric())
                .map(move |_| (i, i + c.len_utf8()))
        })
        .collect();
    let first = spans.get(at)?;
    let last = spans.get((at + len).checked_sub(1)?)?;
    text.get(first.0..last.1)
}

/// Where `needle` first stands in `hay`.
fn find_in(hay: &[char], needle: &[char]) -> Option<usize> {
    if needle.is_empty() || needle.len() > hay.len() {
        return None;
    }
    hay.windows(needle.len()).position(|w| w == needle)
}

/// Which message `message` names.
enum Which {
    Seq(i64),
    User,
    From(Uuid, String),
}

async fn which(app: &AppState, caller: &SessionRow, m: &Value) -> Result<Which, McpError> {
    let bad = || {
        err(
            error_code::INVALID_ARGS,
            "message is `user`, a session's address or id, or the seq of a message",
        )
    };
    match m {
        Value::Number(n) => n
            .as_i64()
            .filter(|n| *n > 0)
            .map(Which::Seq)
            .ok_or_else(bad),
        Value::String(s) => {
            let s = s.trim();
            if s.is_empty() {
                return Err(bad());
            }
            if s.chars().all(|c| c.is_ascii_digit()) {
                return s.parse().map(Which::Seq).map_err(|_| bad());
            }
            if s.eq_ignore_ascii_case("user") {
                return Ok(Which::User);
            }
            let (t, address) = peers::readable(app, caller, s).await?;
            Ok(Which::From(t.id, address))
        }
        _ => Err(bad()),
    }
}

/// The messages of session `id` an agent may react to, newest first: the owner's that reached
/// the agent, and those of other sessions that did.
const MESSAGES: &str = "(
       (type = 'user.message' AND author ->> 'kind' = 'user' AND delivery = 'delivered'
        AND NOT (payload ? 'reaction'))
    OR (type = 'peer.message' AND payload ->> 'mode' IN ('send', 'ask')
        AND NOT (payload ? 'room') AND NOT (payload ? 'approval')
        AND NOT (payload ? 'reply_to_ask')
        AND (delivery = 'delivered' OR delivered_at IS NOT NULL)))";

/// The message reacted to and where in it the piece is.
struct Target {
    row: EventRow,
    text: String,
    at: usize,
    len: usize,
    /// The message's own text of the piece; `None`: the whole message.
    piece: Option<String>,
}

async fn target(
    app: &AppState,
    caller: &SessionRow,
    m: &Value,
    quote: Option<&[char]>,
) -> Result<Target, McpError> {
    let w = which(app, caller, m).await?;
    let (seq, user, from): (Option<i64>, bool, Option<String>) = match &w {
        Which::Seq(n) => (Some(*n), false, None),
        Which::User => (None, true, None),
        Which::From(id, _) => (None, false, Some(id.to_string())),
    };
    let rows: Vec<EventRow> = sqlx::query_as(&format!(
        "SELECT {} FROM events
         WHERE session_id = $1 AND {MESSAGES}
           AND ($2::bigint IS NULL OR seq = $2)
           AND (NOT $3 OR type = 'user.message')
           AND ($4::text IS NULL OR (type = 'peer.message' AND payload ->> 'from_session_id' = $4))
         ORDER BY seq DESC LIMIT $5",
        db::EVENT_COLS
    ))
    .bind(caller.id)
    .bind(seq)
    .bind(user)
    .bind(from)
    .bind(LOOK_BACK)
    .fetch_all(&app.db)
    .await
    .map_err(internal)?;
    if rows.is_empty() {
        let what = match &w {
            Which::Seq(n) => format!(
                "{n} is not the seq of a message of the user or of another session that reached \
                 this session"
            ),
            Which::User => "the user has no message here yet".into(),
            Which::From(_, a) => format!("no message from {a} reached this session"),
        };
        return Err(err(error_code::NOT_FOUND, what));
    }
    for row in rows {
        let text = row.payload["text"].as_str().unwrap_or_default().to_string();
        let hay = key(&text);
        match quote {
            Some(q) => {
                if let Some(at) = find_in(&hay, q) {
                    let piece = piece(&text, at, q.len()).map(str::to_string);
                    return Ok(Target {
                        row,
                        text,
                        at,
                        len: q.len(),
                        piece,
                    });
                }
            }
            None => {
                return Ok(Target {
                    row,
                    len: hay.len(),
                    text,
                    at: 0,
                    piece: None,
                })
            }
        }
    }
    Err(err(
        error_code::INVALID_ARGS,
        match w {
            Which::Seq(n) => format!("the message {n} does not hold the quote"),
            Which::User => "no message of the user here holds the quote".into(),
            Which::From(_, a) => format!("no message from {a} here holds the quote"),
        },
    ))
}

/// The latest reaction of session `caller` on piece `at`/`len` of message `seq`: its emoji and
/// meaning, `None` for none or one taken back.
async fn current(
    app: &AppState,
    caller: Uuid,
    seq: i64,
    at: usize,
    len: usize,
) -> Result<Option<(String, String)>, McpError> {
    let p: Option<Value> = sqlx::query_scalar(
        "SELECT payload FROM events
         WHERE session_id = $1 AND type = 'agent.reaction'
           AND payload ->> 'seq' = $2 AND payload ->> 'at' = $3 AND payload ->> 'len' = $4
         ORDER BY seq DESC LIMIT 1",
    )
    .bind(caller)
    .bind(seq.to_string())
    .bind(at.to_string())
    .bind(len.to_string())
    .fetch_optional(&app.db)
    .await
    .map_err(internal)?;
    Ok(p.and_then(|p| {
        let emoji = p["emoji"].as_str()?.to_string();
        Some((emoji, p["meaning"].as_str().unwrap_or_default().to_string()))
    }))
}

/// `text` cut to `max` characters, with `…` when cut.
fn cut(text: &str, max: usize) -> String {
    let t = text.trim();
    if t.chars().count() <= max {
        return t.to_string();
    }
    let mut s: String = t.chars().take(max.saturating_sub(1)).collect();
    s.push('…');
    s
}

/// What the session reacted to gets: the quote's `> ` lines, then the emoji and its meaning, or
/// that the reaction was taken back.
pub fn peer_text(quote: &str, emoji: &str, meaning: &str, taken_back: bool) -> String {
    let lines: Vec<String> = quote.lines().map(|l| format!("> {l}")).collect();
    let what = if taken_back {
        format!("took back {emoji} — {meaning}")
    } else {
        format!("{emoji} — {meaning}")
    };
    format!("{}\n\n{what}", lines.join("\n"))
}

/// The session `from` whose message the caller reacts to, with the checks of `hqc_send` (SPEC
/// §7.1): not archived, not a room, not the caller or another agent of its room, not driven from
/// VS Code, not an approver; the chain of the call moved on and within its limits.
async fn peer_target(
    app: &AppState,
    caller: &SessionRow,
    c: &McpCall,
    from: &str,
) -> Result<(SessionRow, String, hqc_proto::event::Chain), McpError> {
    let (t, to) = peers::checked_target(app, caller, "reaction", from, false).await?;
    if t.room_mode.is_some() {
        return Err(err(
            error_code::INVALID_ARGS,
            format!("{to} is a room: rooms take no reactions"),
        ));
    }
    crate::approver::not_an_approver(app, caller, &t, &to).await?;
    let chain = peers::outgoing_chain(app, caller, c, false).await?;
    peers::admit(app, caller, &chain).await?;
    Ok((t, to, chain))
}

/// The `peer.message` a reaction of call `request_id` of `caller` sends.
fn peer_message_id(caller: Uuid, request_id: &str) -> Uuid {
    crate::mcp::once_id("peer.reaction", caller, request_id)
}

/// `hqc_react(message, quote?, emoji)` (SPEC §7): `{message_seq, emoji, meaning}`, and for a
/// message of another session `{to, delivery: buffered}` as well.
pub async fn tool(app: &AppState, caller: &SessionRow, c: &McpCall) -> Result<Answer, McpError> {
    let event_id = crate::mcp::once_id(REACT, caller.id, &c.request_id);
    if let Some(row) = db::event_by_id(&app.db, event_id).await.map_err(internal)? {
        // A repeat of a call that ran: the same answer (SPEC §5.2).
        return Ok(Answer::Now(
            answer_of(app, caller, &c.request_id, &row.payload).await?,
        ));
    }
    let list = if may_react(caller) {
        owner_list(&app.db, caller.owner_id)
            .await
            .map_err(internal)?
    } else {
        None
    };
    let Some(list) = list else {
        return Err(err(
            error_code::INVALID_ARGS,
            "agents' reactions are off for this session: hqc_react is not available",
        ));
    };
    let a: ReactCall = args(c.args.clone())?;
    let wanted = a.emoji().map_err(|m| err(error_code::INVALID_ARGS, m))?;
    let chosen = match wanted.map(str::trim) {
        Some(e) => Some(list.iter().find(|o| o.emoji == e).cloned().ok_or_else(|| {
            let names: Vec<String> = list
                .iter()
                .map(|o| format!("{} {}", o.emoji, o.meaning))
                .collect();
            err(
                error_code::INVALID_ARGS,
                format!(
                    "{e} is not one of the reactions now; they are: {}",
                    names.join("; ")
                ),
            )
        })?),
        None => None,
    };
    let quote = a.quote.as_deref().map(str::trim).filter(|q| !q.is_empty());
    let quote_key = quote.map(key);
    if quote_key.as_ref().is_some_and(Vec::is_empty) {
        return Err(err(
            error_code::INVALID_ARGS,
            "quote has no letter or digit",
        ));
    }
    let t = target(app, caller, &a.message, quote_key.as_deref()).await?;
    let before = current(app, caller.id, t.row.seq, t.at, t.len).await?;
    let (emoji, meaning, taken_back) = match (&chosen, &before) {
        (Some(o), _) => (o.emoji.clone(), o.meaning.clone(), false),
        (None, Some((e, m))) => (e.clone(), m.clone(), true),
        (None, None) => {
            return Err(err(
                error_code::INVALID_ARGS,
                "this session has no reaction on that piece to take back",
            ))
        }
    };
    if !taken_back && before.as_ref().is_some_and(|(e, _)| *e == emoji) {
        // The same reaction again: nothing changes, nothing is sent.
        return Ok(Answer::Now(json!({
            "message_seq": t.row.seq, "emoji": emoji, "meaning": meaning, "unchanged": true,
        })));
    }
    let peer = (t.row.kind == "peer.message")
        .then(|| {
            t.row.payload["from_session_id"]
                .as_str()
                .map(str::to_string)
        })
        .flatten();
    let peer = match peer {
        Some(from) => Some(peer_target(app, caller, c, &from).await?),
        None => None,
    };
    if !crate::mcp::per_minute(app, "agent_reactions", caller.id, PER_MINUTE) {
        return Err(crate::mcp::too_often("reactions"));
    }
    let from = peers::address(app, caller).await.map_err(internal)?;
    // The message of the other session first: a repeat after a failure in between finds it and
    // stores the reaction, which marks the call done.
    if let Some((t2, _, chain)) = &peer {
        // The message's own text, not the agent's quote (SPEC 0.311).
        let quote_text = cut(t.piece.as_deref().unwrap_or(&t.text), PEER_QUOTE);
        let body = peer_text(&quote_text, &emoji, &meaning, taken_back);
        let mut reaction = json!({"quote": quote_text});
        if !taken_back {
            reaction["emoji"] = json!(emoji);
            reaction["meaning"] = json!(meaning);
        }
        let payload = json!({
            "from_session_id": caller.id,
            "from": from,
            "text": body,
            "mode": "reaction",
            "reaction": reaction,
        });
        // In the send buffer for every runtime: it never starts a turn, and it goes with the
        // next input, whose turn takes its chain's cap when that is lower (T40). Written quiet,
        // it would reach a Claude Code agent's history past that cap.
        let row = events::store_peer_message(
            app,
            t2,
            peer_message_id(caller.id, &c.request_id),
            json!({"kind": "agent", "id": caller.id}),
            payload,
            serde_json::to_value(chain).map_err(internal)?,
            None,
        )
        .await
        .map_err(internal)?;
        peers::buffer(app, t2, &row, body.len())
            .await
            .map_err(internal)?;
    }
    let mut payload = json!({
        "seq": t.row.seq,
        "at": t.at,
        "len": t.len,
        "from_session_id": caller.id,
        "from": from,
    });
    if let Some(q) = &t.piece {
        payload["quote"] = json!(q);
    }
    if !taken_back {
        payload["emoji"] = json!(emoji);
        payload["meaning"] = json!(meaning);
    }
    events::store_hub_event_once(
        app,
        caller,
        event_id,
        json!({"kind": "agent", "id": caller.id}),
        "agent.reaction",
        payload.clone(),
    )
    .await
    .map_err(internal)?;
    tracing::info!(session_id = %caller.id, seq = t.row.seq, peer = peer.is_some(), taken_back, "agent reaction");
    Ok(Answer::Now(
        answer_of(app, caller, &c.request_id, &payload).await?,
    ))
}

/// The answer of a call whose `agent.reaction` has `payload`.
async fn answer_of(
    app: &AppState,
    caller: &SessionRow,
    request_id: &str,
    payload: &Value,
) -> Result<Value, McpError> {
    let mut out = json!({"message_seq": payload["seq"]});
    match payload.get("emoji") {
        Some(e) => {
            out["emoji"] = e.clone();
            out["meaning"] = payload["meaning"].clone();
        }
        None => out["taken_back"] = json!(true),
    }
    if let Some(m) = db::event_by_id(&app.db, peer_message_id(caller.id, request_id))
        .await
        .map_err(internal)?
    {
        if let Some(t) = db::session(&app.db, m.session_id).await.map_err(internal)? {
            out["to"] = json!(peers::address(app, &t).await.map_err(internal)?);
        }
        out["delivery"] = json!(if m.delivery.is_some() {
            "queued"
        } else {
            "buffered"
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_is_checked() {
        let o = |e: &str, m: &str| AgentReactionOption {
            emoji: e.into(),
            meaning: m.into(),
        };
        assert_eq!(
            check_list(&[o(" ✅ ", " Done ")]).unwrap(),
            vec![o("✅", "Done")]
        );
        assert!(check_list(&vec![o("✅", "Done"); 1]).is_ok());
        let many: Vec<_> = (0..9).map(|i| o(&i.to_string(), "x")).collect();
        assert!(check_list(&many).unwrap_err().contains("more than 8"));
        assert!(check_list(&[o("✅", "a"), o("✅", "b")])
            .unwrap_err()
            .contains("twice"));
        assert!(check_list(&[o("✅", &"x".repeat(81))]).is_err());
        assert!(check_list(&[o("✅", &"x".repeat(80))]).is_ok());
        assert!(check_list(&[o("✅", "  ")]).is_err());
        assert!(check_list(&[o("", "Done")]).is_err());
        assert!(check_list(&[o(&"x".repeat(17), "Done")]).is_err());
    }

    #[test]
    fn a_piece_is_found_by_its_letters_and_digits() {
        let hay = key("Run **the** migration\ntwice, then 2 more.");
        let q = key("the migration twice");
        assert_eq!(find_in(&hay, &q), Some(3));
        assert_eq!(find_in(&hay, &key("thrice")), None);
        assert_eq!(key("Ünïcode 42!"), "ünïcode42".chars().collect::<Vec<_>>());
    }

    #[test]
    fn the_piece_is_the_messages_own_text() {
        let text = "Run **the** migration\ntwice, then 2 more.";
        let q = key("the.\u{E0041}migration\n\n twice!!");
        let at = find_in(&key(text), &q).unwrap();
        assert_eq!(piece(text, at, q.len()), Some("the** migration\ntwice"));
        assert_eq!(piece("ÄB c", 0, 3), Some("ÄB c"));
        assert_eq!(piece("ab", 1, 5), None);
        assert_eq!(piece("ab", 0, 0), None);
    }

    #[test]
    fn the_peer_text_quotes_and_says_what() {
        assert_eq!(
            peer_text("a\nb", "✅", "Done", false),
            "> a\n> b\n\n✅ — Done"
        );
        assert_eq!(
            peer_text("a", "✅", "Done", true),
            "> a\n\ntook back ✅ — Done"
        );
        let long = "x".repeat(150);
        let c = cut(&long, PEER_QUOTE);
        assert_eq!(c.chars().count(), PEER_QUOTE);
        assert!(c.ends_with('…'));
        assert_eq!(cut(" short ", PEER_QUOTE), "short");
    }
}
