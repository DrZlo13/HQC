//! A session's conversation file goes to another worker through the hub: this worker's side.
//!
//! Only the conversation file (`<config>/projects/<encoded cwd>/<uuid>.jsonl`) travels, cut
//! into parts of [`TRANSFER_PART_BYTES`](hqc_proto::frame::TRANSFER_PART_BYTES) at most. The
//! hub never sees a path it could use: it names a transfer, and each worker works out the paths
//! from its own folders (the hub is not trusted with the file system, as in
//! [`crate::mirror::relocate`]).
//!
//! The worker that hands the file out ([`Transfers::export`]) refuses while the session's agent
//! or queue is alive, waits for its queue to the hub to empty of the session's entries, finds
//! exactly one file of that uuid whose folder lies inside `allowed_roots`, refuses a file a live
//! process outside the worker holds open or over [`MAX_TRANSFER_BYTES`], lets the mirror read it
//! to its end and put its row there (what is written to it after this, someone continued
//! elsewhere), and uploads it part by part while counting its sha256. It remembers the file by
//! its size, device, inode and time of change, and deletes it later ([`Transfers::drop_copy`])
//! only if it is still that file.
//!
//! The worker that takes it in ([`Transfers::import`]) puts it down as
//! `.<uuid>.<transfer_id>.jsonl.hqc-part` beside the place [`transcript_path`] gives (the place
//! the adapter looks at when it starts the agent; the name does not end in `.jsonl`, so neither
//! the mirror nor Claude Code see it), checks its size and sha256, has the mirror write the row
//! of the final path first (as the mirror keeps rows in memory, through its task), and only then
//! links the file into place, without ever overwriting one. Any copy of that conversation on the
//! machine is refused: [`error_code::COPY_EXISTS`]. A failure removes the part file and the row.

use std::collections::HashMap;
use std::future::Future;
use std::io::SeekFrom;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use hqc_proto::disk::free_bytes;
use hqc_proto::frame::{
    error_code, transfer_parts, Dropped, DroppedResult, Exported, ExportedResult, Imported,
    ImportedResult, RequestResult, ResultBody, TranscriptDrop, TranscriptExport, TranscriptImport,
    TranscriptSize, TranscriptSizeRequest, TranscriptSizeResult, WireError, WorkerFrame,
    MAX_TRANSFER_BYTES, TRANSFER_BYTES_HEADER, TRANSFER_PART_BYTES,
};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::adapter::claude_code::paths::{has_task_files, transcript_path};
use crate::link::HubLink;
use crate::mirror::relocate::{self, Found, Registry};
use crate::mirror::store::FileRow;
use crate::mirror::{holders, MirrorCmd, MirrorHandle};
use crate::token::Secret;

/// How long an export waits for the worker's queue to the hub to hold nothing of the session.
const OUTBOX_WAIT: Duration = Duration::from_secs(30);

/// The pauses before the retries of a part that did not go through: three retries.
const RETRY_PAUSES: [Duration; 3] = [
    Duration::from_secs(2),
    Duration::from_secs(4),
    Duration::from_secs(8),
];

/// The end of the name of a part file; the full name is `.<uuid>.<transfer_id>.jsonl.hqc-part`,
/// one per transfer: an import that was dropped but has not stopped yet removes its own file, not
/// that of the next import of the same conversation.
const PART_SUFFIX: &str = ".jsonl.hqc-part";

/// A part whose answer, or whose body between two pieces, stops for this long is fetched again.
const PART_STALL: Duration = Duration::from_secs(60);

/// What a worker needs from its surroundings to serve a transfer frame.
#[derive(Clone)]
pub struct Env {
    pub link: HubLink,
    /// `None`: the worker keeps no conversation files.
    pub mirror: Option<MirrorHandle>,
    pub roots: Vec<PathBuf>,
}

/// Why a transfer frame is refused: becomes the frame's `error`.
#[derive(Debug)]
pub struct Refusal {
    code: &'static str,
    message: String,
    retryable: bool,
    details: Option<serde_json::Value>,
}

impl Refusal {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            retryable: false,
            details: None,
        }
    }

    fn retryable(mut self) -> Self {
        self.retryable = true;
        self
    }

    fn frame(self) -> WorkerFrame {
        WorkerFrame::Error(WireError {
            code: self.code.into(),
            message: self.message,
            retryable: self.retryable,
            details: self.details,
        })
    }
}

type Answer = Result<ResultBody, Refusal>;

/// A file as it was when handed out or put down: a change of any of these is another file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileId {
    size: u64,
    dev: u64,
    ino: u64,
    mtime: (i64, i64),
}

impl FileId {
    #[cfg(unix)]
    fn of(m: &std::fs::Metadata) -> Self {
        use std::os::unix::fs::MetadataExt;
        Self {
            size: m.len(),
            dev: m.dev(),
            ino: m.ino(),
            mtime: (m.mtime(), m.mtime_nsec()),
        }
    }

    /// Windows has no stable volume and file index on `Metadata`: the creation time stands in
    /// for the inode (a file put back in its place is a new one), the last write for `mtime`.
    #[cfg(windows)]
    fn of(m: &std::fs::Metadata) -> Self {
        use std::os::windows::fs::MetadataExt;
        Self {
            size: m.len(),
            dev: 0,
            ino: m.creation_time(),
            mtime: (m.last_write_time() as i64, 0),
        }
    }
}

/// A file this process handed out.
struct Handed {
    uuid: Uuid,
    path: PathBuf,
    id: FileId,
}

/// A file this process took in, or is taking in.
enum Taken {
    /// Coming down; cancelled by a drop, which stops the import at once.
    Coming { uuid: Uuid, stop: CancellationToken },
    Placed {
        uuid: Uuid,
        path: PathBuf,
        id: FileId,
    },
}

/// The transfers of this process of the worker, and the hub address and token they go by.
pub struct Transfers {
    http: reqwest::Client,
    hub_url: String,
    token: Secret,
    pauses: Vec<Duration>,
    part_stall: Duration,
    outbox_wait: Duration,
    /// Free bytes on the disk of a path.
    free: fn(&Path) -> u64,
    handed: Mutex<HashMap<Uuid, Handed>>,
    taken: Mutex<HashMap<Uuid, Taken>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Transfers {
    pub fn new(hub_url: &str, token: Secret) -> Self {
        // No read timeout for a whole part: it is up to 16 MiB on a link of any speed. A try of a
        // part coming down is given up after [`PART_STALL`] without a byte, and the part fetched
        // again. The token must not follow a redirect anywhere else.
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(15))
            .build()
            .expect("reqwest client");
        Self {
            http,
            hub_url: hub_url.trim_end_matches('/').to_string(),
            token,
            pauses: RETRY_PAUSES.to_vec(),
            part_stall: PART_STALL,
            outbox_wait: OUTBOX_WAIT,
            free: free_bytes,
            handed: Mutex::default(),
            taken: Mutex::default(),
        }
    }

    /// Other pauses before the retries of a part than [`RETRY_PAUSES`]; tests.
    pub fn with_pauses(mut self, pauses: Vec<Duration>) -> Self {
        self.pauses = pauses;
        self
    }

    /// Another wait for a part that comes down than [`PART_STALL`]; tests.
    pub fn with_part_stall(mut self, stall: Duration) -> Self {
        self.part_stall = stall;
        self
    }

    /// Another wait for the queue to the hub than [`OUTBOX_WAIT`]; tests.
    pub fn with_outbox_wait(mut self, wait: Duration) -> Self {
        self.outbox_wait = wait;
        self
    }

    /// Another measure of free space than the disk's own; tests.
    pub fn with_free_space(mut self, free: fn(&Path) -> u64) -> Self {
        self.free = free;
        self
    }

    fn part_url(&self, transfer: Uuid, n: u64) -> String {
        format!("{}/worker/transfers/{transfer}/parts/{n}", self.hub_url)
    }

