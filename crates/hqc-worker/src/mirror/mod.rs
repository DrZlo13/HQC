//! Mirror and import of Claude Code sessions (SPEC §9).
//!
//! The hub names the mirrored workspaces with `mirror.set`; the mirror follows every
//! `<config>/projects/*/<uuid>.jsonl` whose working directory (from the records' `cwd`, kept
//! in [`store::Store`]) lies inside one of them, and turns new main-chain records into
//! `mirror.event`s. The first pass over a file is the import (SPEC §9.1): it starts at
//! offset 0 and sends the whole history with the records' own timestamps.
//!
//! Polling, every [`POLL`] (2 s), not file notifications. A poll is a `read_dir` of the
//! projects folder and a `stat` per transcript, and reads only the bytes appended since the
//! offset on disk: cheap for the hundreds of files a developer machine has. Notifications
//! would need a new dependency (`notify`) with its own platform quirks (FSEvents coalesces
//! and reports directories, inotify needs a watch per folder and misses folders created
//! before the watch is set), and the mirror would still need the offsets and a periodic
//! rescan to be safe; a 2 s delay is well under the 30 s that matter for takeover.
//!
//! Who writes (SPEC §9.2, §9.3). Records the worker's own Claude Code process produced are
//! known by uuid or, for prompts, by the input's text ([`OwnRecords`], fed by the adapter) and
//! skipped: the adapter sent them. So is a background task's notification while that process
//! runs ([`map::is_task_notification`]): the adapter reported it from stream-json under
//! another uuid; a message typed during a turn then ([`map::is_queued_prompt`]), which
//! stream-json does not repeat; and a slash command's output ([`map::is_local_command`]) or a
//! compaction's summary ([`map::is_compact_summary`]) then: only the adapter writes that
//! process's stdin, and the adapter reported the compaction; these also in a transcript the
//! process wrote before its `/clear` or its end ([`OwnRecords::of_own_process`]). A transcript the
//! mirror has not read yet waits while a process of the worker has cleared its conversation in
//! that folder and not named the new transcript ([`OwnRecords::is_clearing`]): the CLI begins
//! that one before it names it. Any other main-chain record is someone else's:
//! - while a process of this worker runs the session (`locked_by: hqc`) the mirror does not
//!   emit it and does not move past it for [`GRACE`] (stream-json may lag behind the file).
//!   Then, with Claude Code's registry of live sessions (below), it goes out like any other
//!   record: only a holder releases a session hqc runs (T25). Without the registry the
//!   supervisor is told ([`Output::ForeignWriter`]), stops the agent at once (a turn in
//!   progress included) and
//!   reports `locked_by: vscode`; then the process is gone and the held records go out;
//! - otherwise it is emitted at once with `recent` set when the file was written within the
//!   last 30 s; the hub turns such a session into `locked_by: vscode`.
//!
//! Who holds a transcript open (SPEC §9.3, T20). Every poll also reads Claude Code's registry
//! of live sessions ([`holders`], `<config>/sessions`): a live process outside the worker
//! that has the transcript open is its holder. A change (appeared, gone, other status) is
//! reported to the supervisor ([`Output::Holder`]), at most once per [`POLL`] per transcript,
//! and every `mirror.event` carries the current holder (`held_by`).
//!
//! Sessions hqc already has (T21, SPEC §9.1). `mirror.set` lists the hub's sessions of the
//! workspace with the time of their last event; the first pass over such a transcript (one
//! the mirror has never read, offset 0) skips records not newer than that time, so enabling
//! the mirror on a workspace where hqc sessions ran brings no duplicate prompts. Transcripts
//! the hub does not know are imported whole.
//!
//! The hub's daily limit of imported sessions (SPEC §9.1, §20). A record of a transcript the
//! hub does not have yet may come back as `error mirror_quota`: the transcript is read again
//! from the start ([`Mirror::defer`]), not sooner than [`QUOTA_RETRY`] (an hour) later. The
//! first import after the mirror went on everywhere thus spreads over days instead of losing
//! what does not fit into one.
//!
//! Forks (SPEC §9.3, T20). The mirror keeps the tree of each transcript's records
//! ([`fork::Tree`]); a prompt that starts a second line of turns from an earlier record
//! gives `system session_forked` through `mirror.event`.

