//! Shared hub state: database, auth, the registry of connected workers and the in-process
//! bus that fans events out to client WebSockets.

use std::{
    collections::HashMap,
    ops::Deref,
    sync::{Arc, Mutex},
};

use tokio::time::Instant;

use hqc_proto::frame::{Limits, Runtime};
use serde_json::Value;
use sqlx::PgPool;
use tokio::sync::{broadcast, Semaphore};
use uuid::Uuid;

use crate::{
    auth::Auth,
    config::Config,
    push::PushSender,
    security::{Budget, RateLimiter},
    worker_ws::WorkerConn,
};

#[derive(Clone)]
pub struct AppState(Arc<Inner>);

type OwnerLock = Arc<tokio::sync::Mutex<()>>;

/// (Worker, runtime) -> the usage limits of the worker's account on that runtime and when they
/// came ([`Inner::limits`]).
type LimitsByRuntime = HashMap<(Uuid, Runtime), (Limits, chrono::DateTime<chrono::Utc>)>;

pub struct Inner {
    pub db: PgPool,
    pub config: Config,
    pub auth: Auth,
    pub workers: WorkerRegistry,
    pub bus: broadcast::Sender<Arc<Notice>>,
    pub push: Arc<dyn PushSender>,
    /// Apple push to a native client (SPEC §16), when `HQC_APNS_*` is set.
    pub apns: Option<Arc<dyn crate::apns::ApnsSender>>,
    /// Firebase Cloud Messaging to the Android app (SPEC §16).
    pub fcm: Option<Arc<dyn crate::fcm::FcmSender>>,
    /// One-time codes of the native client's sign-in, until exchanged ([`crate::native`]).
    pub native_codes: Mutex<HashMap<String, crate::native::NativeCode>>,
    /// The secrets agents shared with `hqc_share_secret`, by the id on the card, until the hub
    /// restarts: the value is in no event, row or log ([`crate::secrets::share`]).
    pub shared_secrets: Mutex<HashMap<Uuid, crate::secrets::Shared>>,
    /// The price table of models, for the usage report ([`crate::prices`]).
    pub prices: crate::prices::Prices,
    /// `(user_id, session_id)` -> number of client WebSockets subscribed (SPEC §16: no push
    /// while the user is watching the session).
    pub watchers: Mutex<HashMap<(Uuid, Uuid), usize>>,
    /// The same, counting only the native app's sockets (`/api/ws?client=native`, SPEC §16): APNs
    /// is held back only while the app itself shows the session.
    pub native_watchers: Mutex<HashMap<(Uuid, Uuid), usize>>,
    /// Per-address limits of `/worker/*` (SPEC §20).
    pub limiter: RateLimiter,
    /// Token lookups of `/worker/ws` in flight (SPEC §20).
    pub ws_auth: Arc<Semaphore>,
    /// Calls of trigger URLs in flight (SPEC §20, [`crate::triggers::HOOK_PERMITS`]).
    pub trigger_hooks: Arc<Semaphore>,
    /// Session -> the last sign of life of its turn: an event from the worker, or the moment
    /// the watchdog first saw the session `running` (SPEC §17.3, [`crate::watchdog`]).
    pub turn_activity: Mutex<HashMap<Uuid, Instant>>,
    /// Worker -> the last push on one of its own requests (SPEC §10.2, §20: one per 10 s).
    pub worker_pushes: Mutex<HashMap<Uuid, Instant>>,
    /// Sessions whose title the hub has started to derive in this process ([`crate::titles`]).
    pub titling: Mutex<std::collections::HashSet<Uuid>>,
    /// The clock of the hub cron ([`crate::schedules`]); tests set it.
    pub clock: crate::schedules::Clock,
    /// The caps of the MCP surface and of worker uploads (SPEC §20).
    pub budget: Budget,
    /// Searches running at once (SPEC §15, §20).
    pub searches: Arc<Semaphore>,
    /// Published files being streamed at once, each on a blocking thread
    /// ([`crate::publish::MAX_STREAMS`], SPEC §12, §20).
    pub publish_streams: Arc<Semaphore>,
    /// Worker -> the moves the owner allowed whose result the previous hub process did not
    /// store, found on start and carried out once that worker says `hello` ([`crate::moves`]).
    pub left_moves: Mutex<HashMap<Uuid, Vec<crate::db::PendingRow>>>,
    /// The moves of sessions to another worker under way or failed, by session
    /// ([`crate::transfers`]); in memory only.
    pub moving: Mutex<HashMap<Uuid, crate::transfers::Slot>>,
    /// The sessions started ahead for open New session windows, by owner; in memory only.
    pub prepared: crate::prepared::PreparedSessions,
    /// (Worker, runtime) -> the usage limits of the worker's account on that runtime as it last
    /// reported them (`worker.limits`, SPEC §5.4), and when; in memory: the next turn on the
    /// worker reports them again.
    pub limits: Mutex<LimitsByRuntime>,
    /// `(what, owner)` -> a lock held while a cap is counted and the row it counts is
    /// written ([`AppState::owner_lock`]); `("room", room)` -> a room's ([`crate::rooms::lock`]).
    owner_locks: Mutex<HashMap<(&'static str, Uuid), OwnerLock>>,
    /// The text of the answer and of the thinking being written ([`AppState::live_text`]).
    live: Mutex<LiveText>,
    /// Session -> its latest `subagents.live`, unless that list was empty, and when it came
    /// ([`AppState::live_agents`]).
    live_agents: Mutex<HashMap<Uuid, (Value, Instant)>>,
    /// Session -> its latest `tokens.rate`, unless it was 0 ([`AppState::token_rate`]).
    token_rates: Mutex<HashMap<Uuid, u32>>,
    /// Session -> the calls its agent runs in the foreground, as its worker last reported
    /// them (`session.state.foreground_calls`), unless none ([`AppState::foreground_calls`]).
    foreground_calls: Mutex<HashMap<Uuid, Vec<String>>>,
    /// Sessions whose agent's subagents and background tasks all have their long-run notes off,
    /// as their worker last reported it (`session.state.background_quiet`)
    /// ([`AppState::background_quiet`]).
    background_quiet: Mutex<std::collections::HashSet<Uuid>>,
    /// Session -> what its agent waits on, as its worker last reported it
    /// (`session.state.activity`), until the turn ends ([`AppState::activity`]).
    activity: Mutex<HashMap<Uuid, hqc_proto::frame::Activity>>,
    /// Session -> where its agent works when that is not the session's work directory, as its
    /// worker last reported it (`session.state.agent_cwd`), while the agent runs
    /// ([`AppState::agent_cwd`]).
    agent_cwd: Mutex<HashMap<Uuid, String>>,
    /// Session -> what its agent offers for its model and thinking level, as its worker last
    /// reported it (`session.state.agent_options`, SPEC 0.281), while the agent runs
    /// ([`AppState::agent_options`]).
    agent_options: Mutex<HashMap<Uuid, Vec<hqc_proto::frame::AgentOption>>>,
    /// The MCP sessions open to the owners' remote MCP servers and the relay requests in
    /// flight (SPEC 0.235).
    pub mcp_upstream: crate::mcp_servers::Upstreams,
    /// Live card -> the values its script last sent, in memory only (SPEC 0.313,
    /// [`crate::cards`]).
    pub cards: Mutex<HashMap<Uuid, crate::cards::Slot>>,
    /// Sessions armed or disarmed since their agent's process started: it ends at the session's
    /// next quiet, so that the next start carries `trigger` ([`crate::triggers`]). In memory
    /// only.
    pub trigger_restarts: Mutex<std::collections::HashSet<Uuid>>,
    /// Sessions whose trigger a step looks at now -> another step was asked for meanwhile: one
    /// step per session at a time ([`crate::triggers::settle`]).
    pub trigger_steps: Mutex<HashMap<Uuid, bool>>,
}

/// A session's `agent.delta` text since its last `agent.message` or `status` other than
/// `running`, so a client that subscribes mid-answer sees all of it (SPEC §6); the deltas of
/// the thinking make a text of their own, which its `agent.thinking` ends too. Deltas are
/// numbered across sessions: a subscription skips the ones its copy of the text holds.
#[derive(Default)]
struct LiveText {
    next: u64,
    /// (Session, thinking) -> the first delta of the text (its envelope for the copy) and the
    /// text; `None` once the text outgrew [`MAX_LIVE_TEXT`].
    texts: HashMap<(Uuid, bool), Option<(Value, String)>>,
}

impl LiveText {
    /// The session's text and its thinking are done.
    fn end(&mut self, session_id: Uuid) {
        self.texts.remove(&(session_id, false));
        self.texts.remove(&(session_id, true));
    }
}

/// Over this, a subscription mid-answer gets only the deltas after it, as before.
const MAX_LIVE_TEXT: usize = 512 * 1024;
/// The characters of [`Activity::Writing`](hqc_proto::frame::Activity)'s `tool` kept (SPEC §20).
const MAX_ACTIVITY_TOOL: usize = 200;

impl Deref for AppState {
    type Target = Inner;
    fn deref(&self) -> &Inner {
        &self.0
    }
}

/// What client connections need to hear about.
#[derive(Debug)]
pub enum Notice {
    /// A stored event, as clients get it.
    Event {
        session_id: Uuid,
        seq: i64,
        event: Value,
    },
    /// A stored event sent again with a field the hub adds for clients, now known
    /// (`reply_delivered_at`, SPEC §6): only to subscriptions that already had it.
    Resent {
        session_id: Uuid,
        seq: i64,
        event: Value,
    },
    /// An `agent.delta`, numbered for [`AppState::live_text`].
    Delta {
        session_id: Uuid,
        at: u64,
        event: Value,
    },
    /// A transport-only event of the session, sent to its subscribers as it is: a
    /// `subagents.live` ([`AppState::live_agents`]) or a `schedules.live`
    /// ([`crate::schedules::changed`]).
    Live { session_id: Uuid, event: Value },
    /// `delivery` of an input changed (SPEC §3 Event).
    Delivery {
        session_id: Uuid,
        event_id: Uuid,
        seq: i64,
        delivery: String,
        delivered_at: Option<chrono::DateTime<chrono::Utc>>,
        /// The input went into the turn already running (SPEC §17.2).
        joined: bool,
        /// `payload.joined_after` of the message, set on a joined or a quiet one (SPEC §6).
        joined_after: Option<i64>,
        /// The input was written into the agent's history without a turn, at a Stop (SPEC
        /// 0.231).
        quiet: bool,
    },
    /// Something that feeds `state`, `queue_len` or unread changed (SPEC §6 `subscribe_summary`).
    SessionChanged { session_id: Uuid },
    /// An open request of the user's sessions, or an `hqc_ask` between them, opened or
    /// closed (SPEC §6 `requests`).
    RequestsChanged { owner_id: Uuid },
    /// A live card of the user's started or ended (SPEC 0.313 `cards`).
    CardsChanged { owner_id: Uuid },
    /// The values of live card `card_id` changed: the keys, never the values, so a client reads
    /// the latest ones when it sends (SPEC 0.313 `card.state`).
    CardValues {
        card_id: Uuid,
        owner_id: Uuid,
        keys: Vec<String>,
        full: bool,
    },
}

impl AppState {
    pub fn new(db: PgPool, config: Config, push: Arc<dyn PushSender>) -> Self {
        let apns = match crate::apns::from_config(&config) {
            Ok(a) => a,
            Err(e) => {
                tracing::error!(error = %e, "HQC_APNS_*: Apple push disabled");
                None
            }
        };
        Self::with_apns(db, config, push, apns)
    }