    /// `session.transcript_size`: answers frame `id`.
    pub async fn size(&self, env: Env, id: String, r: TranscriptSizeRequest) {
        let answer = self.size_of(&env, &r.runtime_session_id).await;
        reply(&env.link, &id, r.request_id, answer);
    }

    /// `session.export`: answers frame `id`. `running`: whether the session's agent runs, has
    /// input queued or waits for a slot, asked of the session only when the frame comes.
    pub async fn export(
        &self,
        env: Env,
        id: String,
        r: TranscriptExport,
        running: impl Future<Output = bool>,
    ) {
        let (request_id, session_id) = (r.request_id.clone(), r.session_id);
        let (answer, uuid) = match parse_uuid(&r.runtime_session_id) {
            Ok(uuid) => (self.export_file(&env, &r, uuid, running).await, Some(uuid)),
            Err(e) => (Err(e), None),
        };
        let frame = frame_of(request_id, answer);
        match uuid {
            // After the entries the mirror's read of the file wrote: the hub must have them
            // before it switches the session.
            Some(uuid) => env
                .link
                .reply_input(session_id, Some(&uuid.to_string()), &id, frame),
            None => env.link.reply(&id, frame),
        }
    }

    /// `session.import`: answers frame `id`.
    pub async fn import(&self, env: Env, id: String, r: TranscriptImport) {
        let request_id = r.request_id.clone();
        let answer = self.take_in(&env, r).await;
        env.link.reply(&id, frame_of(request_id, answer));
    }

    /// `session.drop_transcript`: answers frame `id`.
    pub async fn drop_copy(&self, env: Env, id: String, r: TranscriptDrop) {
        let request_id = r.request_id.clone();
        let answer = self.drop_one(&env, r).await;
        env.link.reply(&id, frame_of(request_id, answer));
    }

    async fn size_of(&self, env: &Env, runtime: &str) -> Answer {
        let uuid = parse_uuid(runtime)?;
        let m = mirror(env)?.clone();
        let free = self.free;
        let size = blocking(move || {
            let free_bytes = free(&m.projects);
            let Some(path) = locate(&m, uuid)? else {
                return Ok(TranscriptSize {
                    path: None,
                    transcript_bytes: 0,
                    folder_bytes: 0,
                    held: false,
                    free_bytes,
                });
            };
            let meta = std::fs::metadata(&path).map_err(|e| io(path.display(), e))?;
            Ok(TranscriptSize {
                transcript_bytes: meta.len(),
                folder_bytes: dir_bytes(&path.with_file_name(uuid.to_string())),
                held: holder(&m, uuid).is_some(),
                path: Some(path.to_string_lossy().into_owned()),
                free_bytes,
            })
        })
        .await?;
        Ok(ResultBody::TranscriptSize(TranscriptSizeResult {
            transcript_size: size,
        }))
    }

    async fn export_file(
        &self,
        env: &Env,
        r: &TranscriptExport,
        uuid: Uuid,
        running: impl Future<Output = bool>,
    ) -> Answer {
        check_part_bytes(r.part_bytes)?;
        let m = mirror(env)?.clone();
        if running.await {
            return Err(Refusal::new(
                error_code::STILL_RUNNING,
                "the session's agent runs, has input queued or waits for a slot",
            ));
        }
        if !env
            .link
            .outbox_clear_of(r.session_id, &uuid.to_string(), self.outbox_wait)
            .await
        {
            return Err(Refusal::new(
                error_code::OUTBOX_BUSY,
                "this worker's queue to the hub still holds entries of the session",
            )
            .retryable());
        }
        let (mm, roots) = (m.clone(), env.roots.clone());
        let (path, cwd, id) = blocking(move || {
            let Some(path) = locate(&mm, uuid)? else {
                return Err(Refusal::new(
                    error_code::NOT_FOUND,
                    format!("this worker has no conversation file of {uuid}"),
                ));
            };
            let (_, real) = relocate::folder(&mm.store, &path)
                .map_err(|e| Refusal::new(error_code::NOT_FOUND, format!("{e:#}")))?;
            if !relocate::inside(&roots, &real) {
                return Err(Refusal::new(
                    error_code::OUTSIDE_ROOTS,
                    format!(
                        "the conversation {uuid} was written in {}, outside allowed_roots",
                        real.display()
                    ),
                ));
            }
            if let Some(h) = holder(&mm, uuid) {
                return Err(Refusal::new(
                    error_code::HELD,
                    format!(
                        "the conversation {uuid} is open in a Claude Code process outside hqc ({}, pid {})",
                        h.entrypoint, h.pid
                    ),
                ));
            }
            let meta = std::fs::metadata(&path).map_err(|e| io(path.display(), e))?;
            if meta.len() > MAX_TRANSFER_BYTES {
                return Err(Refusal::new(
                    error_code::TOO_LARGE,
                    format!(
                        "the conversation file is {} bytes, more than {MAX_TRANSFER_BYTES}",
                        meta.len()
                    ),
                ));
            }
            Ok((path, real.to_string_lossy().into_owned(), FileId::of(&meta)))
        })
        .await?;
        // What the file holds goes out as the mirror always sends it, and its row stands at the
        // end of it, before the file is up.
        let (reply, rx) = oneshot::channel();
        send_mirror(
            &m,
            MirrorCmd::Handoff {
                path: path.clone(),
                runtime_session_id: uuid,
                cwd,
                reply,
            },
        )?;
        let row = answered(rx).await?;
        check_unchanged(&path, id, "while the mirror read it")?;

        let parts = transfer_parts(id.size, r.part_bytes);
        let mut hasher = Sha256::new();
        for n in 0..parts {
            let off = n * r.part_bytes;
            let len = id.size.saturating_sub(off).min(r.part_bytes);
            hasher = self
                .put_part(r.transfer_id, n, &path, (off, len), id.size, hasher)
                .await?;
        }
        check_unchanged(&path, id, "while it went up")?;
        lock(&self.handed).insert(r.transfer_id, Handed { uuid, path, id });
        let task_list = m
            .projects
            .parent()
            .is_some_and(|config| has_task_files(config, &uuid));
        Ok(ResultBody::Exported(ExportedResult {
            exported: Exported {
                bytes: id.size,
                sha256: format!("{:x}", hasher.finalize()),
                title: row.title,
                custom_title: row.custom_title,
                last_prompt: row.last_prompt,
                task_list,
            },
        }))
    }

    /// Part `n` of the file, bytes `(off, len)`, up to the hub; `hasher` with the part counted.
    async fn put_part(
        &self,
        transfer: Uuid,
        n: u64,
        path: &Path,
        range: (u64, u64),
        total: u64,
        hasher: Sha256,
    ) -> Result<Sha256, Refusal> {
        let mut retry = 0;
        loop {
            match self
                .put_once(transfer, n, path, range, total, hasher.clone())
                .await
            {
                Ok(h) => return Ok(h),
                Err(e) if retry < self.pauses.len() && e.retries() => {
                    tracing::warn!(%transfer, part = n, "part not up, again in {:?}: {e}", self.pauses[retry]);
                    tokio::time::sleep(self.pauses[retry]).await;
                    retry += 1;
                }
                Err(e) => return Err(e.refusal(transfer, n)),
            }
        }
    }

    async fn put_once(
        &self,
        transfer: Uuid,
        n: u64,
        path: &Path,
        (off, len): (u64, u64),
        total: u64,
        hasher: Sha256,
    ) -> Result<Sha256, PartError> {
        use futures_util::StreamExt;
        let mut file = tokio::fs::File::open(path)
            .await
            .map_err(PartError::Local)?;
        file.seek(SeekFrom::Start(off))
            .await
            .map_err(PartError::Local)?;
        // The body is read as it goes: what it hashes is what the hub is given.
        let seen = Arc::new(Mutex::new((hasher, 0u64)));
        let counted = seen.clone();
        let stream = tokio_util::io::ReaderStream::new(file.take(len)).map(move |chunk| {
            if let Ok(bytes) = &chunk {
                let mut g = lock(&counted);
                g.0.update(bytes);
                g.1 += bytes.len() as u64;
            }
            chunk
        });
        let resp = self
            .http
            .put(self.part_url(transfer, n))
            .bearer_auth(self.token.expose())
            .header(reqwest::header::CONTENT_LENGTH, len)
            .header(TRANSFER_BYTES_HEADER, total)
            .body(reqwest::Body::wrap_stream(stream))
            .send()
            .await
            .map_err(|e| PartError::Net(format!("{e}")))?;
        if !resp.status().is_success() {
            return Err(PartError::Net(format!(
                "the hub answered {}",
                resp.status()
            )));
        }
        let (hasher, read) = {
            let g = lock(&seen);
            (g.0.clone(), g.1)
        };
        if read != len {
            return Err(PartError::Wrong(format!(
                "the file gave {read} of {len} bytes"
            )));
        }
        Ok(hasher)
    }

