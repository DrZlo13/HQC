//! Live cards on the worker (SPEC 0.313): a script the agent asked for runs here, outside the
//! agent's process, and keeps a card in the chat up to date.
//!
//! One [`Cards`] per worker lives in the [`HubLink`], like [`crate::claude_auth::Logins`] in the
//! supervisor: the MCP daemon starts a card ([`Cards::start`]), the supervisor forwards the hub's
//! `card.press` and `card.stop` and stops them all with the worker, and the connection takes the
//! card's values ([`Cards::take_frames`]) and tells it what the hub made of its first event.
//!
//! The script. `sh -c <command>` in the session's folder, in a process group of its own, with the
//! environment of the folder, an ssh-agent of its own when that environment has keys, and the
//! channel: file descriptor 3 is where it writes lines of JSON, `{"set": {key: value}}`, and 4 is
//! where it reads the ids of the buttons pressed. Its stdin is `/dev/null`, its stdout is dropped,
//! the last [`MAX_TAIL`] bytes of its stderr are the card's error tail. The worker's ends of the
//! channel are close-on-exec; the script's are blocking, so a `read <&4` waits.
//!
//! Values. The worker holds the current value of every key ([`Values`]). A line that is no JSON, a
//! value over [`MAX_VALUE`] bytes or values over [`MAX_VALUES`] together are dropped whole and
//! named in the error tail. Updates go to the hub as `card.state` at most five times a second a
//! card, the last value of each key, read when the frame is sent: the connection asks only when
//! its queue of direct frames is empty, so a slow link keeps the latest state and not a queue, and
//! the other sessions' frames are not held up behind it. Nothing is sent before the hub acked the
//! card's stored `card` event with a number; an ack without one, a refusal or a drop of that event
//! ends the script and forgets the card.
//!
//! The end. When `sh` exits the worker reads descriptor 3 to its end for at most [`DRAIN`], then
//! signals the group (SIGTERM, SIGKILL after [`KILL_GRACE`]): what `sh` left behind does not
//! outlive the card. The state is by its exit code, but for a stop that was asked for (`stopped`)
//! and the worker's own stop (`lost`). The result is a stored `card.ended`.

use std::collections::{BTreeSet, HashMap};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

use anyhow::Context;
use hqc_proto::event::{Author, CardState, EventKind};
use hqc_proto::frame::{McpError, WorkerFrame};
use hqc_proto::mcp::error_code;
use serde_json::{Map, Value};
use tokio::io::AsyncReadExt;
use tokio::net::unix::pipe;
use tokio::sync::{mpsc, Notify};
use tokio::task::JoinHandle;
use tokio::time::Instant;
use uuid::Uuid;

use crate::adapter::claude_code::KILL_GRACE;
use crate::adapter::new_event;
use crate::config::Environment;
use crate::link::HubLink;

/// The largest value of one key, in bytes of its JSON.
pub const MAX_VALUE: usize = hqc_proto::event::CARD_MAX_VALUE;
/// The largest of all values of a card together, in bytes of their JSON.
pub const MAX_VALUES: usize = hqc_proto::event::CARD_MAX_VALUES;
/// The longest line of descriptor 3: one line may carry values up to [`MAX_VALUES`]; a longer one
/// is skipped to its end without being held.
pub const MAX_LINE: usize = MAX_VALUES;
/// How much of the script's stderr is kept.
pub const MAX_TAIL: usize = 4096;
/// A WebSocket message over this breaks the hub's connection (SPEC §20): a larger frame is not sent.
pub const MAX_FRAME: usize = 1024 * 1024;
/// The least time between two `card.state` frames of one card.
pub const MIN_GAP: Duration = Duration::from_millis(200);
/// How long the worker reads descriptor 3 after `sh` has exited.
pub const DRAIN: Duration = Duration::from_secs(1);
/// How often the end of a group of processes is looked at.
const POLL_GROUP: Duration = Duration::from_millis(50);

/// What the worker needs to run a card besides the session's own settings.
pub struct CardEnv {
    /// The key store and the folder of the agents' sockets: the script's ssh-agent.
    pub ssh: crate::ssh::Store,
    /// The folder with the `hqc-card` link, first in the script's `PATH`.
    pub bin_dir: PathBuf,
    /// The worker's start: the script lives and dies with it.
    pub boot_id: Uuid,
}