    /// As [`AppState::new`] with the Apple push sender given (tests pass a fake).
    pub fn with_apns(
        db: PgPool,
        config: Config,
        push: Arc<dyn PushSender>,
        apns: Option<Arc<dyn crate::apns::ApnsSender>>,
    ) -> Self {
        let fcm = match crate::fcm::from_config(&config) {
            Ok(f) => f,
            Err(e) => {
                tracing::error!(error = %e, "HQC_FCM_*: Android push disabled");
                None
            }
        };
        Self::with_senders(db, config, push, apns, fcm)
    }

    /// As [`AppState::with_apns`] with the FCM sender given too (tests pass a fake).
    pub fn with_senders(
        db: PgPool,
        config: Config,
        push: Arc<dyn PushSender>,
        apns: Option<Arc<dyn crate::apns::ApnsSender>>,
        fcm: Option<Arc<dyn crate::fcm::FcmSender>>,
    ) -> Self {
        let auth = Auth::from_config(&config.auth);
        let (bus, _) = broadcast::channel(1024);
        AppState(Arc::new(Inner {
            db,
            auth,
            workers: WorkerRegistry::default(),
            bus,
            push,
            apns,
            fcm,
            native_codes: Mutex::new(HashMap::new()),
            shared_secrets: Mutex::new(HashMap::new()),
            prices: Default::default(),
            watchers: Mutex::new(HashMap::new()),
            native_watchers: Mutex::new(HashMap::new()),
            limiter: RateLimiter::default(),
            ws_auth: Arc::new(Semaphore::new(config.limits.ws_auth_concurrency)),
            trigger_hooks: Arc::new(Semaphore::new(crate::triggers::HOOK_PERMITS)),
            turn_activity: Mutex::new(HashMap::new()),
            worker_pushes: Mutex::new(HashMap::new()),
            titling: Mutex::new(Default::default()),
            clock: Default::default(),
            budget: Budget::default(),
            searches: Arc::new(Semaphore::new(config.limits.search_concurrency)),
            publish_streams: Arc::new(Semaphore::new(crate::publish::MAX_STREAMS)),
            left_moves: Mutex::new(HashMap::new()),
            moving: Mutex::new(HashMap::new()),
            prepared: Default::default(),
            limits: Mutex::new(HashMap::new()),
            owner_locks: Mutex::new(HashMap::new()),
            live: Mutex::default(),
            live_agents: Mutex::default(),
            token_rates: Mutex::default(),
            foreground_calls: Mutex::default(),
            background_quiet: Mutex::default(),
            activity: Mutex::default(),
            agent_cwd: Mutex::default(),
            agent_options: Mutex::default(),
            mcp_upstream: Default::default(),
            cards: Mutex::default(),
            trigger_restarts: Mutex::default(),
            trigger_steps: Mutex::default(),
            config,
        }))
    }