    async fn take_in(&self, env: &Env, r: TranscriptImport) -> Answer {
        let uuid = parse_uuid(&r.runtime_session_id)?;
        check_part_bytes(r.part_bytes)?;
        if r.bytes > MAX_TRANSFER_BYTES {
            return Err(Refusal::new(
                error_code::TOO_LARGE,
                format!("{} bytes are more than {MAX_TRANSFER_BYTES}", r.bytes),
            ));
        }
        if r.sha256.len() != 64 || !r.sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(Refusal::new(
                error_code::INVALID_FRAME,
                "sha256 is not 64 hex digits",
            ));
        }
        let m = mirror(env)?.clone();
        {
            let taken = lock(&self.taken);
            match taken.get(&r.transfer_id) {
                // The frame came again after its answer was lost.
                Some(Taken::Placed { path, .. }) => return Ok(imported(path)),
                Some(Taken::Coming { .. }) => {
                    return Err(Refusal::new(
                        error_code::INTERNAL,
                        "this transfer is coming down already",
                    )
                    .retryable())
                }
                None => {}
            }
        }
        let (mm, roots, folder, bytes, free, transfer) = (
            m.clone(),
            env.roots.clone(),
            r.workspace_path.clone(),
            r.bytes,
            self.free,
            r.transfer_id,
        );
        let (dest, part, real) = blocking(move || {
            let given = Path::new(&folder);
            if !given.is_absolute() {
                return Err(Refusal::new(
                    error_code::INVALID_FRAME,
                    "workspace_path is not an absolute path",
                ));
            }
            // Without Windows' `\\?\` prefix, as the roots it is checked against.
            let real = crate::sys::canonical(given)
                .ok()
                .filter(|p| p.is_dir())
                .ok_or_else(|| {
                    Refusal::new(
                        error_code::NOT_FOUND,
                        format!("the folder {folder} is not on this worker"),
                    )
                })?;
            if !relocate::inside(&roots, &real) {
                return Err(Refusal::new(
                    error_code::OUTSIDE_ROOTS,
                    format!("the folder {} is outside allowed_roots", real.display()),
                ));
            }
            let config = config_dir(&mm)?;
            let dest = transcript_path(config, &real, &uuid);
            let found = match relocate::find(&mm.projects, uuid) {
                Found::Nowhere => None,
                Found::One(p) => Some(p),
                Found::Many(many) => many.into_iter().next(),
            };
            let found = found.or_else(|| dest.symlink_metadata().is_ok().then(|| dest.clone()));
            if let Some(p) = found {
                return Err(copy_exists(uuid, &p));
            }
            let parent = dest.parent().ok_or_else(|| {
                Refusal::new(error_code::INTERNAL, "the conversation file has no folder")
            })?;
            std::fs::create_dir_all(parent).map_err(|e| io(parent.display(), e))?;
            let free = free(parent);
            if free < bytes {
                return Err(Refusal::new(
                    error_code::NO_SPACE,
                    format!("{free} bytes are free for a file of {bytes}"),
                ));
            }
            let part = parent.join(format!(".{uuid}.{transfer}{PART_SUFFIX}"));
            Ok((dest, part, real))
        })
        .await?;
        let stop = CancellationToken::new();
        lock(&self.taken).insert(
            r.transfer_id,
            Taken::Coming {
                uuid,
                stop: stop.clone(),
            },
        );
        match self
            .fetch_and_place(&m, &r, uuid, (&dest, &part, &real), &stop)
            .await
        {
            Ok(id) => {
                // A drop that came while the file was being placed took this import's entry,
                // and has answered that nothing of it is left: the copy goes, with its row.
                let kept = {
                    let mut taken = lock(&self.taken);
                    let coming = matches!(
                        taken.get(&r.transfer_id),
                        Some(Taken::Coming { stop, .. }) if !stop.is_cancelled()
                    );
                    if coming {
                        taken.insert(
                            r.transfer_id,
                            Taken::Placed {
                                uuid,
                                path: dest.clone(),
                                id,
                            },
                        );
                    }
                    coming
                };
                if !kept {
                    if let Err(e) = delete_copy(&m, uuid, dest.clone(), id).await {
                        tracing::warn!(%uuid, path = %dest.display(), "a dropped import's copy not deleted: {}", e.message);
                    }
                    return Err(Refusal::new(
                        error_code::INTERNAL,
                        format!("transfer {} was dropped", r.transfer_id),
                    ));
                }
                tracing::info!(%uuid, path = %dest.display(), bytes = r.bytes, "conversation file taken in");
                Ok(imported(&dest))
            }
            Err(e) => {
                lock(&self.taken).remove(&r.transfer_id);
                Err(e)
            }
        }
    }

    /// Fetches the file into `part`, has its row written, links it to `dest`; a failure leaves
    /// neither the part file nor the row.
    async fn fetch_and_place(
        &self,
        m: &MirrorHandle,
        r: &TranscriptImport,
        uuid: Uuid,
        (dest, part, real): (&Path, &Path, &Path),
        stop: &CancellationToken,
    ) -> Result<FileId, Refusal> {
        let mut adopted = false;
        let done = async {
            self.fetch(r, part, stop).await?;
            let row = FileRow {
                cwd: Some(real.to_string_lossy().into_owned()),
                offset: r.bytes,
                last_prompt: r.last_prompt,
                title: r.title.clone(),
                custom_title: r.custom_title.clone(),
            };
            let (reply, rx) = oneshot::channel();
            send_mirror(
                m,
                MirrorCmd::Adopt {
                    path: dest.to_path_buf(),
                    row,
                    reply,
                },
            )?;
            answered(rx).await?;
            adopted = true;
            let (from, to) = (part.to_path_buf(), dest.to_path_buf());
            blocking(move || place(&from, &to, uuid)).await
        }
        .await;
        if done.is_err() {
            let _ = std::fs::remove_file(part);
            if adopted {
                let _ = mirror_forget(m, dest).await;
            }
        }
        done
    }

    /// The parts, one after another, into a new file at `part`; its size and sha256 checked.
    async fn fetch(
        &self,
        r: &TranscriptImport,
        part: &Path,
        stop: &CancellationToken,
    ) -> Result<(), Refusal> {
        let _ = std::fs::remove_file(part);
        let std_file = {
            let mut o = std::fs::OpenOptions::new();
            o.write(true).create_new(true);
            // On Windows the file takes the folder's ACL: the user's profile, closed to others.
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
            o.open(part).map_err(|e| io(part.display(), e))?
        };
        let mut file = tokio::fs::File::from_std(std_file);
        let mut hasher = Sha256::new();
        for n in 0..transfer_parts(r.bytes, r.part_bytes) {
            let off = n * r.part_bytes;
            let len = r.bytes.saturating_sub(off).min(r.part_bytes);
            hasher = self
                .get_part(r.transfer_id, n, &mut file, (off, len), hasher, stop)
                .await?;
        }
        file.sync_all().await.map_err(|e| io(part.display(), e))?;
        drop(file);
        if format!("{:x}", hasher.finalize()) != r.sha256.to_ascii_lowercase() {
            return Err(Refusal::new(
                error_code::TRANSFER_MISMATCH,
                "the sha256 of what came down is not the one the frame names",
            ));
        }
        Ok(())
    }

    /// Part `n` from the hub into `file` at `off`; `hasher` with the part counted.
    async fn get_part(
        &self,
        transfer: Uuid,
        n: u64,
        file: &mut tokio::fs::File,
        range: (u64, u64),
        hasher: Sha256,
        stop: &CancellationToken,
    ) -> Result<Sha256, Refusal> {
        let mut retry = 0;
        loop {
            if stop.is_cancelled() {
                return Err(PartError::Stopped.refusal(transfer, n));
            }
            match self
                .get_once(transfer, n, file, range, hasher.clone(), stop)
                .await
            {
                Ok(h) => return Ok(h),
                Err(e) if retry < self.pauses.len() && e.retries() => {
                    tracing::warn!(%transfer, part = n, "part not down, again in {:?}: {e}", self.pauses[retry]);
                    tokio::select! {
                        biased;
                        () = stop.cancelled() => return Err(PartError::Stopped.refusal(transfer, n)),
                        () = tokio::time::sleep(self.pauses[retry]) => {}
                    }
                    retry += 1;
                }
                Err(e) => return Err(e.refusal(transfer, n)),
            }
        }
    }

    async fn get_once(
        &self,
        transfer: Uuid,
        n: u64,
        file: &mut tokio::fs::File,
        (off, len): (u64, u64),
        mut hasher: Sha256,
        stop: &CancellationToken,
    ) -> Result<Sha256, PartError> {
        // A part that failed halfway is written again from its start.
        file.set_len(off).await.map_err(PartError::Local)?;
        file.seek(SeekFrom::Start(off))
            .await
            .map_err(PartError::Local)?;
        let request = self
            .http
            .get(self.part_url(transfer, n))
            .bearer_auth(self.token.expose())
            .send();
        let mut resp = self
            .unless_stopped(stop, request)
            .await?
            .map_err(|e| PartError::Net(format!("{e}")))?;
        if !resp.status().is_success() {
            return Err(PartError::Net(format!(
                "the hub answered {}",
                resp.status()
            )));
        }
        if resp.content_length().is_some_and(|c| c != len) {
            return Err(PartError::Wrong(format!(
                "the hub's part is {:?} bytes, not {len}",
                resp.content_length()
            )));
        }
        let mut got = 0u64;
        while let Some(chunk) = self
            .unless_stopped(stop, resp.chunk())
            .await?
            .map_err(|e| PartError::Net(format!("{e}")))?
        {
            got += chunk.len() as u64;
            if got > len {
                return Err(PartError::Wrong(format!("more than {len} bytes")));
            }
            hasher.update(&chunk);
            file.write_all(&chunk).await.map_err(PartError::Local)?;
        }
        if got != len {
            return Err(PartError::Wrong(format!("{got} of {len} bytes")));
        }
        Ok(hasher)
    }

    /// `fut`, a step of a part coming down, unless the transfer is dropped first or the step
    /// takes [`Transfers::part_stall`].
    async fn unless_stopped<T>(
        &self,
        stop: &CancellationToken,
        fut: impl Future<Output = T>,
    ) -> Result<T, PartError> {
        tokio::select! {
            biased;
            () = stop.cancelled() => Err(PartError::Stopped),
            r = tokio::time::timeout(self.part_stall, fut) => r.map_err(|_| {
                PartError::Net(format!(
                    "nothing came from the hub for {} s",
                    self.part_stall.as_secs_f32()
                ))
            }),
        }
    }

    async fn drop_one(&self, env: &Env, r: TranscriptDrop) -> Answer {
        let uuid = parse_uuid(&r.runtime_session_id)?;
        let m = mirror(env)?.clone();
        let handed = lock(&self.handed)
            .get(&r.transfer_id)
            .map(|h| (h.uuid, h.path.clone(), h.id));
        let (of, path, id) = match handed {
            Some(h) => h,
            None => {
                let taken = {
                    let mut taken = lock(&self.taken);
                    match taken.get(&r.transfer_id) {
                        Some(Taken::Coming { uuid: of, stop }) => {
                            check_of(*of, uuid, r.transfer_id)?;
                            stop.cancel();
                            taken.remove(&r.transfer_id);
                            return Ok(dropped());
                        }
                        Some(Taken::Placed { uuid: of, path, id }) => (*of, path.clone(), *id),
                        None => {
                            return Err(Refusal::new(
                                error_code::NOT_FOUND,
                                format!("this worker has no record of transfer {}", r.transfer_id),
                            ))
                        }
                    }
                };
                check_of(taken.0, uuid, r.transfer_id)?;
                delete_copy(&m, uuid, taken.1, taken.2).await?;
                lock(&self.taken).remove(&r.transfer_id);
                return Ok(dropped());
            }
        };
        check_of(of, uuid, r.transfer_id)?;
        delete_copy(&m, uuid, path, id).await?;
        lock(&self.handed).remove(&r.transfer_id);
        Ok(dropped())
    }
}