/// A card to start, as the hub allowed it.
pub struct Launch {
    pub session_id: Uuid,
    pub card_id: Uuid,
    /// The `hqc_card` call.
    pub request_id: String,
    pub title: String,
    pub command: String,
    /// The card's page, the hub's wrapped document.
    pub artifact_id: Uuid,
    pub workdir: PathBuf,
    pub environment: Arc<Environment>,
    /// The session runs on a model provider: the worker's own Anthropic credentials are not in
    /// the script's environment, as they are not in its agent's.
    pub provider: bool,
}

/// What a line of the channel was refused for; its words go to the card's error tail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reject {
    /// One value over [`MAX_VALUE`].
    ValueTooLarge,
    /// The values of the card, with this line's, over [`MAX_VALUES`] (or a line over [`MAX_LINE`]).
    ValuesTooLarge,
    /// Not a JSON object with a `set` object.
    Bad,
}

impl Reject {
    pub fn message(self) -> &'static str {
        match self {
            Reject::ValueTooLarge => "hqc: value too large",
            Reject::ValuesTooLarge => "hqc: values too large",
            Reject::Bad => "hqc: bad channel line",
        }
    }
}

/// A line of descriptor 3, or a line that was too long to be held.
#[derive(Debug, PartialEq, Eq)]
pub enum Line {
    Text(Vec<u8>),
    TooLong,
}

/// Cuts the bytes of descriptor 3 into lines. A line over [`MAX_LINE`] is reported once and then
/// skipped to its `\n` without being kept, so that `cat file >&3` of a file with no line breaks
/// does not grow the worker's memory.
#[derive(Default)]
pub struct Lines {
    buf: Vec<u8>,
    skipping: bool,
}

impl Lines {
    pub fn feed(&mut self, data: &[u8], out: &mut Vec<Line>) {
        for chunk in data.split_inclusive(|b| *b == b'\n') {
            let (body, ended) = match chunk.split_last() {
                Some((b'\n', body)) => (body, true),
                _ => (chunk, false),
            };
            if self.skipping {
                self.skipping = !ended;
                continue;
            }
            if self.buf.len() + body.len() > MAX_LINE {
                self.buf.clear();
                self.skipping = !ended;
                out.push(Line::TooLong);
                continue;
            }
            self.buf.extend_from_slice(body);
            if ended {
                out.push(Line::Text(std::mem::take(&mut self.buf)));
            }
        }
    }

    /// The descriptor ended: a last line without its `\n` is a line too.
    pub fn finish(&mut self, out: &mut Vec<Line>) {
        if !self.skipping && !self.buf.is_empty() {
            out.push(Line::Text(std::mem::take(&mut self.buf)));
        }
        self.skipping = false;
    }
}

/// The current values of a card, with the size of each entry (`"key":value,`) in bytes of JSON.
#[derive(Default, Debug, Clone)]
pub struct Values {
    map: Map<String, Value>,
    sizes: HashMap<String, usize>,
    total: usize,
}

impl Values {
    pub fn get(&self) -> &Map<String, Value> {
        &self.map
    }

    /// Applies one line `{"set": {...}}`: the keys it changed, or why it is refused (and nothing
    /// is changed). `null` deletes a key. The sizes are those of the JSON the frame is built from:
    /// an entry counts its key too, so many small keys reach the limit like a few large values.
    pub fn apply(&mut self, line: &[u8]) -> Result<Vec<String>, Reject> {
        let Ok(Value::Object(mut top)) = serde_json::from_slice::<Value>(line) else {
            return Err(Reject::Bad);
        };
        let Some(Value::Object(set)) = top.remove("set") else {
            return Err(Reject::Bad);
        };
        let mut sizes = Vec::with_capacity(set.len());
        for (k, v) in &set {
            let value = if v.is_null() { 0 } else { json_len(v) };
            if value > MAX_VALUE {
                return Err(Reject::ValueTooLarge);
            }
            // `"key":value,`
            let n = if v.is_null() {
                0
            } else {
                json_len(&Value::String(k.clone())).saturating_add(value) + 2
            };
            sizes.push((k.clone(), n));
        }
        let total = sizes.iter().fold(self.total, |t, (k, n)| {
            (t - self.sizes.get(k).copied().unwrap_or(0)).saturating_add(*n)
        });
        if total > MAX_VALUES {
            return Err(Reject::ValuesTooLarge);
        }
        self.total = total;
        for (k, n) in sizes {
            if n == 0 {
                self.sizes.remove(&k);
            } else {
                self.sizes.insert(k, n);
            }
        }
        let mut changed = Vec::with_capacity(set.len());
        for (k, v) in set {
            if v.is_null() {
                self.map.remove(&k);
            } else {
                self.map.insert(k.clone(), v);
            }
            changed.push(k);
        }
        Ok(changed)
    }
}