    /// Serializes the creations of `what` (spawned sessions, schedules) of one owner, so that
    /// a cap counted before an insert (schedules) holds for parallel calls (SPEC §20) and a call
    /// repeated in parallel creates once (spawned sessions). The hub is one process (SPEC §2),
    /// so a lock in memory is enough. Rooms take theirs here too, keyed by the room
    /// ([`crate::rooms::lock`]).
    pub async fn owner_lock(
        &self,
        what: &'static str,
        owner: Uuid,
    ) -> tokio::sync::OwnedMutexGuard<()> {
        let m = self
            .owner_locks
            .lock()
            .unwrap()
            .entry((what, owner))
            .or_default()
            .clone();
        m.lock_owned().await
    }

    pub fn notify(&self, n: Notice) {
        // No receivers is fine: nobody is watching.
        let _ = self.bus.send(Arc::new(n));
    }

    /// Fan an `agent.delta` out to clients and add it to the session's text, or to its
    /// thinking; one with `reset` (the runtime abandoned the attempt that wrote it, SPEC §4)
    /// drops the text and the thinking instead. Under the lock of the text, so the bus carries
    /// deltas in the order of their numbers.
    pub fn delta(&self, session_id: Uuid, event: Value, text: &str, reset: bool, thinking: bool) {
        let mut live = self.live.lock().unwrap();
        let at = live.next;
        live.next += 1;
        if reset {
            live.end(session_id);
        } else {
            let slot = live
                .texts
                .entry((session_id, thinking))
                .or_insert_with(|| Some((event.clone(), String::new())));
            if let Some((_, t)) = slot {
                if t.len() + text.len() > MAX_LIVE_TEXT {
                    *slot = None;
                } else {
                    t.push_str(text);
                }
            }
        }
        self.notify(Notice::Delta {
            session_id,
            at,
            event,
        });
    }

