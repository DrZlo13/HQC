//! Spawning the CLI behind a trait, so tests can stand in for `claude` with a script that
//! talks over in-memory pipes ([`super::scripted`]).

use std::fmt;
use std::io;
use std::path::PathBuf;
use std::pin::Pin;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use futures_util::future::BoxFuture;
use tokio::io::{AsyncRead, AsyncWrite};

/// What to run; built by the adapter, inspected by tests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandSpec {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    /// The whole environment of the process: nothing is inherited from the worker.
    pub env: Vec<(String, String)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sig {
    Interrupt,
    Terminate,
    Kill,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExitInfo {
    pub code: Option<i32>,
    pub signal: Option<i32>,
}

impl ExitInfo {
    pub fn success(&self) -> bool {
        self.code == Some(0)
    }
}

impl fmt::Display for ExitInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match (self.code, self.signal) {
            (Some(c), _) => write!(f, "exit code {c}"),
            (None, Some(s)) => write!(f, "killed by signal {s}"),
            (None, None) => write!(f, "exited"),
        }
    }
}

pub type SignalFn = Box<dyn Fn(Sig) -> io::Result<()> + Send + Sync>;

pub struct Spawned {
    /// The process id, when there is a real process (its entry in Claude Code's session
    /// registry is the worker's own, SPEC §9.3).
    pub pid: Option<u32>,
    pub stdin: Pin<Box<dyn AsyncWrite + Send>>,
    pub stdout: Pin<Box<dyn AsyncRead + Send>>,
    pub stderr: Option<Pin<Box<dyn AsyncRead + Send>>>,
    /// Signals the process (for the real CLI its whole process group, on Windows its job). A
    /// no-op once it has exited.
    pub signal: SignalFn,
    /// Resolves when the process has exited.
    pub exit: BoxFuture<'static, io::Result<ExitInfo>>,
}

pub trait Spawner: Send + Sync + 'static {
    fn spawn(&self, cmd: &CommandSpec) -> io::Result<Spawned>;
}

/// The real thing: a child process in its own process group, so signals reach the shells
/// it started and a Ctrl-C at the worker's terminal does not reach it. On Windows the process is
/// in a job object of its own ([`crate::job::Job`]), and every signal ends all that is in it:
/// there are no signals there, and nothing gentler reaches a console process (a `WM_CLOSE` goes
/// to windows it has none of).
pub struct OsSpawner;

impl Spawner for OsSpawner {
    fn spawn(&self, cmd: &CommandSpec) -> io::Result<Spawned> {
        let program = crate::mcp::local::startable(&cmd.program, &cmd.env);
        let mut c = tokio::process::Command::new(program);
        c.args(&cmd.args)
            .current_dir(&cmd.cwd)
            .env_clear()
            .envs(cmd.env.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(unix)]
        c.process_group(0);
        let mut child = c.spawn()?;
        let pid = child.id();
        #[cfg(windows)]
        let job = Arc::new(crate::job::Job::of(&child)?);
        #[cfg(windows)]
        let ending = job.clone();
        let stdin = child.stdin.take().expect("piped stdin");
        let stdout = child.stdout.take().expect("piped stdout");
        let stderr = child.stderr.take().expect("piped stderr");
        let exited = Arc::new(AtomicBool::new(false));
        let flag = exited.clone();
        let exit = Box::pin(async move {
            let st = child.wait().await;
            flag.store(true, Ordering::SeqCst);
            let st = st?;
            #[cfg(windows)]
            ending.release();
            #[cfg(unix)]
            let signal = std::os::unix::process::ExitStatusExt::signal(&st);
            #[cfg(not(unix))]
            let signal = None;
            Ok(ExitInfo {
                code: st.code(),
                signal,
            })
        });
        let signal: SignalFn = Box::new(move |s| {
            if exited.load(Ordering::SeqCst) {
                return Ok(());
            }
            #[cfg(windows)]
            {
                let _ = s;
                job.kill()
            }
            #[cfg(not(windows))]
            match pid {
                Some(pid) => signal_group(pid, s),
                None => Ok(()),
            }
        });
        Ok(Spawned {
            pid,
            stdin: Box::pin(stdin),
            stdout: Box::pin(stdout),
            stderr: Some(Box::pin(stderr)),
            signal,
            exit,
        })
    }
}