/// The bytes of `v` as JSON, the way a frame carries it.
fn json_len(v: &Value) -> usize {
    serde_json::to_vec(v).map_or(usize::MAX, |b| b.len())
}

/// The last [`MAX_TAIL`] bytes of the script's stderr and of the worker's own notes.
#[derive(Default, Debug, Clone)]
pub struct Tail(Vec<u8>);

impl Tail {
    pub fn push(&mut self, bytes: &[u8]) {
        self.0.extend_from_slice(bytes);
        if self.0.len() > MAX_TAIL {
            let cut = self.0.len() - MAX_TAIL;
            self.0.drain(..cut);
        }
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The tail as text; a character cut at its start is left out.
    pub fn text(&self) -> String {
        let skip = self
            .0
            .iter()
            .take_while(|b| (**b & 0xC0) == 0x80)
            .count()
            .min(3);
        String::from_utf8_lossy(&self.0[skip..]).into_owned()
    }
}

/// What the card's task is told.
#[derive(Debug)]
enum Ctl {
    /// The owner pressed a button.
    Press(String),
    Stop(Why),
}

/// Why a card's script is stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Why {
    /// The owner's ■, a replacement, an archive: `stopped`.
    Requested,
    /// The worker stops: `lost`.
    Lost,
    /// The hub took no card: the script ends and the card is forgotten, nothing is written.
    Refused,
}

/// What [`Cards::admission`] says of a card about to start.
#[derive(Debug, PartialEq, Eq)]
enum Admission {
    Free,
    /// It runs already: not started again.
    Runs,
    /// The worker is stopping.
    Closing,
}

/// A card that runs.
struct Live {
    session_id: Uuid,
    /// The script's `/bin/sh`, until it is reaped: a process that descends from it is the
    /// card's script, to which the session's hub MCP servers are open ([`Cards::script_session`]).
    script_pid: Option<u32>,
    ctl: mpsc::UnboundedSender<Ctl>,
    /// The stored `card` event; its ack with a number opens the flow of values.
    start_event: Uuid,
    acked: bool,
    values: Values,
    tail: Tail,
    /// Keys changed since the last frame.
    dirty: BTreeSet<String>,
    /// The next frame carries every value.
    full: bool,
    tail_dirty: bool,
    sent_at: Option<Instant>,
    task: Option<JoinHandle<()>>,
}

impl Live {
    fn pending(&self) -> bool {
        self.full || self.tail_dirty || !self.dirty.is_empty()
    }

    /// When the next frame may go: at once for a card that sent none, else [`MIN_GAP`] after the last.
    fn due(&self, now: Instant) -> Instant {
        self.sent_at.map_or(now, |t| t + MIN_GAP)
    }
}

#[derive(Default)]
struct Shared {
    env: OnceLock<CardEnv>,
    live: Mutex<HashMap<Uuid, Live>>,
    /// The worker is stopping: no card starts. Set and read only with `live` held, so a card
    /// that starts is either in the map [`Cards::stop_all`] snapshots or sees the flag.
    closing: AtomicBool,
    wake: Arc<Notify>,
}

/// Puts the link `name` into `dir`, to `program`, the worker's own binary, which acts as `name`
/// when started under it (`hqc-card`, `hqc-mcp`); a link left there is replaced.
pub fn link_into(dir: &Path, name: &str, program: &Path) -> anyhow::Result<()> {
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let link = dir.join(name);
    match std::fs::remove_file(&link) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e).with_context(|| format!("replacing {}", link.display())),
    }
    std::os::unix::fs::symlink(program, &link)
        .with_context(|| format!("linking {}", link.display()))
}

/// The live cards of the worker (see the module doc).
#[derive(Clone, Default)]
pub struct Cards {
    shared: Arc<Shared>,
}

impl Cards {
    fn lock(&self) -> MutexGuard<'_, HashMap<Uuid, Live>> {
        self.shared.live.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Gives the cards their environment and puts the link `hqc-card` into `env.bin_dir`, to
    /// `program`, the worker's own binary: it acts as `hqc-card` when started under that name.
    pub fn configure(&self, env: CardEnv, program: &Path) -> anyhow::Result<()> {
        link_into(&env.bin_dir, crate::card_cmd::NAME, program)?;
        let _ = self.shared.env.set(env);
        Ok(())
    }

    /// Woken whenever a card has something to send.
    pub fn wake(&self) -> Arc<Notify> {
        self.shared.wake.clone()
    }