    /// The session's answer was stored or its turn ended: the text is done, and so is the
    /// thinking. Called before the event is stored, so that a subscription that missed the
    /// event in its backfill cannot get a copy of the text after it.
    pub fn end_live_text(&self, session_id: Uuid) {
        self.live.lock().unwrap().end(session_id);
    }

    /// The session's thinking was stored: its text is done. Called before the event is
    /// stored, as [`AppState::end_live_text`].
    pub fn end_live_thinking(&self, session_id: Uuid) {
        self.live.lock().unwrap().texts.remove(&(session_id, true));
    }

    /// The session's answer or thinking is being written: a delta of it came and its text is
    /// not done yet (also once it outgrew the copy).
    pub fn text_open(&self, session_id: Uuid) -> bool {
        let live = self.live.lock().unwrap();
        live.texts.contains_key(&(session_id, false))
            || live.texts.contains_key(&(session_id, true))
    }

    /// The session's thinking and its text, each as one `agent.delta` (none for one there is
    /// not), and the number of the first delta not in them.
    pub fn live_text(&self, session_id: Uuid) -> (Vec<Value>, u64) {
        let live = self.live.lock().unwrap();
        let mut copies = Vec::new();
        for thinking in [true, false] {
            if let Some(Some((envelope, text))) = live.texts.get(&(session_id, thinking)) {
                if text.is_empty() {
                    continue;
                }
                let mut ev = envelope.clone();
                ev["payload"] = serde_json::json!({ "text": text });
                if thinking {
                    ev["payload"]["thinking"] = true.into();
                }
                copies.push(ev);
            }
        }
        (copies, live.next)
    }

