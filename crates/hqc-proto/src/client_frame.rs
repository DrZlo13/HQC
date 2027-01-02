//! Client <-> hub frames on `/api/ws` (SPEC §6): flat JSON objects `{type, ...}` without
//! `id` and without a `payload` wrapper.
//!
//! The hub parses [`ClientFrame`] and sends [`ServerFrame`]; the TypeScript client reads the
//! same wire examples (`examples/wire/client.<type>.json`) as its contract. Unknown fields
//! are ignored in both directions; the client ignores server frames of unknown `type`.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    api::CreateSessionRequest,
    event::{Delivery, SessionState},
};

/// Client -> hub.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(tag = "type")]
pub enum ClientFrame {
    /// Stored events with `seq > after_seq` (default 0), then `subscribed`, then the live
    /// stream of the session.
    #[serde(rename = "subscribe")]
    Subscribe {
        session_id: Uuid,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        after_seq: Option<u64>,
    },
    #[serde(rename = "unsubscribe")]
    Unsubscribe { session_id: Uuid },
    /// The New session window of `project_id` is open with these choices (since SPEC 0.417):
    /// the hub starts their agent ahead, hidden, for the create of the same `session` to take
    /// over. One per user; not answered.
    #[serde(rename = "prepare_session")]
    PrepareSession {
        project_id: Uuid,
        session: Box<CreateSessionRequest>,
    },
    /// The window was left, or its choices cannot be prepared (since SPEC 0.417): what this
    /// connection prepared is ended. Not answered.
    #[serde(rename = "unprepare_session")]
    UnprepareSession {},
    /// `summary` with every session of the user, then `session.summary` on each change.
    #[serde(rename = "subscribe_summary")]
    SubscribeSummary {},
    #[serde(rename = "ping")]
    Ping {},
}

/// Hub -> client.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(tag = "type")]
pub enum ServerFrame {
    /// The event exactly as stored (SPEC §3 Event, raw JSON, SPEC §5.2); `agent.delta`
    /// comes without `seq` and is not stored.
    #[serde(rename = "event")]
    Event { event: serde_json::Value },
    /// The backlog after `after_seq` has been sent; the live stream follows.
    #[serde(rename = "subscribed")]
    Subscribed { session_id: Uuid, last_seq: u64 },
    /// `delivery` of a stored `user.message` / `peer.message` changed (SPEC §3 Event, §5.2).
    /// The event itself is not sent again.
    #[serde(rename = "delivery")]
    Delivery {
        session_id: Uuid,
        event_id: Uuid,
        seq: u64,
        delivery: Delivery,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        delivered_at: Option<DateTime<Utc>>,
        /// The input went into the turn already running (SPEC §17.2): the stored message got
        /// `payload.joined` with this change. Sent only when true.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        joined: bool,
        /// With `joined` or `quiet`: `payload.joined_after`, the last event of the agent stored
        /// before the hub took the ack (SPEC §6). Sent only when set.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        joined_after: Option<i64>,
        /// The input was written into the agent's history without a turn when the owner pressed
        /// Stop (SPEC 0.231): the stored message got `payload.quiet`. Sent only when true.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        quiet: bool,
    },
    /// Reply to `subscribe_summary`: every session of the user.
    #[serde(rename = "summary")]
    Summary { sessions: Vec<SessionSummary> },
    /// One session changed.
    #[serde(rename = "session.summary")]
    SessionSummary { session: Box<SessionSummary> },
    /// Every open request of the user (SPEC §6, §10.1): after `summary`, and again, whole,
    /// whenever a request opens or closes or an `hqc_ask` that waits on one does.
    #[serde(rename = "requests")]
    Requests {
        requests: Vec<crate::api::OpenRequest>,
    },
    /// Every live card of the sessions the user sees (since SPEC 0.313, §6): after `summary`,
    /// and again, whole, whenever a card starts or ends. Transport only.
    #[serde(rename = "cards")]
    Cards { cards: Vec<LiveCard> },
    /// The values of live card `card_id` changed (since SPEC 0.313, §6): with `full: false` only
    /// the keys that changed (a `null` deletes its key), with `full: true` every value. The hub
    /// sends the last values at the moment it sends, so a slow client gets fewer frames, not
    /// stale ones. Transport only.
    #[serde(rename = "card.state")]
    CardState {
        card_id: Uuid,
        values: serde_json::Map<String, serde_json::Value>,
        full: bool,
    },
    #[serde(rename = "pong")]
    Pong {},
    #[serde(rename = "error")]
    Error {
        code: String,
        message: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_id: Option<Uuid>,
    },
}

/// A live card of `cards` (since SPEC 0.313, §6): its page is the HTML artifact `artifact_id` of
/// the session, which the client opens by a signed link of its own; `values` are the card's
/// values now.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct LiveCard {
    pub card_id: Uuid,
    pub session_id: Uuid,
    pub title: String,
    pub artifact_id: Uuid,
    pub values: serde_json::Map<String, serde_json::Value>,
    pub started_at: DateTime<Utc>,
}