    /// Whether card `card_id` may start; `map` is the guard of `live`, so the answer holds while
    /// the caller holds it.
    fn admission(&self, map: &HashMap<Uuid, Live>, card_id: Uuid) -> Admission {
        if self.shared.closing.load(Ordering::SeqCst) {
            Admission::Closing
        } else if map.contains_key(&card_id) {
            Admission::Runs
        } else {
            Admission::Free
        }
    }

    /// Runs the script of `l` and writes the card's `card` event. `Err`: the card did not start,
    /// and nothing of it is left. A card that already runs is not started again.
    pub async fn start(&self, link: &HubLink, l: Launch) -> Result<(), McpError> {
        let unavailable = |m: String| McpError::new(error_code::UNAVAILABLE, m);
        let env = self
            .shared
            .env
            .get()
            .ok_or_else(|| unavailable("this worker runs no cards".into()))?;
        let stopping = || unavailable("the worker is stopping".into());
        match self.admission(&self.lock(), l.card_id) {
            Admission::Free => {}
            Admission::Runs => return Ok(()),
            Admission::Closing => return Err(stopping()),
        }
        // Its own ssh-agent, as the agent's Bash has: the agent's dies with the agent.
        let keys = env.ssh.files(&l.environment.ssh_keys);
        let agent = if keys.is_empty() {
            None
        } else {
            Some(
                env.ssh
                    .start_agent(&keys)
                    .await
                    .map_err(|e| unavailable(format!("the script's ssh keys: {e:#}")))?,
            )
        };
        let spawned = spawn_script(env, &l, agent.as_ref().map(|a| a.socket()))
            .map_err(|e| unavailable(format!("the script did not start: {e:#}")))?;
        let pgid = spawned.pgid;
        let start = new_event(
            l.session_id,
            Author::Agent { id: l.session_id },
            EventKind::Card {
                card_id: l.card_id,
                request_id: l.request_id,
                title: l.title,
                command: l.command,
                artifact_id: l.artifact_id,
                boot_id: env.boot_id,
            },
        );
        let (ctl, ctl_rx) = mpsc::unbounded_channel();
        let mut live = Live {
            session_id: l.session_id,
            script_pid: u32::try_from(pgid).ok(),
            ctl: ctl.clone(),
            start_event: start.event_id,
            acked: false,
            values: Values::default(),
            tail: Tail::default(),
            dirty: BTreeSet::new(),
            full: false,
            tail_dirty: false,
            sent_at: None,
            task: None,
        };
        {
            let mut map = self.lock();
            match self.admission(&map, l.card_id) {
                Admission::Free => {}
                Admission::Runs => {
                    signal_group(pgid, libc::SIGKILL);
                    return Ok(());
                }
                Admission::Closing => {
                    signal_group(pgid, libc::SIGKILL);
                    return Err(stopping());
                }
            }
            live.task = Some(tokio::spawn(drive(Run {
                cards: self.clone(),
                link: link.clone(),
                card_id: l.card_id,
                session_id: l.session_id,
                artifact_id: l.artifact_id,
                spawned,
                agent,
                ctl_rx,
            })));
            map.insert(l.card_id, live);
        }
        tracing::info!(session_id = %l.session_id, card_id = %l.card_id, "card script started");
        // After it is registered: the ack of the event may come at once.
        if let Err(e) = link.event(start) {
            tracing::error!(session_id = %l.session_id, card_id = %l.card_id, "outbox write failed: {e:#}");
            let _ = ctl.send(Ctl::Stop(Why::Refused));
            return Err(McpError::new(
                error_code::INTERNAL,
                "the worker could not queue the card",
            ));
        }
        Ok(())
    }

    /// The owner pressed button `id` of card `card_id`.
    pub fn press(&self, card_id: Uuid, id: String) {
        if let Some(l) = self.lock().get(&card_id) {
            let _ = l.ctl.send(Ctl::Press(id));
        }
    }

    /// The owner's ■ (or a replacement, an archive) for card `card_id`.
    pub fn stop(&self, card_id: Uuid) {
        match self.lock().get(&card_id) {
            Some(l) => {
                tracing::info!(session_id = %l.session_id, %card_id, "card stop asked for");
                let _ = l.ctl.send(Ctl::Stop(Why::Requested));
            }
            None => tracing::info!(%card_id, "card stop for a card this worker does not run"),
        }
    }

    /// The worker stops: every script ends at once, all together, and each card is `lost`.
    pub async fn stop_all(&self) {
        let tasks: Vec<JoinHandle<()>> = {
            let mut map = self.lock();
            self.shared.closing.store(true, Ordering::SeqCst);
            map.values_mut()
                .filter_map(|l| {
                    let _ = l.ctl.send(Ctl::Stop(Why::Lost));
                    l.task.take()
                })
                .collect()
        };
        futures_util::future::join_all(tasks).await;
    }