    /// Fan a `subagents.live` out to clients and keep it as the session's list, or drop the
    /// list when it is `empty`. Under the lock of the lists, so the last one on the bus is the
    /// one kept.
    pub fn live_agents_changed(&self, session_id: Uuid, event: Value, empty: bool) {
        let mut lists = self.live_agents.lock().unwrap();
        if empty {
            lists.remove(&session_id);
        } else {
            lists.insert(session_id, (event.clone(), Instant::now()));
        }
        self.notify(Notice::Live { session_id, event });
    }

    /// The session's agent runs nothing any more, though no empty list from the worker may say
    /// so (SPEC §4): its worker restarted, its `session.state` says it stopped, or it was
    /// deleted. A kept list is dropped and the session's subscribers get an empty
    /// `subagents.live`, as from the worker.
    /// The session's kept `subagents.live` payload, if any (the work its agent runs or armed).
    pub fn live_agents_of(&self, session_id: Uuid) -> Option<Value> {
        let lists = self.live_agents.lock().unwrap();
        lists.get(&session_id).map(|(e, _)| e["payload"].clone())
    }

    /// Sessions with a kept `subagents.live` list.
    pub fn sessions_with_live_agents(&self) -> Vec<Uuid> {
        self.live_agents.lock().unwrap().keys().copied().collect()
    }

    pub fn drop_live_agents(&self, session_id: Uuid) {
        let mut lists = self.live_agents.lock().unwrap();
        if lists.remove(&session_id).is_some() {
            self.notify(Notice::Live {
                session_id,
                event: no_live_agents(session_id),
            });
        }
    }

    /// The session's agent is alive and runs no subagent and no background task (its
    /// `session.state` counts neither, SPEC §4): what its worker lists beside them stays
    /// until the worker says otherwise, that is the wakeups and the cron jobs the agent
    /// armed, which wait for their time while it is idle; the rest of the kept list goes, as
    /// in [`AppState::drop_live_agents`], with the rows that stay counted to now.
    pub fn drop_ended_live_agents(&self, session_id: Uuid) {
        let mut lists = self.live_agents.lock().unwrap();
        let Some((event, at)) = lists.get(&session_id) else {
            return;
        };
        let mut event = aged(event.clone(), at.elapsed());
        let Some(agents) = event
            .get_mut("payload")
            .and_then(|p| p.get_mut("agents"))
            .and_then(Value::as_array_mut)
        else {
            return;
        };
        let before = agents.len();
        agents.retain(|a| {
            matches!(
                a.get("kind").and_then(Value::as_str),
                Some("wakeup" | "cron")
            )
        });
        if agents.len() == before {
            return;
        }
        if agents.is_empty() {
            lists.remove(&session_id);
            event = no_live_agents(session_id);
        } else {
            lists.insert(session_id, (event.clone(), Instant::now()));
        }
        self.notify(Notice::Live { session_id, event });
    }