/// The compact session line of `summary` / `session.summary` (SPEC §6, §17.1).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct SessionSummary {
    pub session_id: Uuid,
    pub project_id: Uuid,
    pub title: String,
    pub state: SessionState,
    /// Inputs with `delivery: pending`.
    pub queue_len: u64,
    /// Events after `last_read_seq` that count as unread (SPEC §6): `agent.message` with
    /// `final: true`, `approval.request`, `clarify.request`, `peer.message`, `system`; since SPEC
    /// 0.300 also `approval.handover` and an approver's stop (`approval.response` with `stopped`),
    /// and not what is about a request an approver decides: the request given to it, the hub's
    /// message to the approver and the approver's reply to it.
    pub unread: u64,
    pub last_seq: u64,
    pub last_read_seq: u64,
    /// As in the session object: when the session last changed, so the client's orders by it
    /// follow the sessions on an open page; absent from an older hub.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<DateTime<Utc>>,
    /// As in the session object: who outside hqc holds the transcript open (SPEC §9.3).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held_by: Option<crate::frame::HeldBy>,
    /// As in the session object (T38): the mode hqc asks for and the mode the agent runs
    /// in, so the chat header follows a switch the worker confirms.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<crate::frame::PermissionMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_permission_mode: Option<crate::frame::PermissionMode>,
    /// As in the session object (SPEC 0.68): the subagents the agent runs now; absent — 0.
    #[serde(default, skip_serializing_if = "crate::frame::is_zero")]
    pub subagents: u32,
    /// As in the session object (SPEC 0.104): the background tasks the runtime lists for the
    /// agent now; absent — 0.
    #[serde(default, skip_serializing_if = "crate::frame::is_zero")]
    pub background_tasks: u32,
    /// As in the session object (SPEC 0.374): every subagent and background task has its
    /// long-run notes off; absent — false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub background_quiet: bool,
    /// As in the session object: the output tokens per second of the agent and its
    /// subagents; absent — 0.
    #[serde(default, skip_serializing_if = "crate::frame::is_zero")]
    pub output_per_s: u32,
    /// As in the session object (SPEC 0.125): the calls the agent runs in the foreground now
    /// and can move to the background; absent — none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub foreground_calls: Vec<String>,
    /// As in the session object (SPEC 0.179): what the agent waits on now; absent — none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity: Option<crate::frame::Activity>,
    /// As in the session object (SPEC 0.267): where the agent works now when it is not the
    /// session's work directory; absent — the work directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_cwd: Option<String>,
    /// As in the session object (SPEC 0.281): the choices the agent offers for its model and
    /// thinking level; absent — none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agent_options: Vec<crate::frame::AgentOption>,
    /// As in the session object: the user's, so the list of favorites follows other devices.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub favorite_at: Option<DateTime<Utc>>,
    /// As in the session object: the user's, so a mute follows other devices.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub muted_at: Option<DateTime<Utc>>,
    /// As in the session object: the user's, so Recent follows inputs sent from other devices.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_at: Option<DateTime<Utc>>,
    /// As in the session object (SPEC 0.160): the session's menu offers Resume, and its line says
    /// "Pausing after this turn" while the turn runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paused_at: Option<DateTime<Utc>>,
    /// As in the session object (SPEC 0.300), named by the hub always, `null` when the session
    /// has none: a client keeps what it knows where a summary names nothing.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "crate::frame::maybe_null"
    )]
    #[cfg_attr(test, ts(optional, as = "Option<crate::api::ApproverInfo>"))]
    pub approver: Option<Option<crate::api::ApproverInfo>>,
    /// As in the session object (SPEC 0.300), named by the hub always, `0` too.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approver_for: Option<u32>,
    /// As in the session object: the move to another worker under way or failed.
    #[serde(default, rename = "move", skip_serializing_if = "Option::is_none")]
    pub r#move: Option<crate::api::SessionMove>,
    /// As in the session object (SPEC 0.354): the trigger it is armed with; absent — none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger: Option<crate::api::SessionTrigger>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::de::DeserializeOwned;
    use serde_json::{json, Value};

    /// `examples/wire/client.<type>[.<case>].json`, by direction.
    const CLIENT_TO_HUB: &[(&str, &str)] = &[
        (
            "subscribe",
            include_str!("../examples/wire/client.subscribe.json"),
        ),
        (
            "unsubscribe",
            include_str!("../examples/wire/client.unsubscribe.json"),
        ),
        (
            "subscribe_summary",
            include_str!("../examples/wire/client.subscribe_summary.json"),
        ),
        (
            "prepare_session",
            include_str!("../examples/wire/client.prepare_session.json"),
        ),
        (
            "unprepare_session",
            include_str!("../examples/wire/client.unprepare_session.json"),
        ),
        ("ping", include_str!("../examples/wire/client.ping.json")),
    ];
    const HUB_TO_CLIENT: &[(&str, &str)] = &[
        ("event", include_str!("../examples/wire/client.event.json")),
        (
            "event",
            include_str!("../examples/wire/client.event.delta.json"),
        ),
        (
            "subscribed",
            include_str!("../examples/wire/client.subscribed.json"),
        ),
        (
            "delivery",
            include_str!("../examples/wire/client.delivery.json"),
        ),
        (
            "delivery",
            include_str!("../examples/wire/client.delivery.joined.json"),
        ),
        (
            "delivery",
            include_str!("../examples/wire/client.delivery.quiet.json"),
        ),
        (
            "delivery",
            include_str!("../examples/wire/client.delivery.withdrawn.json"),
        ),
        (
            "summary",
            include_str!("../examples/wire/client.summary.json"),
        ),
        (
            "session.summary",
            include_str!("../examples/wire/client.session.summary.json"),
        ),
        (
            "requests",
            include_str!("../examples/wire/client.requests.json"),
        ),
        ("cards", include_str!("../examples/wire/client.cards.json")),
        (
            "card.state",
            include_str!("../examples/wire/client.card.state.json"),
        ),
        ("pong", include_str!("../examples/wire/client.pong.json")),
        ("error", include_str!("../examples/wire/client.error.json")),
    ];

    fn client_type(f: &ClientFrame) -> &'static str {
        match f {
            ClientFrame::Subscribe { .. } => "subscribe",
            ClientFrame::Unsubscribe { .. } => "unsubscribe",
            ClientFrame::SubscribeSummary {} => "subscribe_summary",
            ClientFrame::PrepareSession { .. } => "prepare_session",
            ClientFrame::UnprepareSession {} => "unprepare_session",
            ClientFrame::Ping {} => "ping",
        }
    }

    fn server_type(f: &ServerFrame) -> &'static str {
        match f {
            ServerFrame::Event { .. } => "event",
            ServerFrame::Subscribed { .. } => "subscribed",
            ServerFrame::Delivery { .. } => "delivery",
            ServerFrame::Summary { .. } => "summary",
            ServerFrame::SessionSummary { .. } => "session.summary",
            ServerFrame::Requests { .. } => "requests",
            ServerFrame::Cards { .. } => "cards",
            ServerFrame::CardState { .. } => "card.state",
            ServerFrame::Pong {} => "pong",
            ServerFrame::Error { .. } => "error",
        }
    }

    fn check<T>(examples: &[(&str, &str)], type_of: fn(&T) -> &'static str)
    where
        T: Serialize + DeserializeOwned + PartialEq + std::fmt::Debug,
    {
        for (name, src) in examples {
            let wire: Value = serde_json::from_str(src).unwrap();
            assert!(wire.get("payload").is_none(), "{name}: flat frames");
            assert!(wire.get("id").is_none(), "{name}: no id");
            let f: T =
                serde_json::from_value(wire.clone()).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!(type_of(&f), *name);
            assert_eq!(serde_json::to_value(&f).unwrap(), wire, "{name}: wire form");
        }
    }

    #[test]
    fn client_examples_roundtrip_exactly() {
        check::<ClientFrame>(CLIENT_TO_HUB, client_type);
        check::<ServerFrame>(HUB_TO_CLIENT, server_type);
    }

    #[test]
    fn event_frames_carry_stored_events() {
        for src in [
            include_str!("../examples/wire/client.event.json"),
            include_str!("../examples/wire/client.event.delta.json"),
        ] {
            let ServerFrame::Event { event } = serde_json::from_str(src).unwrap() else {
                panic!("not an event frame");
            };
            let ev: crate::event::Event = serde_json::from_value(event).unwrap();
            let is_delta = matches!(ev.kind, crate::event::EventKind::AgentDelta { .. });
            assert_eq!(ev.seq.is_none(), is_delta, "only agent.delta has no seq");
        }
    }

    #[test]
    fn bare_frames_parse() {
        let f: ClientFrame = serde_json::from_value(json!({"type": "subscribe_summary"})).unwrap();
        assert_eq!(f, ClientFrame::SubscribeSummary {});
        let f: ClientFrame =
            serde_json::from_value(json!({"type": "subscribe", "session_id": Uuid::nil()}))
                .unwrap();
        assert_eq!(
            f,
            ClientFrame::Subscribe {
                session_id: Uuid::nil(),
                after_seq: None
            }
        );
        // The old enveloped form is not accepted.
        assert!(serde_json::from_value::<ClientFrame>(
            json!({"type": "subscribe", "payload": {"session_id": Uuid::nil()}})
        )
        .is_err());
    }
}