/// Removes the part files a worker that stopped halfway left under `projects`; how many.
pub fn sweep_parts(projects: &Path) -> usize {
    let mut removed = 0;
    let Ok(dirs) = std::fs::read_dir(projects) else {
        return 0;
    };
    for d in dirs.flatten() {
        let Ok(files) = std::fs::read_dir(d.path()) else {
            continue;
        };
        for f in files.flatten() {
            let name = f.file_name();
            let name = name.to_string_lossy();
            if name.starts_with('.')
                && name.ends_with(PART_SUFFIX)
                && f.file_type().is_ok_and(|t| t.is_file())
                && std::fs::remove_file(f.path()).is_ok()
            {
                removed += 1;
            }
        }
    }
    removed
}

/// Why one try of a part failed.
#[derive(Debug)]
enum PartError {
    /// This worker's own disk.
    Local(std::io::Error),
    /// The connection or the hub's answer.
    Net(String),
    /// The data is not what was agreed.
    Wrong(String),
    /// The transfer was dropped while it came down.
    Stopped,
}

impl std::fmt::Display for PartError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PartError::Local(e) => write!(f, "{e}"),
            PartError::Net(m) | PartError::Wrong(m) => f.write_str(m),
            PartError::Stopped => f.write_str("dropped"),
        }
    }
}

impl PartError {
    /// Another try may succeed.
    fn retries(&self) -> bool {
        matches!(self, PartError::Net(_) | PartError::Wrong(_))
    }

    fn refusal(self, transfer: Uuid, n: u64) -> Refusal {
        match self {
            PartError::Local(e) => io(format!("transfer {transfer}"), e),
            PartError::Net(m) => Refusal::new(
                error_code::INTERNAL,
                format!("part {n} of transfer {transfer}: {m}"),
            )
            .retryable(),
            PartError::Wrong(m) => Refusal::new(
                error_code::TRANSFER_MISMATCH,
                format!("part {n} of transfer {transfer}: {m}"),
            ),
            PartError::Stopped => Refusal::new(
                error_code::INTERNAL,
                format!("transfer {transfer} was dropped"),
            ),
        }
    }
}

fn parse_uuid(s: &str) -> Result<Uuid, Refusal> {
    s.parse().map_err(|_| {
        Refusal::new(
            error_code::INVALID_FRAME,
            format!("runtime_session_id {s:?} is not a UUID"),
        )
    })
}

fn check_part_bytes(part_bytes: u64) -> Result<(), Refusal> {
    if part_bytes == 0 || part_bytes > TRANSFER_PART_BYTES {
        return Err(Refusal::new(
            error_code::INVALID_FRAME,
            format!("part_bytes must be 1 to {TRANSFER_PART_BYTES}"),
        ));
    }
    Ok(())
}

fn check_of(have: Uuid, asked: Uuid, transfer: Uuid) -> Result<(), Refusal> {
    if have != asked {
        return Err(Refusal::new(
            error_code::TRANSFER_MISMATCH,
            format!("transfer {transfer} is of another conversation"),
        ));
    }
    Ok(())
}