    /// The hub acked the stored event `event_id` with a number: if it is a card's first event, the
    /// card's values may go.
    pub fn event_acked(&self, event_id: Uuid) {
        let mut map = self.lock();
        if let Some(l) = map.values_mut().find(|l| l.start_event == event_id) {
            l.acked = true;
            // Whatever the script wrote meanwhile.
            l.full = true;
            self.shared.wake.notify_one();
        }
    }

    /// The hub did not keep the stored event `event_id`: acked without a number, refused for
    /// good, or dropped after its retries. A card's first event means the card is not shown: its
    /// script ends, and nothing is written.
    pub fn event_refused(&self, event_id: Uuid) {
        let map = self.lock();
        if let Some((id, l)) = map.iter().find(|(_, l)| l.start_event == event_id) {
            tracing::warn!(session_id = %l.session_id, card_id = %id, "the hub took no card: its script is stopped");
            let _ = l.ctl.send(Ctl::Stop(Why::Refused));
        }
    }

    /// The connection came up: every card's values go again, whole.
    pub fn resync(&self) {
        let mut map = self.lock();
        for l in map.values_mut() {
            l.full = true;
            l.tail_dirty = !l.tail.is_empty();
        }
        self.shared.wake.notify_one();
    }

    /// When a frame is next due: the soonest of the cards that have something to send.
    pub fn next_due(&self) -> Option<Instant> {
        let now = Instant::now();
        self.lock()
            .values()
            .filter(|l| l.acked && l.pending())
            .map(|l| l.due(now))
            .min()
    }

    /// The `card.state` frames due at `now`, with the values as they are now.
    pub fn take_frames(&self, now: Instant) -> Vec<WorkerFrame> {
        let mut frames = Vec::new();
        let mut map = self.lock();
        for (card_id, l) in map.iter_mut() {
            if !l.acked || !l.pending() || l.due(now) > now {
                continue;
            }
            let full = std::mem::take(&mut l.full);
            let values = if full {
                l.values.get().clone()
            } else {
                l.dirty
                    .iter()
                    .map(|k| {
                        (
                            k.clone(),
                            l.values.get().get(k).cloned().unwrap_or(Value::Null),
                        )
                    })
                    .collect()
            };
            let error_tail = (l.tail_dirty || (full && !l.tail.is_empty())).then(|| l.tail.text());
            l.dirty.clear();
            l.tail_dirty = false;
            l.sent_at = Some(now);
            let event = new_event(
                l.session_id,
                Author::Agent { id: l.session_id },
                EventKind::CardState {
                    card_id: *card_id,
                    values,
                    full,
                    error_tail,
                },
            );
            let frame = WorkerFrame::Event { event };
            if serde_json::to_vec(&frame).map_or(usize::MAX, |b| b.len()) > MAX_FRAME {
                l.tail.push(b"hqc: update too large\n");
                l.tail_dirty = true;
                continue;
            }
            frames.push(frame);
        }
        frames
    }

    /// A line of the card's descriptor 3.
    fn line(&self, card_id: Uuid, line: &Line) {
        let mut map = self.lock();
        let Some(l) = map.get_mut(&card_id) else {
            return;
        };
        let refused = match line {
            Line::TooLong => Some(Reject::ValuesTooLarge),
            Line::Text(t) => match l.values.apply(t) {
                Ok(keys) => {
                    // A whole frame carries every key: the keys of a card that has none to send
                    // (no link) are not collected past what a whole frame is.
                    if !l.full {
                        l.dirty.extend(keys);
                        if l.dirty.len() > l.values.get().len() + 64 {
                            l.full = true;
                            l.dirty.clear();
                        }
                    }
                    None
                }
                Err(r) => Some(r),
            },
        };
        if let Some(r) = refused {
            l.tail.push(r.message().as_bytes());
            l.tail.push(b"\n");
            l.tail_dirty = true;
        }
        self.shared.wake.notify_one();
    }

    /// Bytes of the card's stderr, or a note of the worker's own.
    fn push_tail(&self, card_id: Uuid, bytes: &[u8]) {
        if let Some(l) = self.lock().get_mut(&card_id) {
            l.tail.push(bytes);
            l.tail_dirty = true;
            self.shared.wake.notify_one();
        }
    }