pub mod fork;
pub mod holders;
pub mod map;
pub mod registry;
pub mod relocate;
pub mod store;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::{BufRead, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use chrono::{DateTime, Utc};
use hqc_claude_jsonl::{parse_line, Link, Record};
use hqc_proto::event::{Author, Event, EventKind, SessionForked, SESSION_FORKED};
use hqc_proto::frame::{Candidate, CandidatesResult, HeldBy, MirrorEvent, MIRROR_RECENT_S};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

pub use registry::OwnRecords;
use store::{FileRow, Store};

use crate::adapter::claude_code::paths::encode_project_dir;
use crate::link::HubLink;
use crate::supervisor::Inbound;

pub const POLL: Duration = Duration::from_secs(2);
/// How long an unknown record must stay unknown while the worker's own process runs the
/// session before it counts as another writer's.
pub const GRACE: Duration = Duration::from_secs(5);
/// How long a transcript refused with `mirror_quota` waits before it is read again.
pub const QUOTA_RETRY: Duration = Duration::from_secs(3600);
/// Lines read to find a transcript's `cwd` before giving up on it for this poll.
const CWD_LINES: usize = 200;

#[derive(Debug, Clone, PartialEq)]
pub enum Output {
    Event(Box<MirrorEvent>),
    /// Another writer continues transcript `runtime_session_id` while this worker's process
    /// runs it (SPEC §9.3).
    ForeignWriter {
        runtime_session_id: Uuid,
    },
    /// The holder of transcript `runtime_session_id` changed: a live process outside the
    /// worker opened it (or changed status), or `None`: no such process any more.
    Holder {
        runtime_session_id: Uuid,
        held_by: Option<HeldBy>,
    },
}

pub struct Mirror {
    projects: PathBuf,
    store: Arc<Store>,
    own: Arc<OwnRecords>,
    workspaces: BTreeSet<PathBuf>,
    files: HashMap<PathBuf, FileRow>,
    /// Foreign records held while the session's process runs: when first seen.
    held: HashMap<Uuid, Instant>,
    /// Transcripts whose foreign writer was reported during the current process.
    signalled: HashSet<Uuid>,
    pub grace: Duration,
    /// `<claude config>/sessions`, Claude Code's registry of live sessions; `None`: holders
    /// are not looked at.
    sessions: Option<PathBuf>,
    procs: Box<dyn holders::Processes + Send>,
    /// The registry folder existed at the last poll: `held_by` is known.
    registry: bool,
    /// Holders found at the last poll.
    current: HashMap<Uuid, HeldBy>,
    /// Holders last reported, and when.
    reported: HashMap<Uuid, HeldBy>,
    reported_at: HashMap<Uuid, Instant>,
    /// Record trees of the transcripts read in this process, for forks.
    trees: HashMap<PathBuf, fork::Tree>,
    /// From `mirror.set`: transcript -> the time of the hub's last event of its session.
    since: HashMap<Uuid, DateTime<Utc>>,
    /// Transcripts in their first pass with a `since` limit, until read to the end.
    skipping: HashMap<PathBuf, DateTime<Utc>>,
    /// Transcripts refused with `mirror_quota`: not read before this moment.
    deferred: HashMap<Uuid, Instant>,
    pub quota_retry: Duration,
    /// Transcripts whose row is not settled in their folder ([`Mirror::settle`]): how far
    /// they were searched in this process.
    searched: HashMap<PathBuf, u64>,
    /// The `compact_boundary` read last of each transcript whose summary record has not come
    /// yet: the compaction's event takes its id ([`map::compaction`]).
    boundaries: HashMap<PathBuf, Uuid>,
}

impl Mirror {
    /// `projects`: `<claude config>/projects`.
    pub fn new(projects: PathBuf, store: Arc<Store>, own: Arc<OwnRecords>) -> Self {
        Self {
            projects,
            store,
            own,
            workspaces: BTreeSet::new(),
            files: HashMap::new(),
            held: HashMap::new(),
            signalled: HashSet::new(),
            grace: GRACE,
            sessions: None,
            procs: Box::new(holders::System),
            registry: false,
            current: HashMap::new(),
            reported: HashMap::new(),
            reported_at: HashMap::new(),
            trees: HashMap::new(),
            since: HashMap::new(),
            skipping: HashMap::new(),
            deferred: HashMap::new(),
            quota_retry: QUOTA_RETRY,
            searched: HashMap::new(),
            boundaries: HashMap::new(),
        }
    }

    /// Read holders from `sessions` (`<claude config>/sessions`), checking processes with
    /// `procs`.
    pub fn with_registry(
        mut self,
        sessions: PathBuf,
        procs: Box<dyn holders::Processes + Send>,
    ) -> Self {
        self.sessions = Some(sessions);
        self.procs = procs;
        self
    }

    /// `mirror.set`: `path` is canonical and inside `allowed_roots` (the supervisor checked);
    /// `since` — the hub's sessions there and the time of their last event.
    pub fn set(&mut self, path: PathBuf, enabled: bool, since: Vec<(Uuid, DateTime<Utc>)>) {
        tracing::info!(path = %path.display(), enabled, sessions = since.len(), "mirror.set");
        self.since.extend(since);
        if enabled {
            self.workspaces.insert(path);
        } else {
            self.workspaces.remove(&path);
        }
    }

