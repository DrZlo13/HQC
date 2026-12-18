//! The script of a live card (SPEC 0.313): `sh -c` with descriptors 3 and 4, in a process
//! group of its own. Unix only; see [`super::NO_CARDS`] elsewhere.

use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::process::ExitStatusExt;

use tokio::net::unix::pipe;

use super::*;

impl Cards {
    /// The part of [`Cards::start`] after the admission: the script, its task and its event.
    pub(super) async fn run_script(
        &self,
        link: &HubLink,
        l: Launch,
        env: &CardEnv,
    ) -> Result<(), McpError> {
        let unavailable = |m: String| McpError::new(error_code::UNAVAILABLE, m);
        let stopping = || unavailable("the worker is stopping".into());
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
}

/// A script that runs.
pub(super) struct Spawned {
    pub(super) child: tokio::process::Child,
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

pub(super) fn spawn_script(
    env: &CardEnv,
    l: &Launch,
    agent: Option<&Path>,
) -> anyhow::Result<Spawned> {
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