    /// The session whose live card runs process `pid` as its script's shell: not a process that
    /// is gone, whose number may be another's now.
    pub fn script_session(&self, pid: u32) -> Option<Uuid> {
        self.lock()
            .values()
            .find(|l| l.script_pid == Some(pid))
            .map(|l| l.session_id)
    }

    /// The script's shell was reaped: its number is nobody's proof from now on.
    fn script_reaped(&self, card_id: Uuid) {
        if let Some(l) = self.lock().get_mut(&card_id) {
            l.script_pid = None;
        }
    }

    /// The card ended: its last values and error tail.
    fn forget(&self, card_id: Uuid) -> Option<(Map<String, Value>, String)> {
        let l = self.lock().remove(&card_id)?;
        Some((l.values.map, l.tail.text()))
    }
}

/// A script that runs.
struct Spawned {
    child: tokio::process::Child,
    pgid: i32,
    /// The worker's end of descriptor 3.
    values: pipe::Receiver,
    /// The worker's end of descriptor 4.
    presses: pipe::Sender,
}

/// A pipe whose two ends are close-on-exec from the start.
fn pipe_pair() -> std::io::Result<(OwnedFd, OwnedFd)> {
    let mut fds = [0 as libc::c_int; 2];
    #[cfg(target_os = "linux")]
    let r = unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) };
    #[cfg(not(target_os = "linux"))]
    let r = unsafe {
        let r = libc::pipe(fds.as_mut_ptr());
        if r == 0 {
            for fd in fds {
                libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
            }
        }
        r
    };
    if r != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) })
}

/// `fd` moved out of the way of 3 and 4, so that putting the two where the script expects them
/// cannot overwrite one with the other.
fn out_of_the_way(fd: OwnedFd) -> std::io::Result<OwnedFd> {
    let n = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 10) };
    if n < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(unsafe { OwnedFd::from_raw_fd(n) })
}

fn spawn_script(env: &CardEnv, l: &Launch, agent: Option<&Path>) -> anyhow::Result<Spawned> {
    // Descriptor 3: the script writes, the worker reads. 4: the worker writes, the script reads.
    let (values_rd, values_wr) = pipe_pair().context("the channel")?;
    let (presses_rd, presses_wr) = pipe_pair().context("the channel")?;
    let values_wr = out_of_the_way(values_wr).context("the channel")?;
    let presses_rd = out_of_the_way(presses_rd).context("the channel")?;
    let mut vars = l.environment.process_env();
    if l.provider {
        crate::adapter::claude_code::drop_provider_credentials(&mut vars);
    }
    crate::adapter::claude_code::prepend_path(&mut vars, &env.bin_dir)?;
    vars.push(("HQC_CARD_FD".into(), "3".into()));
    vars.push(("HQC_CARD_PRESS_FD".into(), "4".into()));
    if let Some(sock) = agent {
        vars.retain(|(k, _)| k != "SSH_AUTH_SOCK");
        vars.push(("SSH_AUTH_SOCK".into(), sock.display().to_string()));
    }
    // Tokio's ends before the fork: a failure after it would leave a script with no owner.
    let values = pipe::Receiver::from_owned_fd(values_rd).context("the channel")?;
    let presses = pipe::Sender::from_owned_fd(presses_wr).context("the channel")?;
    let (to_script_3, to_script_4) = (values_wr.as_raw_fd(), presses_rd.as_raw_fd());
    // By its path: a program name is looked up in the script's own `PATH`, which starts with
    // folders the agent may write to.
    let mut cmd = tokio::process::Command::new("/bin/sh");
    cmd.arg("-c")
        .arg(&l.command)
        .current_dir(&l.workdir)
        .env_clear()
        .envs(vars)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .kill_on_drop(true);
    // Where there is no `pipe2` (macOS), a descriptor is open without close-on-exec for a moment
    // after its `pipe` or `socket`, in std and here alike: a fork on another thread then
    // (another card's script, an agent) takes it along. Every one past the script's channel is
    // made close-on-exec in the child, so another card's pipes never stay open in the script.
    // (Not closed outright: std reports a failed exec through one of them.)
    #[cfg(not(target_os = "linux"))]
    let fd_limit = {
        let mut lim = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        let cur = match unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut lim) } {
            0 => lim.rlim_cur,
            _ => 10240,
        };
        cur.min(65536) as libc::c_int
    };
    // SAFETY: only `dup2` and `fcntl`, which are async-signal-safe, between the fork and the exec.
    unsafe {
        cmd.pre_exec(move || {
            if libc::dup2(to_script_3, 3) < 0 || libc::dup2(to_script_4, 4) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            #[cfg(not(target_os = "linux"))]
            for fd in 5..fd_limit {
                libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
            }
            Ok(())
        });
    }
    let child = cmd.spawn().context("running /bin/sh")?;
    let pgid = child.id().context("the script's pid")? as i32;
    // The script has its ends; the worker's own copies must not keep its pipes open.
    drop((values_wr, presses_rd));
    Ok(Spawned {
        child,
        pgid,
        values,
        presses,
    })
}