fn mirror(env: &Env) -> Result<&MirrorHandle, Refusal> {
    env.mirror.as_ref().ok_or_else(|| {
        Refusal::new(
            error_code::NOT_FOUND,
            "this worker keeps no conversation files",
        )
    })
}

fn config_dir(m: &MirrorHandle) -> Result<&Path, Refusal> {
    m.projects.parent().ok_or_else(|| {
        Refusal::new(
            error_code::INTERNAL,
            "the projects folder has no parent folder",
        )
    })
}

/// The one conversation file of `uuid` under the projects folder.
fn locate(m: &MirrorHandle, uuid: Uuid) -> Result<Option<PathBuf>, Refusal> {
    match relocate::find(&m.projects, uuid) {
        Found::Nowhere => Ok(None),
        Found::One(p) => Ok(Some(p)),
        Found::Many(many) => Err(Refusal::new(
            error_code::INTERNAL,
            format!(
                "{} conversation files of {uuid} under {}",
                many.len(),
                m.projects.display()
            ),
        )),
    }
}

/// The live process outside the worker that has the conversation file open, read now.
fn holder(m: &MirrorHandle, uuid: Uuid) -> Option<holders::Holder> {
    let dir = m.sessions.as_deref()?;
    Registry {
        dir,
        own: &m.own,
        procs: &holders::System,
    }
    .holder(uuid)
}

fn copy_exists(uuid: Uuid, path: &Path) -> Refusal {
    let mut r = Refusal::new(
        error_code::COPY_EXISTS,
        format!(
            "a copy of the conversation {uuid} is already at {}",
            path.display()
        ),
    );
    r.details = Some(serde_json::json!({"path": path.to_string_lossy()}));
    r
}

fn io(what: impl std::fmt::Display, e: std::io::Error) -> Refusal {
    let code = if e.raw_os_error() == Some(libc::ENOSPC) {
        error_code::NO_SPACE
    } else {
        error_code::INTERNAL
    };
    Refusal::new(code, format!("{what}: {e}"))
}

fn imported(path: &Path) -> ResultBody {
    ResultBody::Imported(ImportedResult {
        imported: Imported {
            path: path.to_string_lossy().into_owned(),
        },
    })
}

fn dropped() -> ResultBody {
    ResultBody::Dropped(DroppedResult {
        dropped: Dropped {},
    })
}

fn frame_of(request_id: String, answer: Answer) -> WorkerFrame {
    match answer {
        Ok(body) => WorkerFrame::Result(RequestResult { request_id, body }),
        Err(r) => {
            tracing::info!(%request_id, code = r.code, "transfer frame refused: {}", r.message);
            r.frame()
        }
    }
}

fn reply(link: &HubLink, id: &str, request_id: String, answer: Answer) {
    link.reply(id, frame_of(request_id, answer));
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, Refusal> + Send + 'static,
) -> Result<T, Refusal> {
    tokio::task::spawn_blocking(f).await.unwrap_or_else(|e| {
        Err(Refusal::new(
            error_code::INTERNAL,
            format!("a transfer task failed: {e}"),
        ))
    })
}

fn send_mirror(m: &MirrorHandle, c: MirrorCmd) -> Result<(), Refusal> {
    m.cmds
        .send(c)
        .map_err(|_| Refusal::new(error_code::INTERNAL, "the mirror does not run"))
}

/// The mirror's answer to a command.
async fn answered<T>(rx: oneshot::Receiver<anyhow::Result<T>>) -> Result<T, Refusal> {
    match rx.await {
        Ok(Ok(v)) => Ok(v),
        Ok(Err(e)) => Err(Refusal::new(error_code::INTERNAL, format!("mirror: {e:#}"))),
        Err(_) => Err(Refusal::new(
            error_code::INTERNAL,
            "the mirror stopped before it answered",
        )),
    }
}

async fn mirror_forget(m: &MirrorHandle, path: &Path) -> Result<(), Refusal> {
    let (reply, rx) = oneshot::channel();
    send_mirror(
        m,
        MirrorCmd::Forget {
            path: path.to_path_buf(),
            reply,
        },
    )?;
    answered(rx).await
}

/// The file at `path` is still the one met at `id`.
fn check_unchanged(path: &Path, id: FileId, when: &str) -> Result<(), Refusal> {
    let now = std::fs::metadata(path).map_err(|e| io(path.display(), e))?;
    if FileId::of(&now) != id {
        return Err(Refusal::new(
            error_code::TRANSFER_MISMATCH,
            format!("the conversation file changed {when}"),
        ));
    }
    Ok(())
}

/// Links `part` to `dest` without replacing a file there, then removes `part`.
fn place(part: &Path, dest: &Path, uuid: Uuid) -> Result<FileId, Refusal> {
    match std::fs::hard_link(part, dest) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            return Err(copy_exists(uuid, dest))
        }
        Err(e) => return Err(io(format!("placing {}", dest.display()), e)),
    }
    if let Err(e) = std::fs::remove_file(part) {
        // The sweep at start removes it.
        tracing::warn!(path = %part.display(), "part file not removed: {e}");
    }
    let meta = std::fs::metadata(dest).map_err(|e| io(dest.display(), e))?;
    Ok(FileId::of(&meta))
}

/// Deletes the conversation file at `path` with its `<uuid>/` folder and its mirror row, but
/// only a file that is still the one at `id` and that no process outside the worker holds.
async fn delete_copy(
    m: &MirrorHandle,
    uuid: Uuid,
    path: PathBuf,
    id: FileId,
) -> Result<(), Refusal> {
    let (mm, p) = (m.clone(), path.clone());
    blocking(move || {
        if let Some(h) = holder(&mm, uuid) {
            return Err(Refusal::new(
                error_code::HELD,
                format!(
                    "the conversation {uuid} is open in a Claude Code process outside hqc ({}, pid {})",
                    h.entrypoint, h.pid
                ),
            ));
        }
        match std::fs::metadata(&p) {
            Ok(meta) => {
                if FileId::of(&meta) != id {
                    return Err(Refusal::new(
                        error_code::TRANSFER_MISMATCH,
                        format!("{} changed since the transfer; it is not deleted", p.display()),
                    ));
                }
                std::fs::remove_file(&p).map_err(|e| io(p.display(), e))?;
            }
            // Gone already: what is left of it goes.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(io(p.display(), e)),
        }
        let folder = p.with_file_name(uuid.to_string());
        if folder.symlink_metadata().is_ok_and(|m| m.is_dir()) {
            std::fs::remove_dir_all(&folder).map_err(|e| io(folder.display(), e))?;
        }
        Ok(())
    })
    .await?;
    mirror_forget(m, &path).await?;
    tracing::info!(%uuid, path = %path.display(), "conversation file deleted after its transfer");
    Ok(())
}