#[cfg(unix)]
fn signal_group(pid: u32, s: Sig) -> io::Result<()> {
    let sig = match s {
        Sig::Interrupt => libc::SIGINT,
        Sig::Terminate => libc::SIGTERM,
        Sig::Kill => libc::SIGKILL,
    };
    let pgid = i32::try_from(pid).map_err(|_| io::Error::other("pid out of range"))?;
    // SAFETY: kill(2) with a negative pid signals the process group we created with
    // `process_group(0)`; it touches no memory.
    let r = unsafe { libc::kill(-pgid, sig) };
    if r == 0 {
        return Ok(());
    }
    let e = io::Error::last_os_error();
    if e.raw_os_error() == Some(libc::ESRCH) {
        return Ok(());
    }
    Err(e)
}

#[cfg(not(any(unix, windows)))]
fn signal_group(_pid: u32, _s: Sig) -> io::Result<()> {
    Err(io::Error::other(
        "signals are only supported on unix and windows",
    ))
}

#[cfg(all(test, windows))]
mod tests {
    use std::time::Duration;

    use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};

    use super::*;

    /// A kill reaches a process whose parent has already exited: here a `ping` started by a
    /// `cmd` that ends at once, under a `cmd` that stays. It holds the inherited stdout, which
    /// therefore reaches its end only once the `ping` is gone.
    #[tokio::test]
    async fn kill_reaches_a_process_whose_parent_has_exited() {
        let line = "cmd /d /c start /b ping -n 60 127.0.0.1 & echo ready& \
                    ping -n 60 127.0.0.1 >nul";
        let mut spawned = OsSpawner
            .spawn(&CommandSpec {
                program: "cmd.exe".into(),
                args: vec!["/d".into(), "/c".into(), line.into()],
                cwd: std::env::temp_dir(),
                env: std::env::vars().collect(),
            })
            .unwrap();
        let limit = Duration::from_secs(10);
        let mut stdout = BufReader::new(spawned.stdout);
        // Written once the `cmd` in the middle has exited.
        let ready = async {
            let mut out = String::new();
            while !out.contains("ready") {
                assert_ne!(stdout.read_line(&mut out).await.unwrap(), 0, "{out}");
            }
        };
        tokio::time::timeout(limit, ready).await.unwrap();
        (spawned.signal)(Sig::Kill).unwrap();
        tokio::time::timeout(limit, stdout.read_to_end(&mut Vec::new()))
            .await
            .expect("a process outlived the kill and holds stdout")
            .unwrap();
        tokio::time::timeout(limit, &mut spawned.exit)
            .await
            .unwrap()
            .unwrap();
    }

    /// What an agent that ended by itself left running stays (a program it opened): here a
    /// `ping` that a `cmd` starts before it ends. It holds the inherited stdout, whose end
    /// would tell that it is gone.
    #[tokio::test]
    async fn what_an_ended_agent_left_running_stays() {
        let spawned = OsSpawner
            .spawn(&CommandSpec {
                program: "cmd.exe".into(),
                args: ["/d", "/c", "start /b ping -n 5 127.0.0.1"]
                    .map(String::from)
                    .to_vec(),
                cwd: std::env::temp_dir(),
                env: std::env::vars().collect(),
            })
            .unwrap();
        let limit = Duration::from_secs(20);
        tokio::time::timeout(limit, spawned.exit)
            .await
            .unwrap()
            .unwrap();
        drop(spawned.signal);
        let mut out = Vec::new();
        tokio::time::timeout(limit, BufReader::new(spawned.stdout).read_to_end(&mut out))
            .await
            .unwrap()
            .unwrap();
        // The last lines of `ping`, its statistics, are there only if it ran to its end.
        let out = String::from_utf8_lossy(&out);
        assert!(out.contains("(0%"), "{out}");
    }
}