    /// The session's latest `subagents.live`, unless it was empty, its run times counted now.
    pub fn live_agents(&self, session_id: Uuid) -> Option<Value> {
        let lists = self.live_agents.lock().unwrap();
        let (event, at) = lists.get(&session_id)?;
        Some(aged(event.clone(), at.elapsed()))
    }

    /// Keep a `tokens.rate` as the session's rate, or drop the rate at 0; whether it changed.
    pub fn token_rate_changed(&self, session_id: Uuid, output_per_s: u32) -> bool {
        let mut rates = self.token_rates.lock().unwrap();
        let before = if output_per_s == 0 {
            rates.remove(&session_id)
        } else {
            rates.insert(session_id, output_per_s)
        };
        before.unwrap_or(0) != output_per_s
    }

    /// The session's latest `tokens.rate`, 0 without one.
    pub fn token_rate(&self, session_id: Uuid) -> u32 {
        let rates = self.token_rates.lock().unwrap();
        rates.get(&session_id).copied().unwrap_or(0)
    }

    /// The session's foreground calls as its worker reported them in `session.state`; an
    /// empty list drops them. In memory: a worker that comes back reports them again.
    pub fn set_foreground_calls(&self, session_id: Uuid, calls: Vec<String>) {
        let mut all = self.foreground_calls.lock().unwrap();
        if calls.is_empty() {
            all.remove(&session_id);
        } else {
            all.insert(session_id, calls);
        }
    }

    /// The session's agent runs no foreground call any more: its process stopped, its worker
    /// restarted, or the session was deleted.
    pub fn drop_foreground_calls(&self, session_id: Uuid) {
        self.foreground_calls.lock().unwrap().remove(&session_id);
    }

    /// The session's work has all its long-run notes off, as its worker reported it in
    /// `session.state`. In memory: a worker that comes back reports it again.
    pub fn set_background_quiet(&self, session_id: Uuid, quiet: bool) {
        let mut all = self.background_quiet.lock().unwrap();
        if quiet {
            all.insert(session_id);
        } else {
            all.remove(&session_id);
        }
    }

    /// The session's agent runs no background work any more: its process stopped, its worker
    /// restarted, or the session was deleted.
    pub fn drop_background_quiet(&self, session_id: Uuid) {
        self.set_background_quiet(session_id, false);
    }

    /// Whether the session's background work has all its long-run notes off.
    pub fn background_quiet(&self, session_id: Uuid) -> bool {
        self.background_quiet.lock().unwrap().contains(&session_id)
    }

    /// The calls the session's agent runs in the foreground now, by `call_id`.
    pub fn foreground_calls(&self, session_id: Uuid) -> Vec<String> {
        self.foreground_calls
            .lock()
            .unwrap()
            .get(&session_id)
            .cloned()
            .unwrap_or_default()
    }

    /// The session's activity as its worker reported it in `session.state`; none drops it. In
    /// memory: a worker that comes back reports it again.
    pub fn set_activity(&self, session_id: Uuid, activity: Option<hqc_proto::frame::Activity>) {
        use hqc_proto::frame::Activity;
        let mut all = self.activity.lock().unwrap();
        match activity {
            // A kind this hub does not know (a newer worker's) is none to its clients.
            None | Some(Activity::Unknown) => all.remove(&session_id),
            Some(Activity::Writing {
                tool,
                estimated_tokens,
            }) => all.insert(
                session_id,
                Activity::Writing {
                    tool: tool.chars().take(MAX_ACTIVITY_TOOL).collect(),
                    estimated_tokens,
                },
            ),
            Some(a) => all.insert(session_id, a),
        };
    }

    /// The session's agent waits on nothing any more: its turn ended, its process stopped,
    /// its worker went or said `hello` again, or the session was deleted. Whether it did.
    pub fn drop_activity(&self, session_id: Uuid) -> bool {
        self.activity.lock().unwrap().remove(&session_id).is_some()
    }