/// Bytes of the files under `dir`, symlinks not followed; 0 for no folder.
fn dir_bytes(dir: &Path) -> u64 {
    let mut total = 0;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in entries.flatten() {
            match e.file_type() {
                Ok(t) if t.is_dir() => stack.push(e.path()),
                Ok(t) if t.is_file() => total += e.metadata().map_or(0, |m| m.len()),
                _ => {}
            }
        }
    }
    total
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use tokio::net::TcpListener;

    use super::*;
    use crate::mirror::OwnRecords;
    use crate::outbox::Outbox;

    /// What the test hub answers a request with.
    #[derive(Clone)]
    enum Reply {
        Status(u16),
        Body(Vec<u8>),
        /// Headers for `claimed` bytes, `sent` of them, then the connection closes.
        Cut {
            claimed: usize,
            sent: Vec<u8>,
        },
        /// Headers for the body, and the body once `gate` is notified; the connection stays open
        /// till then.
        Gated {
            body: Vec<u8>,
            gate: Arc<tokio::sync::Notify>,
        },
    }

    /// A hub that answers its n-th request with `replies(n)`; the request count and the bodies
    /// of the requests.
    async fn hub(
        replies: impl Fn(usize) -> Reply + Send + Sync + 'static,
    ) -> (String, Arc<AtomicUsize>, Arc<Mutex<Vec<Vec<u8>>>>) {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        let count = Arc::new(AtomicUsize::new(0));
        let bodies = Arc::new(Mutex::new(Vec::new()));
        let (c, b) = (count.clone(), bodies.clone());
        let replies = Arc::new(replies);
        tokio::spawn(async move {
            while let Ok((mut s, _)) = l.accept().await {
                let (c, b, replies) = (c.clone(), b.clone(), replies.clone());
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut tmp = [0u8; 65536];
                    let end = loop {
                        let n = s.read(&mut tmp).await.unwrap_or(0);
                        if n == 0 {
                            return;
                        }
                        buf.extend_from_slice(&tmp[..n]);
                        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            break i + 4;
                        }
                    };
                    let head = String::from_utf8_lossy(&buf[..end]).to_lowercase();
                    let len: usize = head
                        .lines()
                        .find_map(|l| l.strip_prefix("content-length:")?.trim().parse().ok())
                        .unwrap_or(0);
                    while buf.len() < end + len {
                        let n = s.read(&mut tmp).await.unwrap_or(0);
                        if n == 0 {
                            return;
                        }
                        buf.extend_from_slice(&tmp[..n]);
                    }
                    lock(&b).push(buf[end..end + len].to_vec());
                    let n = c.fetch_add(1, Ordering::SeqCst);
                    let out = match replies(n) {
                        Reply::Status(code) => format!(
                            "HTTP/1.1 {code} X\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        )
                        .into_bytes(),
                        Reply::Body(body) => {
                            let mut o = format!(
                                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                body.len()
                            )
                            .into_bytes();
                            o.extend_from_slice(&body);
                            o
                        }
                        Reply::Cut { claimed, sent } => {
                            let mut o = format!(
                                "HTTP/1.1 200 OK\r\nContent-Length: {claimed}\r\nConnection: close\r\n\r\n"
                            )
                            .into_bytes();
                            o.extend_from_slice(&sent);
                            o
                        }
                        Reply::Gated { body, gate } => {
                            let head = format!(
                                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                body.len()
                            );
                            if s.write_all(head.as_bytes()).await.is_err() {
                                return;
                            }
                            gate.notified().await;
                            body
                        }
                    };
                    let _ = s.write_all(&out).await;
                    let _ = s.shutdown().await;
                });
            }
        });
        (url, count, bodies)
    }

    fn transfers(url: &str) -> Transfers {
        Transfers::new(url, Secret::new("wt_test")).with_pauses(vec![Duration::from_millis(2); 3])
    }

    fn sha(bytes: &[u8]) -> String {
        format!("{:x}", Sha256::digest(bytes))
    }

    fn error_of(r: Refusal) -> (&'static str, bool) {
        (r.code, r.retryable)
    }

    /// A part the hub did not take is sent again after a pause, up to three times; the sha256
    /// counts the part once, however many tries it took, and the hub got the part's bytes.
    #[tokio::test]
    async fn a_part_is_sent_again_and_counted_once() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("f.jsonl");
        let data: Vec<u8> = (0..100u8).collect();
        std::fs::write(&file, &data).unwrap();
        let (url, count, bodies) = hub(|n| {
            if n < 2 {
                Reply::Status(503)
            } else {
                Reply::Status(200)
            }
        })
        .await;
        let t = transfers(&url);
        let first = Sha256::new().chain_update(&data[..30]);
        let h = t
            .put_part(Uuid::new_v4(), 1, &file, (30, 50), 100, first)
            .await
            .unwrap();
        assert_eq!(count.load(Ordering::SeqCst), 3);
        assert!(lock(&bodies).iter().all(|b| b == &data[30..80]));
        assert_eq!(format!("{:x}", h.finalize()), sha(&data[..80]));

        // Still refused after the third retry: given up, and the caller may try again later.
        let (url, count, _) = hub(|_| Reply::Status(503)).await;
        let t = transfers(&url);
        let e = t
            .put_part(Uuid::new_v4(), 0, &file, (0, 10), 100, Sha256::new())
            .await
            .unwrap_err();
        assert_eq!(count.load(Ordering::SeqCst), 4);
        assert_eq!(error_of(e), (error_code::INTERNAL, true));
    }

    /// A part that comes down cut short is fetched again and written from its start, over
    /// what the first try left, after the part before it.
    #[tokio::test]
    async fn a_part_cut_short_comes_down_again() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("part");
        let data: Vec<u8> = (0..100u8).collect();
        let (url, count, _) = hub({
            let data = data.clone();
            move |n| {
                if n == 0 {
                    Reply::Cut {
                        claimed: 70,
                        sent: data[30..50].to_vec(),
                    }
                } else {
                    Reply::Body(data[30..100].to_vec())
                }
            }
        })
        .await;
        let t = transfers(&url);
        let mut file = tokio::fs::File::create(&path).await.unwrap();
        file.write_all(&data[..30]).await.unwrap();
        let h = t
            .get_part(
                Uuid::new_v4(),
                1,
                &mut file,
                (30, 70),
                Sha256::new().chain_update(&data[..30]),
                &CancellationToken::new(),
            )
            .await
            .unwrap();
        file.sync_all().await.unwrap();
        drop(file);
        assert_eq!(count.load(Ordering::SeqCst), 2);
        assert_eq!(std::fs::read(&path).unwrap(), data);
        assert_eq!(format!("{:x}", h.finalize()), sha(&data));
    }

    /// A part of another length than the frame says is not the file: after the retries it is
    /// refused as a mismatch, not as a broken connection.
    #[tokio::test]
    async fn a_part_of_the_wrong_length_is_a_mismatch() {
        let dir = tempfile::tempdir().unwrap();
        let (url, count, _) = hub(|_| Reply::Body(vec![7; 12])).await;
        let t = transfers(&url);
        let mut file = tokio::fs::File::create(dir.path().join("part"))
            .await
            .unwrap();
        let e = t
            .get_part(
                Uuid::new_v4(),
                0,
                &mut file,
                (0, 10),
                Sha256::new(),
                &CancellationToken::new(),
            )
            .await
            .unwrap_err();
        assert_eq!(count.load(Ordering::SeqCst), 4);
        assert_eq!(error_of(e), (error_code::TRANSFER_MISMATCH, false));
    }

    /// A part whose body stops coming is given up at once when its transfer is dropped, and,
    /// with nothing dropped, after the stall on each try: it does not wait for the OS to end the
    /// connection. A drop during the pause before a retry ends it at once too.
    #[tokio::test]
    async fn a_part_that_stops_coming_does_not_hold_the_import() {
        let dir = tempfile::tempdir().unwrap();
        let never = Arc::new(tokio::sync::Notify::new());
        let (url, count, _) = hub({
            let never = never.clone();
            move |_| Reply::Gated {
                body: vec![1; 10],
                gate: never.clone(),
            }
        })
        .await;
        let mut file = tokio::fs::File::create(dir.path().join("part"))
            .await
            .unwrap();
        let wait = Duration::from_secs(10);

        let t = transfers(&url);
        let stop = CancellationToken::new();
        let dropped = tokio::spawn({
            let stop = stop.clone();
            async move {
                tokio::time::sleep(Duration::from_millis(200)).await;
                stop.cancel();
            }
        });
        let e = tokio::time::timeout(
            wait,
            t.get_part(Uuid::new_v4(), 0, &mut file, (0, 10), Sha256::new(), &stop),
        )
        .await
        .expect("a dropped part still waited for its body")
        .unwrap_err();
        dropped.await.unwrap();
        assert!(e.message.contains("was dropped"), "{}", e.message);
        assert_eq!(count.load(Ordering::SeqCst), 1);

        let t = transfers(&url).with_part_stall(Duration::from_millis(200));
        let e = tokio::time::timeout(
            wait,
            t.get_part(
                Uuid::new_v4(),
                0,
                &mut file,
                (0, 10),
                Sha256::new(),
                &CancellationToken::new(),
            ),
        )
        .await
        .expect("a stalled part still waited for its body")
        .unwrap_err();
        assert!(e.message.contains("nothing came"), "{}", e.message);
        assert_eq!(error_of(e), (error_code::INTERNAL, true));
        assert_eq!(count.load(Ordering::SeqCst), 5);

        let t = transfers(&url)
            .with_part_stall(Duration::from_millis(100))
            .with_pauses(vec![Duration::from_secs(60); 3]);
        let stop = CancellationToken::new();
        let dropped = tokio::spawn({
            let stop = stop.clone();
            async move {
                tokio::time::sleep(Duration::from_millis(400)).await;
                stop.cancel();
            }
        });
        let e = tokio::time::timeout(
            wait,
            t.get_part(Uuid::new_v4(), 0, &mut file, (0, 10), Sha256::new(), &stop),
        )
        .await
        .expect("a part dropped during the pause before a retry waited for the pause")
        .unwrap_err();
        dropped.await.unwrap();
        assert!(e.message.contains("was dropped"), "{}", e.message);
        assert_eq!(count.load(Ordering::SeqCst), 6);
    }

    /// Only the part files of a transfer are swept: `.<name>.jsonl.hqc-part`.
    #[test]
    fn the_sweep_removes_part_files_only() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("-some-folder");
        std::fs::create_dir_all(&folder).unwrap();
        let (part, older, jsonl, other, hidden) = (
            folder.join(
                ".0ac7a6fd-7974-49ec-8a6c-8c8d141d6630.019b0d4e-58a5-7f43-9d3e-2a6c1b7e0f11.jsonl.hqc-part",
            ),
            // A part file with no transfer in its name: the sweep goes by the end of the name.
            folder.join(".0ac7a6fd-7974-49ec-8a6c-8c8d141d6630.jsonl.hqc-part"),
            folder.join("0ac7a6fd-7974-49ec-8a6c-8c8d141d6630.jsonl"),
            folder.join("0ac7a6fd-7974-49ec-8a6c-8c8d141d6630.jsonl.hqc-part"),
            folder.join(".keep"),
        );
        for f in [&part, &older, &jsonl, &other, &hidden] {
            std::fs::write(f, "x").unwrap();
        }
        assert_eq!(sweep_parts(dir.path()), 2);
        assert!(!part.exists() && !older.exists());
        assert!(jsonl.exists() && other.exists() && hidden.exists());
        assert_eq!(sweep_parts(&dir.path().join("none")), 0);
    }

    /// The parts of a file: an empty file is one empty part, the last part holds the rest.
    #[test]
    fn size_and_free_space_are_measured() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("a/b")).unwrap();
        std::fs::write(dir.path().join("a/x"), [0u8; 10]).unwrap();
        std::fs::write(dir.path().join("a/b/y"), [0u8; 5]).unwrap();
        assert_eq!(dir_bytes(&dir.path().join("a")), 15);
        assert_eq!(dir_bytes(&dir.path().join("none")), 0);
        // A folder that is not there is measured by the disk it would be on.
        assert!(free_bytes(&dir.path().join("none/deeper")) > 0);
        assert_eq!(transfer_parts(0, 16), 1);
        assert_eq!(transfer_parts(32, 16), 2);
        assert_eq!(transfer_parts(33, 16), 3);
    }

    struct Setup {
        dir: tempfile::TempDir,
        env: Env,
        outbox: Arc<Outbox>,
    }

    /// A worker's surroundings with a mirror whose task does not run: what the frames under
    /// test refuse before they need it.
    fn setup() -> Setup {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir_all(root.join("ws")).unwrap();
        let projects = dir.path().join("claude/projects");
        std::fs::create_dir_all(&projects).unwrap();
        let outbox = Arc::new(Outbox::open(&dir.path().join("outbox")).unwrap());
        let (link, _direct) = HubLink::new(outbox.clone());
        let (cmds, _rx) = tokio::sync::mpsc::unbounded_channel();
        let env = Env {
            link,
            mirror: Some(MirrorHandle {
                cmds,
                store: Arc::new(crate::mirror::store::Store::memory()),
                projects,
                sessions: None,
                own: Arc::new(OwnRecords::default()),
            }),
            roots: vec![crate::sys::canonical(&root).unwrap()],
        };
        Setup { dir, env, outbox }
    }

    fn export_frame(session_id: Uuid, runtime: Uuid) -> TranscriptExport {
        TranscriptExport {
            session_id,
            request_id: "rq".into(),
            transfer_id: Uuid::new_v4(),
            runtime_session_id: runtime.to_string(),
            part_bytes: 1024,
        }
    }

    /// The export waits for the queue to the hub to hold nothing of the session: an entry that
    /// stays refuses it (`outbox_busy`, retryable), one that leaves lets it go on.
    #[tokio::test]
    async fn the_export_waits_for_the_outbox() {
        let s = setup();
        let (session, runtime) = (Uuid::now_v7(), Uuid::new_v4());
        let t = Transfers::new("http://127.0.0.1:1", Secret::new("t"))
            .with_outbox_wait(Duration::from_millis(300));
        let entry = Uuid::now_v7();
        s.outbox
            .push(&session.to_string(), entry, &serde_json::json!({"x": 1}))
            .unwrap();
        let r = export_frame(session, runtime);
        let e = t
            .export_file(&s.env, &r, runtime, async { false })
            .await
            .unwrap_err();
        assert_eq!(error_of(e), (error_code::OUTBOX_BUSY, true));

        // An entry of the session's transcript holds it too.
        s.outbox.remove(entry).unwrap();
        let entry = Uuid::now_v7();
        s.outbox
            .push(&runtime.to_string(), entry, &serde_json::json!({"x": 2}))
            .unwrap();
        let e = t
            .export_file(&s.env, &r, runtime, async { false })
            .await
            .unwrap_err();
        assert_eq!(error_of(e), (error_code::OUTBOX_BUSY, true));

        // Gone while it waits: the export goes on, to the next check (no file here).
        let outbox = s.outbox.clone();
        let t = Transfers::new("http://127.0.0.1:1", Secret::new("t"))
            .with_outbox_wait(Duration::from_secs(5));
        let freed = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(250)).await;
            assert!(outbox.remove(entry).unwrap());
        });
        let e = t
            .export_file(&s.env, &r, runtime, async { false })
            .await
            .unwrap_err();
        freed.await.unwrap();
        assert_eq!(error_of(e), (error_code::NOT_FOUND, false));
        drop(s.dir);
    }

    /// A session whose agent runs is refused before anything else is looked at.
    #[tokio::test]
    async fn the_export_of_a_running_session_is_refused() {
        let s = setup();
        let runtime = Uuid::new_v4();
        let t = Transfers::new("http://127.0.0.1:1", Secret::new("t"));
        let e = t
            .export_file(
                &s.env,
                &export_frame(Uuid::now_v7(), runtime),
                runtime,
                async { true },
            )
            .await
            .unwrap_err();
        assert_eq!(error_of(e), (error_code::STILL_RUNNING, false));
    }

    /// The disk must have the file's size free before a byte is fetched: nothing is asked of
    /// the hub, nothing is left on the disk.
    #[tokio::test]
    async fn an_import_without_room_is_refused_before_it_starts() {
        let s = setup();
        let (url, count, _) = hub(|_| Reply::Status(500)).await;
        let t = transfers(&url).with_free_space(|_| 99);
        let runtime = Uuid::new_v4();
        let ws = s.env.roots[0].join("ws");
        let e = t
            .take_in(
                &s.env,
                TranscriptImport {
                    session_id: Uuid::now_v7(),
                    request_id: "rq".into(),
                    transfer_id: Uuid::new_v4(),
                    runtime_session_id: runtime.to_string(),
                    workspace_path: ws.to_string_lossy().into_owned(),
                    bytes: 100,
                    sha256: sha(b""),
                    part_bytes: 1024,
                    title: None,
                    custom_title: None,
                    last_prompt: None,
                },
            )
            .await
            .unwrap_err();
        assert_eq!(error_of(e), (error_code::NO_SPACE, false));
        assert_eq!(count.load(Ordering::SeqCst), 0);
        let projects = &s.env.mirror.as_ref().unwrap().projects;
        assert!(crate::mirror::transcripts(projects).is_empty());
        drop(s.dir);
    }

    /// A drop that comes when every part is down and the file is not placed yet ends the import
    /// for good: the worker has answered that nothing of it is left, so what the import goes on
    /// to place is deleted again, with its row, and the import answers an error.
    #[tokio::test]
    async fn a_drop_while_the_file_is_being_placed_leaves_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir_all(root.join("ws")).unwrap();
        let projects = dir.path().join("claude/projects");
        std::fs::create_dir_all(&projects).unwrap();
        let outbox = Arc::new(Outbox::open(&dir.path().join("outbox")).unwrap());
        let (link, _direct) = HubLink::new(outbox);
        let (cmds, mut mirror_rx) = tokio::sync::mpsc::unbounded_channel::<MirrorCmd>();
        let env = Env {
            link,
            mirror: Some(MirrorHandle {
                cmds,
                store: Arc::new(crate::mirror::store::Store::memory()),
                projects: projects.clone(),
                sessions: None,
                own: Arc::new(OwnRecords::default()),
            }),
            roots: vec![crate::sys::canonical(&root).unwrap()],
        };
        let data = b"{}\n".to_vec();
        let (url, _, _) = hub({
            let data = data.clone();
            move |_| Reply::Body(data.clone())
        })
        .await;
        let t = Arc::new(transfers(&url));
        let (transfer, runtime) = (Uuid::new_v4(), Uuid::new_v4());
        let ws = crate::sys::canonical(&root).unwrap().join("ws");
        let frame = TranscriptImport {
            session_id: Uuid::now_v7(),
            request_id: "rq".into(),
            transfer_id: transfer,
            runtime_session_id: runtime.to_string(),
            workspace_path: ws.to_string_lossy().into_owned(),
            bytes: data.len() as u64,
            sha256: sha(&data),
            part_bytes: 1024,
            title: None,
            custom_title: None,
            last_prompt: None,
        };
        let importing = tokio::spawn({
            let (t, env) = (t.clone(), env.clone());
            async move { t.take_in(&env, frame).await }
        });
        let wait = Duration::from_secs(10);
        // The row of the file is asked for when every part is down; the mirror holds the answer.
        let Ok(Some(MirrorCmd::Adopt { path, reply, .. })) =
            tokio::time::timeout(wait, mirror_rx.recv()).await
        else {
            panic!("the import did not get to the mirror");
        };
        let dropped = t
            .drop_one(
                &env,
                TranscriptDrop {
                    request_id: "d".into(),
                    transfer_id: transfer,
                    runtime_session_id: runtime.to_string(),
                },
            )
            .await
            .unwrap();
        assert!(matches!(dropped, ResultBody::Dropped(_)));
        reply.send(Ok(())).unwrap();
        // The import notices it was dropped, deletes what it placed and has the mirror forget it.
        let Ok(Some(MirrorCmd::Forget {
            path: forgotten,
            reply,
        })) = tokio::time::timeout(wait, mirror_rx.recv()).await
        else {
            panic!("the import did not have the mirror forget the row");
        };
        assert_eq!(forgotten, path);
        reply.send(Ok(())).unwrap();
        let e = tokio::time::timeout(wait, importing)
            .await
            .unwrap()
            .unwrap()
            .unwrap_err();
        assert_eq!(error_of(e), (error_code::INTERNAL, false));
        assert!(!path.exists(), "the file stayed on the disk");
        assert!(lock(&t.taken).is_empty());
        let left: Vec<_> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .flatten()
            .map(|e| e.file_name())
            .collect();
        assert!(left.is_empty(), "left in the folder: {left:?}");
    }

    /// Each import of a conversation comes down into a part file of its own: an import that was
    /// dropped and stops while the next import of the same conversation is coming down removes
    /// its own file, not the next one's, and the next one is placed.
    #[tokio::test]
    async fn a_dropped_import_leaves_the_next_ones_part_alone() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir_all(root.join("ws")).unwrap();
        let projects = dir.path().join("claude/projects");
        std::fs::create_dir_all(&projects).unwrap();
        let outbox = Arc::new(Outbox::open(&dir.path().join("outbox")).unwrap());
        let (link, _direct) = HubLink::new(outbox);
        let (cmds, mut mirror_rx) = tokio::sync::mpsc::unbounded_channel::<MirrorCmd>();
        let env = Env {
            link,
            mirror: Some(MirrorHandle {
                cmds,
                store: Arc::new(crate::mirror::store::Store::memory()),
                projects: projects.clone(),
                sessions: None,
                own: Arc::new(OwnRecords::default()),
            }),
            roots: vec![crate::sys::canonical(&root).unwrap()],
        };
        // The mirror takes every row it is given and forgets every row it is told to.
        tokio::spawn(async move {
            while let Some(c) = mirror_rx.recv().await {
                match c {
                    MirrorCmd::Adopt { reply, .. } | MirrorCmd::Forget { reply, .. } => {
                        let _ = reply.send(Ok(()));
                    }
                    _ => {}
                }
            }
        });
        let data = b"{}\n".to_vec();
        let (never, next) = (
            Arc::new(tokio::sync::Notify::new()),
            Arc::new(tokio::sync::Notify::new()),
        );
        let (url, count, _) = hub({
            let (data, never, next) = (data.clone(), never.clone(), next.clone());
            move |n| Reply::Gated {
                body: data.clone(),
                gate: if n == 0 { never.clone() } else { next.clone() },
            }
        })
        .await;
        let t = Arc::new(transfers(&url));
        let runtime = Uuid::new_v4();
        let ws = crate::sys::canonical(&root).unwrap().join("ws");
        let start = |transfer_id: Uuid| {
            let frame = TranscriptImport {
                session_id: Uuid::now_v7(),
                request_id: "rq".into(),
                transfer_id,
                runtime_session_id: runtime.to_string(),
                workspace_path: ws.to_string_lossy().into_owned(),
                bytes: data.len() as u64,
                sha256: sha(&data),
                part_bytes: 1024,
                title: None,
                custom_title: None,
                last_prompt: None,
            };
            let (t, env) = (t.clone(), env.clone());
            tokio::spawn(async move { t.take_in(&env, frame).await })
        };
        let wait = Duration::from_secs(10);
        let asked = |n: usize| {
            let count = count.clone();
            async move {
                while count.load(Ordering::SeqCst) < n {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }
        };
        let (first, second) = (Uuid::new_v4(), Uuid::new_v4());
        let first_import = start(first);
        // Each import asks for its part once its part file is there.
        tokio::time::timeout(wait, asked(1)).await.unwrap();
        let second_import = start(second);
        tokio::time::timeout(wait, asked(2)).await.unwrap();
        t.drop_one(
            &env,
            TranscriptDrop {
                request_id: "d".into(),
                transfer_id: first,
                runtime_session_id: runtime.to_string(),
            },
        )
        .await
        .unwrap();
        let e = tokio::time::timeout(wait, first_import)
            .await
            .expect("the dropped import did not stop")
            .unwrap()
            .unwrap_err();
        assert!(e.message.contains("was dropped"), "{}", e.message);
        next.notify_one();
        let placed = tokio::time::timeout(wait, second_import)
            .await
            .unwrap()
            .unwrap()
            .expect("the next import was not placed");
        let ResultBody::Imported(placed) = placed else {
            panic!("not an import's answer");
        };
        let dest = PathBuf::from(&placed.imported.path);
        assert_eq!(std::fs::read(&dest).unwrap(), data);
        let left: Vec<_> = std::fs::read_dir(dest.parent().unwrap())
            .unwrap()
            .flatten()
            .map(|e| e.file_name())
            .collect();
        assert_eq!(left, vec![dest.file_name().unwrap().to_owned()], "{left:?}");
    }
}