    pub fn workspaces(&self) -> impl Iterator<Item = &PathBuf> {
        self.workspaces.iter()
    }

    /// The hub refused a record of `runtime` with `mirror_quota`: the transcript is read
    /// again from the start, not before [`Self::quota_retry`] has passed. Records sent after
    /// the refused one are refused too and only move the moment further.
    pub fn defer(&mut self, runtime: Uuid, now: Instant) -> anyhow::Result<()> {
        // Every record of the transcript in flight comes back refused: rewind once.
        if self
            .deferred
            .insert(runtime, now + self.quota_retry)
            .is_some()
        {
            return Ok(());
        }
        let name = format!("{runtime}.jsonl");
        let known = self
            .files
            .keys()
            .find(|p| p.file_name().is_some_and(|n| *n == *name))
            .cloned();
        let Some(path) = known.or_else(|| {
            transcripts(&self.projects)
                .into_iter()
                .find_map(|(p, r)| (r == runtime).then_some(p))
        }) else {
            return Ok(());
        };
        tracing::info!(path = %path.display(), retry_in = ?self.quota_retry, "mirror: transcript over the hub's daily limit, read again later");
        let row = self.row(&path)?;
        self.trees.remove(&path);
        self.skipping.remove(&path);
        self.save(
            &path,
            FileRow {
                cwd: row.cwd,
                ..FileRow::default()
            },
        )
    }

    /// Reads the conversation file at `path` to its end, as a poll does (the records go to `out`),
    /// and puts its row at the end: what is written to the file after this is a conversation
    /// continued elsewhere, which the mirror shows as it shows any, not the part that goes to
    /// another worker. The row; `cwd` fills in a row that has none.
    pub fn handoff(
        &mut self,
        path: &Path,
        runtime: Uuid,
        cwd: &str,
        now: Instant,
        wall: SystemTime,
        out: &mut Vec<Output>,
    ) -> anyhow::Result<FileRow> {
        self.scan(path, runtime, now, wall, out)?;
        let size = std::fs::metadata(path)?.len();
        let mut row = self.row(path)?;
        row.offset = size;
        row.cwd.get_or_insert_with(|| cwd.to_string());
        self.save(path, row.clone())?;
        self.trees.remove(path);
        self.skipping.remove(path);
        Ok(row)
    }

    /// Writes `row` for `path` after dropping what this process kept for that path before (an
    /// earlier file's row, how far it was searched): the row is read from the store next.
    pub fn adopt(&mut self, path: &Path, row: FileRow) -> anyhow::Result<()> {
        self.forget(path)?;
        self.store.put(path, &row)
    }

    /// Drops everything kept of the conversation file at `path`: its row, here and on disk.
    pub fn forget(&mut self, path: &Path) -> anyhow::Result<()> {
        self.store.remove(path)?;
        self.files.remove(path);
        self.trees.remove(path);
        self.skipping.remove(path);
        self.searched.remove(path);
        self.boundaries.remove(path);
        Ok(())
    }

    /// One pass over the registry of live sessions and every transcript.
    pub fn poll(&mut self, now: Instant, wall: SystemTime) -> Vec<Output> {
        let mut out = Vec::new();
        self.poll_holders(now, &mut out);
        if self.workspaces.is_empty() {
            return out;
        }
        for (path, runtime) in transcripts(&self.projects) {
            if let Err(e) = self.scan(&path, runtime, now, wall, &mut out) {
                tracing::warn!(path = %path.display(), "mirror: {e:#}");
            }
        }
        out
    }

    /// Holders of all transcripts, mirrored or not: a session hqc started may be opened in
    /// VS Code too. Changes go out at most once per [`POLL`] per transcript; one that comes
    /// sooner waits for a later poll.
    fn poll_holders(&mut self, now: Instant, out: &mut Vec<Output>) {
        let Some(dir) = &self.sessions else {
            return;
        };
        self.registry = dir.is_dir();
        if !self.registry {
            self.current.clear();
            return;
        }
        let own = self.own.clone();
        self.current = holders::read(dir, &own.pids(), |s| own.is_live(s), &*self.procs)
            .into_iter()
            .map(|(k, h)| (k, h.held_by()))
            .collect();
        self.reported_at
            .retain(|_, t| now.saturating_duration_since(*t) < POLL);
        let keys: BTreeSet<Uuid> = self
            .current
            .keys()
            .chain(self.reported.keys())
            .copied()
            .collect();
        for k in keys {
            let new = self.current.get(&k);
            if new == self.reported.get(&k) || self.reported_at.contains_key(&k) {
                continue;
            }
            tracing::info!(runtime_session_id = %k, held_by = ?new, "holder of a transcript changed");
            self.reported_at.insert(k, now);
            match new {
                Some(h) => self.reported.insert(k, h.clone()),
                None => self.reported.remove(&k),
            };
            out.push(Output::Holder {
                runtime_session_id: k,
                held_by: new.cloned(),
            });
        }
    }