/// Everything a card's task owns.
struct Run {
    cards: Cards,
    link: HubLink,
    card_id: Uuid,
    session_id: Uuid,
    artifact_id: Uuid,
    spawned: Spawned,
    /// The script's ssh-agent: it stops with the script.
    agent: Option<crate::ssh::SshAgent>,
    ctl_rx: mpsc::UnboundedReceiver<Ctl>,
}

/// `sig` to every process of the group `pgid`; whether there was one.
fn signal_group(pgid: i32, sig: libc::c_int) -> bool {
    unsafe { libc::kill(-pgid, sig) == 0 }
}

/// What a dropped task must still do: the group of the script does not end with its leader
/// (`kill_on_drop` kills only that).
struct Group {
    pgid: i32,
    armed: bool,
}

impl Drop for Group {
    fn drop(&mut self) {
        if self.armed && signal_group(self.pgid, libc::SIGTERM) {
            let pgid = self.pgid;
            std::thread::spawn(move || {
                std::thread::sleep(KILL_GRACE);
                signal_group(pgid, libc::SIGKILL);
            });
        }
    }
}

/// SIGTERM to the group at `term_at` (now, if not yet); SIGKILL [`KILL_GRACE`] after it unless
/// the group is gone by then.
async fn end_group(pgid: i32, term_at: Option<Instant>) {
    let term_at = term_at.unwrap_or_else(|| {
        signal_group(pgid, libc::SIGTERM);
        Instant::now()
    });
    let kill_at = term_at + KILL_GRACE;
    loop {
        if !signal_group(pgid, 0) {
            return;
        }
        if Instant::now() >= kill_at {
            signal_group(pgid, libc::SIGKILL);
            return;
        }
        tokio::time::sleep(POLL_GROUP).await;
    }
}

fn feed(cards: &Cards, card_id: Uuid, lines: &mut Lines, bytes: &[u8]) {
    let mut out = Vec::new();
    lines.feed(bytes, &mut out);
    for l in &out {
        cards.line(card_id, l);
    }
}

/// The name of a signal as the shell prints it.
pub fn signal_name(sig: i32) -> String {
    let name = match sig {
        libc::SIGHUP => "SIGHUP",
        libc::SIGINT => "SIGINT",
        libc::SIGQUIT => "SIGQUIT",
        libc::SIGILL => "SIGILL",
        libc::SIGABRT => "SIGABRT",
        libc::SIGFPE => "SIGFPE",
        libc::SIGKILL => "SIGKILL",
        libc::SIGBUS => "SIGBUS",
        libc::SIGSEGV => "SIGSEGV",
        libc::SIGPIPE => "SIGPIPE",
        libc::SIGALRM => "SIGALRM",
        libc::SIGTERM => "SIGTERM",
        libc::SIGUSR1 => "SIGUSR1",
        libc::SIGUSR2 => "SIGUSR2",
        _ => return format!("SIG{sig}"),
    };
    name.into()
}