    /// Where the session's agent works as its worker reported it in `session.state`; none
    /// drops it. In memory: a worker that comes back reports it again. Whether it changed.
    pub fn set_agent_cwd(&self, session_id: Uuid, cwd: Option<String>) -> bool {
        let mut all = self.agent_cwd.lock().unwrap();
        match cwd {
            Some(c) => all.insert(session_id, c.clone()).as_ref() != Some(&c),
            None => all.remove(&session_id).is_some(),
        }
    }

    /// What the session's agent offers for its model and thinking level as its worker reported
    /// it in `session.state`; empty drops it. In memory, like [`AppState::set_agent_cwd`].
    /// Whether it changed.
    pub fn set_agent_options(
        &self,
        session_id: Uuid,
        options: Vec<hqc_proto::frame::AgentOption>,
    ) -> bool {
        let mut all = self.agent_options.lock().unwrap();
        if options.is_empty() {
            return all.remove(&session_id).is_some();
        }
        all.insert(session_id, options.clone()).as_ref() != Some(&options)
    }

    /// What the session's agent offers for its model and thinking level now.
    pub fn agent_options(&self, session_id: Uuid) -> Vec<hqc_proto::frame::AgentOption> {
        self.agent_options
            .lock()
            .unwrap()
            .get(&session_id)
            .cloned()
            .unwrap_or_default()
    }

    /// Where the session's agent works now, when that is not the session's work directory.
    pub fn agent_cwd(&self, session_id: Uuid) -> Option<String> {
        self.agent_cwd.lock().unwrap().get(&session_id).cloned()
    }

    /// What the session's agent waits on now.
    pub fn activity(&self, session_id: Uuid) -> Option<hqc_proto::frame::Activity> {
        self.activity.lock().unwrap().get(&session_id).cloned()
    }

    /// The worker sent something for the session (any event, `agent.delta` included).
    pub fn worker_activity(&self, session_id: Uuid) {
        self.turn_activity
            .lock()
            .unwrap()
            .insert(session_id, Instant::now());
    }

    pub fn session_changed(&self, session_id: Uuid) {
        self.notify(Notice::SessionChanged { session_id });
    }

    pub fn requests_changed(&self, owner_id: Uuid) {
        self.notify(Notice::RequestsChanged { owner_id });
    }

    pub fn is_watching(&self, user: Uuid, session: Uuid) -> bool {
        self.watchers
            .lock()
            .unwrap()
            .get(&(user, session))
            .is_some_and(|n| *n > 0)
    }

    /// A native app of the user has the session open now (SPEC §16).
    pub fn is_watching_in_native_app(&self, user: Uuid, session: Uuid) -> bool {
        self.native_watchers
            .lock()
            .unwrap()
            .get(&(user, session))
            .is_some_and(|n| *n > 0)
    }