    /// `held_by` of a `mirror.event` for transcript `runtime`: absent without the registry.
    fn held_by(&self, runtime: Uuid) -> Option<Option<HeldBy>> {
        self.registry.then(|| self.current.get(&runtime).cloned())
    }

    /// Add a consumed record to the transcript's tree; the `session_forked` event if it
    /// starts a second line of turns (SPEC §9.3).
    fn track(
        &mut self,
        path: &Path,
        runtime: Uuid,
        link: Option<Link>,
        rec: &Record,
    ) -> Option<Event> {
        let link = link?;
        let f = self.trees.entry(path.to_path_buf()).or_default().add(
            link.uuid,
            link.parent_uuid,
            is_prompt(rec),
        )?;
        let hqc = self.own.is_own(runtime, link.uuid);
        let ts = match rec {
            Record::User(m) | Record::Assistant(m) => map::ts(m),
            _ => Utc::now(),
        };
        tracing::warn!(runtime_session_id = %runtime, at = %f.at, orphaned_turns = f.orphaned_turns, from_hqc = hqc, "transcript forked");
        Some(Event {
            session_id: Uuid::nil(),
            event_id: Event::id_of_fork(&f.at),
            seq: None,
            ts,
            author: Author::System,
            kind: EventKind::System {
                level: None,
                text: fork::fork_text(hqc, f.orphaned_turns),
                code: SESSION_FORKED.into(),
                call_id: None,
                status: None,
                task_id: None,
                from_session_id: None,
                usage: None,
                workflow: None,
                fork: Some(SessionForked {
                    at_uuid: f.at,
                    branch_from: if hqc { "hqc" } else { "vscode" }.into(),
                    orphaned_turns: f.orphaned_turns,
                }),
                compaction: None,
                model: None,
                goal: None,
                shared_secret: None,
                mcp_servers: None,
            },
            chain: None,
            client_op_id: None,
            delivery: None,
            delivered_at: None,
            reply_delivered_at: None,
        })
    }

    fn row(&mut self, path: &Path) -> anyhow::Result<FileRow> {
        if let Some(r) = self.files.get(path) {
            if r.cwd.is_some() {
                return Ok(r.clone());
            }
        }
        let row = self.store.get(path)?.unwrap_or_default();
        self.files.insert(path.to_path_buf(), row.clone());
        Ok(row)
    }

    /// `row.cwd` of transcript `path` becomes its folder (SPEC §9) unless it is already
    /// ([`in_folder`]): the first recorded `cwd` that is, searched from where the last search
    /// in this process ended (the whole file the first time); none found, a row without `cwd`
    /// takes the first recorded one.
    fn settle(&mut self, path: &Path, row: &mut FileRow) -> anyhow::Result<()> {
        if row.cwd.as_deref().is_some_and(|c| in_folder(path, c)) {
            return Ok(());
        }
        // A file written anew shorter than where the last search ended is searched from 0.
        let len = std::fs::metadata(path)?.len();
        let from = self
            .searched
            .get(path)
            .copied()
            .filter(|&f| f <= len)
            .unwrap_or(0);
        let (found, upto) = folder_cwd(path, from)?;
        self.searched.insert(path.to_path_buf(), upto);
        let cwd = found
            .or_else(|| row.cwd.clone())
            .or_else(|| first_recorded_cwd(path));
        if cwd != row.cwd {
            if let Some(old) = &row.cwd {
                tracing::info!(path = %path.display(), from = %old, to = ?cwd, "mirror: a transcript copied from another folder goes out from its own now");
            }
            row.cwd = cwd;
            self.save(path, row.clone())?;
        }
        Ok(())
    }

    fn save(&mut self, path: &Path, row: FileRow) -> anyhow::Result<()> {
        if self.files.get(path) != Some(&row) {
            self.store.put(path, &row)?;
            self.files.insert(path.to_path_buf(), row);
        }
        Ok(())
    }