/// A card's task: runs until its script and the group are gone, then writes `card.ended`.
async fn drive(run: Run) {
    let Run {
        cards,
        link,
        card_id,
        session_id,
        artifact_id,
        spawned:
            Spawned {
                mut child,
                pgid,
                values: mut rx,
                presses: tx,
            },
        agent,
        mut ctl_rx,
    } = run;
    let mut group = Group { pgid, armed: true };
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let out_task = tokio::spawn(async move {
        if let Some(mut o) = stdout {
            let _ = tokio::io::copy(&mut o, &mut tokio::io::sink()).await;
        }
    });
    let err_task = {
        let cards = cards.clone();
        tokio::spawn(async move {
            let Some(mut e) = stderr else { return };
            let mut buf = [0u8; 4096];
            while let Ok(n) = e.read(&mut buf).await {
                if n == 0 {
                    break;
                }
                cards.push_tail(card_id, &buf[..n]);
            }
        })
    };

    let mut lines = Lines::default();
    let mut buf = vec![0u8; 64 * 1024];
    let mut values_open = true;
    let mut ctl_open = true;
    let mut why: Option<Why> = None;
    let mut term_at: Option<Instant> = None;
    let mut killed = false;
    let exit = loop {
        tokio::select! {
            st = child.wait() => break st,
            n = rx.read(&mut buf), if values_open => match n {
                Ok(n) if n > 0 => feed(&cards, card_id, &mut lines, &buf[..n]),
                _ => values_open = false,
            },
            c = ctl_rx.recv(), if ctl_open => match c {
                Some(Ctl::Press(id)) => {
                    if tx.try_write(format!("{id}\n").as_bytes()).is_err() {
                        cards.push_tail(card_id, b"hqc: press dropped\n");
                    }
                }
                Some(Ctl::Stop(w)) => {
                    if why.is_none() {
                        why = Some(w);
                        signal_group(pgid, libc::SIGTERM);
                        term_at = Some(Instant::now());
                    }
                }
                None => ctl_open = false,
            },
            _ = tokio::time::sleep_until(term_at.unwrap_or_else(Instant::now) + KILL_GRACE), if term_at.is_some() && !killed => {
                signal_group(pgid, libc::SIGKILL);
                killed = true;
            }
        }
    };
    cards.script_reaped(card_id);
    // The values `sh` wrote last.
    if values_open {
        let _ = tokio::time::timeout(DRAIN, async {
            while let Ok(n) = rx.read(&mut buf).await {
                if n == 0 {
                    break;
                }
                feed(&cards, card_id, &mut lines, &buf[..n]);
            }
        })
        .await;
    }
    let mut last = Vec::new();
    lines.finish(&mut last);
    for l in &last {
        cards.line(card_id, l);
    }
    end_group(pgid, term_at).await;
    group.armed = false;
    let (out_abort, err_abort) = (out_task.abort_handle(), err_task.abort_handle());
    if tokio::time::timeout(DRAIN, async {
        let _ = out_task.await;
        let _ = err_task.await;
    })
    .await
    .is_err()
    {
        out_abort.abort();
        err_abort.abort();
        tracing::warn!(%session_id, %card_id, "the script's output did not end");
    }
    drop(agent);

    // A refusal that came while the script ended still counts.
    while let Ok(c) = ctl_rx.try_recv() {
        if matches!(c, Ctl::Stop(Why::Refused)) {
            why = Some(Why::Refused);
        }
    }
    if why == Some(Why::Refused) {
        cards.forget(card_id);
        tracing::info!(%session_id, %card_id, "card forgotten: the hub took none");
        return;
    }
    let (state, code, signal) = match (why, &exit) {
        (Some(Why::Requested), _) => (CardState::Stopped, None, None),
        // `Lost`: a `Refused` returned above.
        (Some(_), _) => (CardState::Lost, None, None),
        (None, Ok(st)) if st.success() => (CardState::Done, None, None),
        (None, Ok(st)) => (CardState::Failed, st.code(), st.signal().map(signal_name)),
        (None, Err(e)) => {
            cards.push_tail(
                card_id,
                format!("hqc: waiting for the script: {e}\n").as_bytes(),
            );
            (CardState::Failed, None, None)
        }
    };
    let (values, error_tail) = cards.forget(card_id).unwrap_or_default();
    tracing::info!(%session_id, %card_id, ?state, ?code, ?signal, "card ended");
    let ev = ended_event(
        session_id,
        EventKind::CardEnded {
            card_id,
            state,
            code,
            signal,
            error_tail,
            values,
            artifact_id,
        },
    );
    if let Err(e) = link.event(ev) {
        tracing::error!(%session_id, %card_id, "outbox write failed, the end of the card is lost: {e:#}");
    }
}

/// The stored `card.ended` event. It goes to the persistent outbox, which has no size check, and
/// a message over [`MAX_FRAME`] makes the hub drop the connection on every reconnect: one over
/// the limit goes without its values, and its tail says so.
fn ended_event(session_id: Uuid, kind: EventKind) -> hqc_proto::event::Event {
    let mut ev = new_event(session_id, Author::Agent { id: session_id }, kind);
    let size = |ev: &hqc_proto::event::Event| {
        serde_json::to_vec(&WorkerFrame::Event { event: ev.clone() })
            .map_or(usize::MAX, |b| b.len())
    };
    if size(&ev) > MAX_FRAME {
        if let EventKind::CardEnded {
            values, error_tail, ..
        } = &mut ev.kind
        {
            values.clear();
            if !error_tail.is_empty() && !error_tail.ends_with('\n') {
                error_tail.push('\n');
            }
            error_tail.push_str("hqc: values too large\n");
        }
    }
    ev
}

#[cfg(test)]
mod tests;