    /// A socket subscribes to (`on`) or leaves a session; `native`: the native app's socket.
    pub fn watch(&self, user: Uuid, session: Uuid, on: bool, native: bool) {
        let count = |m: &Mutex<HashMap<(Uuid, Uuid), usize>>| {
            let mut w = m.lock().unwrap();
            let n = w.entry((user, session)).or_insert(0);
            if on {
                *n += 1;
            } else {
                *n = n.saturating_sub(1);
                if *n == 0 {
                    w.remove(&(user, session));
                }
            }
        };
        count(&self.watchers);
        if native {
            count(&self.native_watchers);
        }
    }
}

/// A transport-only event of the session, `kind` its type, as the hub makes it.
pub fn transport_event(session_id: Uuid, kind: &str, payload: Value) -> Value {
    serde_json::json!({
        "session_id": session_id,
        "event_id": crate::db::new_id(),
        "ts": chrono::Utc::now(),
        "author": {"kind": "agent", "id": session_id},
        "type": kind,
        "payload": payload,
    })
}

/// An empty `subagents.live` of the session, as its worker sends one when the agent stops.
pub fn no_live_agents(session_id: Uuid) -> Value {
    transport_event(
        session_id,
        "subagents.live",
        serde_json::json!({"agents": []}),
    )
}

/// `event`, a `subagents.live`, with `age` added to the `duration_ms` of each subagent and of
/// each running agent of a Workflow, and taken off the `due_in_ms` of each timer.
fn aged(mut event: Value, age: std::time::Duration) -> Value {
    let age = u64::try_from(age.as_millis()).unwrap_or(u64::MAX);
    let agents = event
        .get_mut("payload")
        .and_then(|p| p.get_mut("agents"))
        .and_then(Value::as_array_mut);
    for a in agents.into_iter().flatten() {
        if let Some(d) = a.get("duration_ms").and_then(Value::as_u64) {
            a["duration_ms"] = d.saturating_add(age).into();
        }
        if let Some(d) = a.get("due_in_ms").and_then(Value::as_u64) {
            a["due_in_ms"] = d.saturating_sub(age).into();
        }
        let running = a
            .get_mut("workflow")
            .and_then(|w| w.get_mut("agents"))
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
            .filter(|g| g["state"] == "running");
        for g in running {
            if let Some(d) = g.get("duration_ms").and_then(Value::as_u64) {
                g["duration_ms"] = d.saturating_add(age).into();
            }
        }
    }
    event
}

/// Connected workers by id; at most one live connection per worker.
#[derive(Default)]
pub struct WorkerRegistry {
    inner: Mutex<HashMap<Uuid, Arc<WorkerConn>>>,
}

impl WorkerRegistry {
    pub fn get(&self, worker_id: Uuid) -> Option<Arc<WorkerConn>> {
        self.inner.lock().unwrap().get(&worker_id).cloned()
    }

    pub fn is_online(&self, worker_id: Uuid) -> bool {
        self.inner.lock().unwrap().contains_key(&worker_id)
    }

    /// Register a connection, returning the one it replaces.
    pub fn insert(&self, conn: Arc<WorkerConn>) -> Option<Arc<WorkerConn>> {
        self.inner.lock().unwrap().insert(conn.worker_id, conn)
    }

    /// Remove the connection only if it is still the registered one.
    pub fn remove(&self, worker_id: Uuid, conn_id: Uuid) -> bool {
        let mut m = self.inner.lock().unwrap();
        if m.get(&worker_id).is_some_and(|c| c.conn_id == conn_id) {
            m.remove(&worker_id);
            true
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The copy a subscription gets counts the time since the list came; a run time at the
    /// top of the range stays there, and a timer that came due stays at 0.
    #[test]
    fn a_kept_list_ages() {
        let event = json!({"type": "subagents.live", "payload": {"agents": [
            {"task_id": "a", "description": "A", "duration_ms": 120_000},
            {"task_id": "b", "description": "B", "duration_ms": u64::MAX},
            {"task_id": "w", "description": "W", "duration_ms": 30_000, "kind": "wakeup",
             "due_in_ms": 500_000},
            {"task_id": "c", "description": "C", "duration_ms": 30_000, "kind": "cron",
             "due_in_ms": 100_000},
            {"task_id": "f", "description": "F", "duration_ms": 30_000, "kind": "workflow",
             "workflow": {"phases": [], "agents": [
                {"label": "one", "state": "done", "duration_ms": 1_000},
                {"label": "two", "state": "running", "duration_ms": 2_000},
             ]}},
        ]}});
        let got = aged(event, std::time::Duration::from_secs(480));
        assert_eq!(got["payload"]["agents"][0]["duration_ms"], 600_000);
        assert_eq!(got["payload"]["agents"][1]["duration_ms"], u64::MAX);
        assert_eq!(got["payload"]["agents"][0]["description"], "A");
        assert!(got["payload"]["agents"][0].get("due_in_ms").is_none());
        assert_eq!(got["payload"]["agents"][2]["due_in_ms"], 20_000);
        assert_eq!(got["payload"]["agents"][3]["due_in_ms"], 0);
        let flow = &got["payload"]["agents"][4]["workflow"]["agents"];
        assert_eq!(flow[0]["duration_ms"], 1_000);
        assert_eq!(flow[1]["duration_ms"], 482_000);
    }
}