    fn scan(
        &mut self,
        path: &Path,
        runtime: Uuid,
        now: Instant,
        wall: SystemTime,
        out: &mut Vec<Output>,
    ) -> anyhow::Result<()> {
        if let Some(until) = self.deferred.get(&runtime) {
            if now < *until {
                return Ok(());
            }
            self.deferred.remove(&runtime);
        }
        let meta = std::fs::metadata(path)?;
        let mut row = self.row(path)?;
        // Before the workspace is picked: a copy out of a folder that is not mirrored too.
        self.settle(path, &mut row)?;
        let Some(cwd) = row.cwd.clone() else {
            return Ok(());
        };
        let Some(ws) = self
            .workspaces
            .iter()
            .find(|w| Path::new(&cwd).starts_with(w))
            .cloned()
        else {
            return Ok(());
        };
        let size = meta.len();
        if size < row.offset {
            tracing::info!(path = %path.display(), "transcript shrank; reading it again");
            row.offset = 0;
        }
        if size == row.offset {
            return Ok(());
        }
        if row.offset == 0 {
            if let Some(t) = self.since.get(&runtime) {
                tracing::info!(path = %path.display(), since = %t, "first pass over a transcript hqc has: older records skipped");
                self.skipping.insert(path.to_path_buf(), *t);
            }
        }
        let skip_until = self.skipping.get(path).copied();
        if !self.trees.contains_key(path) {
            // First read in this process: the records already handled shape the tree, and
            // forks among them were reported before.
            self.trees
                .insert(path.to_path_buf(), read_tree(path, row.offset)?);
        }
        let live = self.own.is_live(runtime);
        // A transcript begun in a folder where a process of this worker cleared its
        // conversation is that process's until its `init` names it (then it is live).
        if !live && row.offset == 0 && path.parent().is_some_and(|d| self.own.is_clearing(d)) {
            return Ok(());
        }
        if !live {
            self.signalled.remove(&runtime);
        }
        let recent = meta
            .modified()
            .ok()
            .and_then(|m| wall.duration_since(m).ok())
            .is_none_or(|age| age < Duration::from_secs(MIRROR_RECENT_S));

        let mut f = std::fs::File::open(path)?;
        f.seek(SeekFrom::Start(row.offset))?;
        let mut buf = Vec::new();
        f.take(size - row.offset).read_to_end(&mut buf)?;

        let held_by = self.held_by(runtime);
        let wrap = |event: Event, title: Option<String>| {
            Output::Event(Box::new(MirrorEvent {
                workspace_path: ws.display().to_string(),
                runtime_session_id: runtime.to_string(),
                cwd: cwd.clone(),
                event,
                title,
                recent,
                held_by: held_by.clone(),
            }))
        };
        let mut pos = row.offset;
        for chunk in buf.split_inclusive(|b| *b == b'\n') {
            if chunk.last() != Some(&b'\n') {
                break; // a line still being written
            }
            let end = pos + chunk.len() as u64;
            let line = String::from_utf8_lossy(chunk);
            let line = line.trim();
            let rec = match parse_line(line) {
                Ok(r) => r,
                Err(e) => {
                    if !line.is_empty() {
                        tracing::debug!(path = %path.display(), "unparseable transcript line: {e}");
                    }
                    pos = end;
                    continue;
                }
            };
            if let Record::AiTitle(t) = &rec {
                let t = t.ai_title.trim();
                if !t.is_empty() {
                    row.title = Some(hqc_proto::replace_nul(t).into_owned());
                }
                pos = end;
                continue;
            }
            // A person's title wins over the CLI's, whichever came last.
            if let Record::CustomTitle(t) = &rec {
                let t = t.custom_title.trim();
                if !t.is_empty() {
                    row.custom_title = Some(hqc_proto::replace_nul(t).into_owned());
                }
                pos = end;
                continue;
            }
            // A record joins the tree once consumed: a held one may still turn out ours.
            let link = hqc_claude_jsonl::link(line).filter(|l| !l.is_sidechain);
            let Some(uuid) = map::counted_uuid(&rec) else {
                if let Some(b) = map::compact_boundary(&rec) {
                    self.boundaries.insert(path.to_path_buf(), b);
                }
                if let Some(f) = self.track(path, runtime, link, &rec) {
                    out.push(wrap(f, row.shown_title()));
                }
                pos = end;
                continue;
            };
            let typed = map::typed_text(&rec);
            // A background task's notification while the worker's process runs the session:
            // the adapter reported its stream-json line (`system task_notification`), which
            // has another uuid; the record is the CLI's own, not another writer's. So is a
            // message typed during a turn: only the adapter writes that process's stdin, and
            // the hub has the input already; and a goal record, which the adapter's meter read
            // from the transcript and reported (SPEC 0.218). Also in what that process wrote
            // before its `/clear` or its end, which may be read only after it.
            let reported = self.own.of_own_process(runtime, end)
                && (map::is_task_notification(&rec)
                    || map::is_queued_prompt(&rec)
                    || map::is_local_command(&rec)
                    || map::is_compact_summary(&rec)
                    || map::is_goal_status(&rec));
            // The claim first: it uses up the input the record stands for, which would
            // otherwise later take a message with the same text from someone else.
            if self.own.claim(runtime, uuid, typed.as_deref()) || reported {
                if map::is_compact_summary(&rec) {
                    self.boundaries.remove(path);
                }
                if let Some(f) = self.track(path, runtime, link, &rec) {
                    out.push(wrap(f, row.shown_title()));
                }
                if matches!(rec, Record::User(_)) {
                    row.last_prompt =
                        map::prompt_id(&map::record_events(&rec, None)).or(row.last_prompt);
                }
                self.held.remove(&uuid);
                pos = end;
                continue;
            }
            if live {
                let first = *self.held.entry(uuid).or_insert(now);
                if now.duration_since(first) < self.grace {
                    break; // may still turn out ours
                }
                // With the registry only a holder releases the session (T25): the CLI writes
                // records of its own that stream-json does not repeat (`/compact`), so an
                // unknown uuid is no evidence of another writer; the record goes out as any
                // other, with `held_by`, which keeps the hub from locking.
                if !self.registry {
                    if self.signalled.insert(runtime) {
                        tracing::info!(runtime_session_id = %runtime, record = %uuid, "another writer continues a session the worker runs");
                        out.push(Output::ForeignWriter {
                            runtime_session_id: runtime,
                        });
                    }
                    break;
                }
                tracing::info!(runtime_session_id = %runtime, record = %uuid, "record the worker's process did not report; no holder, so not another writer");
            }
            if let Some(f) = self.track(path, runtime, link, &rec) {
                out.push(wrap(f, row.shown_title()));
            }
            let events = match &rec {
                Record::User(m) if map::is_compact_summary(&rec) => {
                    vec![map::compaction(m, self.boundaries.remove(path))]
                }
                _ => map::record_events(&rec, row.last_prompt),
            };
            // A message typed during a turn is not the turn's input: the answers that follow
            // still reply to its prompt, as from the adapter.
            if matches!(rec, Record::User(_)) {
                row.last_prompt = map::prompt_id(&events).or(row.last_prompt);
            }
            // The hub has this part already (T21).
            let old = skip_until.is_some_and(|t| record_ts(&rec).is_some_and(|ts| ts <= t));
            if !old {
                for event in events {
                    out.push(wrap(event, row.shown_title()));
                }
            }
            self.held.remove(&uuid);
            pos = end;
        }
        if pos == size {
            self.skipping.remove(path);
        }
        row.offset = pos;
        self.save(path, row)
    }
}

/// `<projects>/*/<uuid>.jsonl`: subagent folders and other files are not sessions (SPEC §9).
pub fn transcripts(projects: &Path) -> Vec<(PathBuf, Uuid)> {
    let mut out = Vec::new();
    let Ok(dirs) = std::fs::read_dir(projects) else {
        return out;
    };
    for d in dirs.flatten() {
        if !d.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let Ok(files) = std::fs::read_dir(d.path()) else {
            continue;
        };
        for f in files.flatten() {
            let p = f.path();
            let id = p
                .extension()
                .filter(|e| *e == "jsonl")
                .and_then(|_| p.file_stem()?.to_str()?.parse::<Uuid>().ok());
            if let Some(id) = id {
                if f.file_type().is_ok_and(|t| t.is_file()) {
                    out.push((p, id));
                }
            }
        }
    }
    out.sort();
    out
}

/// The record's own `timestamp`, if it has one.
fn record_ts(rec: &Record) -> Option<DateTime<Utc>> {
    let t = match rec {
        Record::User(m) | Record::Assistant(m) => m.timestamp.as_deref(),
        Record::Attachment(a) => a.timestamp.as_deref(),
        _ => None,
    }?;
    DateTime::parse_from_rfc3339(t)
        .ok()
        .map(|t| t.with_timezone(&Utc))
}

/// A prompt a person typed: what counts as a turn in a line of the tree.
fn is_prompt(rec: &Record) -> bool {
    matches!(rec, Record::User(m) if m.is_main())
        && map::prompt_id(&map::record_events(rec, None)).is_some()
}

/// The record tree of the first `upto` bytes of a transcript (whole lines only).
fn read_tree(path: &Path, upto: u64) -> anyhow::Result<fork::Tree> {
    let mut tree = fork::Tree::default();
    let f = std::fs::File::open(path)?;
    let mut read = 0u64;
    for line in std::io::BufReader::new(f).split(b'\n') {
        let line = line?;
        read += line.len() as u64 + 1;
        if read > upto {
            break;
        }
        let line = String::from_utf8_lossy(&line);
        let Some(link) = hqc_claude_jsonl::link(&line).filter(|l| !l.is_sidechain) else {
            continue;
        };
        let prompt = parse_line(&line).is_ok_and(|r| is_prompt(&r));
        // Forks in there were reported when the lines were first read.
        let _ = tree.add(link.uuid, link.parent_uuid, prompt);
    }
    Ok(tree)
}

/// The folder transcript `path` was written in (SPEC §9): the first recorded `cwd` that
/// encodes to the name of its folder under `projects/` (a transcript copied there from another
/// folder and continued starts with that folder's records), else [`first_recorded_cwd`].
pub(crate) fn read_cwd(path: &Path) -> Option<String> {
    folder_cwd(path, 0)
        .ok()
        .and_then(|(c, _)| c)
        .or_else(|| first_recorded_cwd(path))
}

/// `cwd` of the first record that has one, reading at most [`CWD_LINES`] lines.
fn first_recorded_cwd(path: &Path) -> Option<String> {
    let f = std::fs::File::open(path).ok()?;
    std::io::BufReader::new(f)
        .lines()
        .take(CWD_LINES)
        .map_while(Result::ok)
        .find_map(|l| hqc_claude_jsonl::first_cwd(&l))
}

/// `cwd` encodes to the name of the folder of transcript `path`: Claude Code keeps a
/// transcript under the folder it was started in.
fn in_folder(path: &Path, cwd: &str) -> bool {
    path.parent()
        .and_then(Path::file_name)
        .is_some_and(|f| f == encode_project_dir(cwd).as_str())
}

/// From byte `from` of transcript `path`, the first recorded `cwd` that is its folder
/// ([`in_folder`]), and the end of the last whole line read: a line still being written is
/// searched again.
fn folder_cwd(path: &Path, from: u64) -> std::io::Result<(Option<String>, u64)> {
    let mut f = std::io::BufReader::new(std::fs::File::open(path)?);
    f.seek(SeekFrom::Start(from))?;
    let (mut pos, mut line) = (from, Vec::new());
    loop {
        line.clear();
        let n = f.read_until(b'\n', &mut line)?;
        if line.last() != Some(&b'\n') {
            return Ok((None, pos));
        }
        pos += n as u64;
        let cwd = hqc_claude_jsonl::first_cwd(&String::from_utf8_lossy(&line));
        if let Some(c) = cwd.filter(|c| in_folder(path, c)) {
            return Ok((Some(c), pos));
        }
    }
}

/// `workspace.list_candidates` (SPEC §9.1): transcripts grouped by working directory, only
/// directories `inside` accepts (the worker's `allowed_roots`), sorted by path.
pub fn candidates(
    projects: &Path,
    store: &Store,
    inside: impl Fn(&Path) -> bool,
) -> CandidatesResult {
    let mut by_cwd: BTreeMap<String, (u32, SystemTime)> = BTreeMap::new();
    for (path, _) in transcripts(projects) {
        let cwd = match store.get(&path) {
            // A row not settled in its folder is read anew (SPEC §9).
            Ok(Some(FileRow { cwd: Some(c), .. })) if in_folder(&path, &c) => c,
            Ok(row) => {
                let Some(c) = read_cwd(&path) else { continue };
                let mut row = row.unwrap_or_default();
                row.cwd = Some(c.clone());
                if let Err(e) = store.put(&path, &row) {
                    tracing::warn!("mirror state: {e:#}");
                }
                c
            }
            Err(e) => {
                tracing::warn!("mirror state: {e:#}");
                continue;
            }
        };
        if !inside(Path::new(&cwd)) {
            continue;
        }
        let mtime = std::fs::metadata(&path)
            .and_then(|m| m.modified())
            .unwrap_or(SystemTime::UNIX_EPOCH);
        let e = by_cwd.entry(cwd).or_insert((0, SystemTime::UNIX_EPOCH));
        e.0 += 1;
        e.1 = e.1.max(mtime);
    }
    CandidatesResult {
        candidates: by_cwd
            .into_iter()
            .map(|(path, (n, t))| Candidate {
                path,
                sessions_count: n,
                last_active: DateTime::<Utc>::from(t),
            })
            .collect(),
    }
}

/// `mirror.set` from the supervisor.
#[derive(Debug)]
pub enum MirrorCmd {
    Set {
        path: PathBuf,
        enabled: bool,
        since: Vec<(Uuid, DateTime<Utc>)>,
    },
    /// `error mirror_quota` on a record of this transcript ([`Mirror::defer`]).
    Defer { runtime_session_id: Uuid },
    /// The conversation file at `path` is about to go to another worker ([`Mirror::handoff`]):
    /// answered with its row once what it holds is out and the row stands at its end.
    Handoff {
        path: PathBuf,
        runtime_session_id: Uuid,
        /// The folder of the session, for a row that has none yet.
        cwd: String,
        reply: oneshot::Sender<anyhow::Result<FileRow>>,
    },
    /// A conversation file is to be put at `path`: its row is written first ([`Mirror::adopt`]).
    Adopt {
        path: PathBuf,
        row: FileRow,
        reply: oneshot::Sender<anyhow::Result<()>>,
    },
    /// The conversation file at `path` is gone, or never came ([`Mirror::forget`]).
    Forget {
        path: PathBuf,
        reply: oneshot::Sender<anyhow::Result<()>>,
    },
}

/// What the supervisor needs of the mirror: its commands and, for candidates, the state.
#[derive(Clone)]
pub struct MirrorHandle {
    pub cmds: mpsc::UnboundedSender<MirrorCmd>,
    pub store: Arc<Store>,
    pub projects: PathBuf,
    /// `<claude config>/sessions`, read before a transcript moves ([`relocate::Registry`]);
    /// `None`: not looked at.
    pub sessions: Option<PathBuf>,
    /// The worker's own agent processes, shared with the adapter.
    pub own: Arc<OwnRecords>,
}

/// The mirror task: a poll every `every` and right after `mirror.set`; events go to the
/// outbox, foreign writers and holders to the supervisor. The commands end, and `stop`
/// comes, once the agents are down: one more poll then reads what they wrote last, while
/// [`OwnRecords`] still knows it as theirs; the next worker would take it for another
/// writer's.
pub async fn run(
    mut mirror: Mirror,
    mut cmds: mpsc::UnboundedReceiver<MirrorCmd>,
    link: HubLink,
    supervisor: mpsc::Sender<Inbound>,
    every: Duration,
    stop: CancellationToken,
) {
    let mut tick = tokio::time::interval(every);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut last = false;
    while !last {
        tokio::select! {
            _ = stop.cancelled() => last = true,
            c = cmds.recv() => match c {
                Some(MirrorCmd::Set { path, enabled, since }) => mirror.set(path, enabled, since),
                Some(MirrorCmd::Defer { runtime_session_id }) => {
                    if let Err(e) = mirror.defer(runtime_session_id, Instant::now()) {
                        tracing::warn!(%runtime_session_id, "mirror: {e:#}");
                    }
                    continue;
                }
                Some(MirrorCmd::Handoff { path, runtime_session_id, cwd, reply }) => {
                    let r = tokio::task::spawn_blocking(move || {
                        let mut out = Vec::new();
                        let row = mirror.handoff(
                            &path,
                            runtime_session_id,
                            &cwd,
                            Instant::now(),
                            SystemTime::now(),
                            &mut out,
                        );
                        (mirror, row, out)
                    })
                    .await;
                    let (back, row, out) = match r {
                        Ok(v) => v,
                        // As a poll that panics, with the mirror gone: the export is answered.
                        Err(e) => {
                            tracing::error!("mirror handoff panicked: {e}");
                            let _ = reply.send(Err(anyhow::anyhow!("handoff: {e}")));
                            return;
                        }
                    };
                    mirror = back;
                    emit(out, &link, &supervisor).await;
                    let _ = reply.send(row);
                    continue;
                }
                Some(MirrorCmd::Adopt { path, row, reply }) => {
                    let _ = reply.send(mirror.adopt(&path, row));
                    continue;
                }
                Some(MirrorCmd::Forget { path, reply }) => {
                    let _ = reply.send(mirror.forget(&path));
                    continue;
                }
                None => last = true,
            },
            _ = tick.tick() => {}
        }
        let r = tokio::task::spawn_blocking(move || {
            let out = mirror.poll(Instant::now(), SystemTime::now());
            (mirror, out)
        })
        .await;
        let out;
        (mirror, out) = match r {
            Ok(v) => v,
            Err(e) => {
                tracing::error!("mirror poll panicked: {e}");
                return;
            }
        };
        emit(out, &link, &supervisor).await;
    }
}

/// Events go to the outbox; foreign writers and holders to the supervisor, holders to the hub too.
async fn emit(out: Vec<Output>, link: &HubLink, supervisor: &mpsc::Sender<Inbound>) {
    for o in out {
        match o {
            Output::Event(e) => {
                if let Err(err) = link.mirror_event(*e) {
                    tracing::error!("outbox write failed, mirrored event lost: {err:#}");
                }
            }
            Output::ForeignWriter { runtime_session_id } => {
                let _ = supervisor
                    .send(Inbound::ForeignWriter { runtime_session_id })
                    .await;
            }
            Output::Holder {
                runtime_session_id,
                held_by,
            } => {
                // To the hub behind the events of earlier polls, which carry the
                // holder they saw; to the supervisor to release a session it runs.
                if let Err(err) = link.holder_report(runtime_session_id, held_by.clone()) {
                    tracing::error!("outbox write failed, holder report lost: {err:#}");
                }
                let _ = supervisor
                    .send(Inbound::Holder {
                        runtime_session_id,
                        held_by,
                    })
                    .await;
            }
        }
    }
}

// Some tests are Unix only (their fixtures are), and so are the helpers they share.
#[cfg_attr(not(unix), allow(dead_code, unused_imports))]
#[cfg(test)]
mod tests;
