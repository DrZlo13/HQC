//! The local channel between the daemon and the hqc MCP servers (SPEC §7.2), one per
//! `HQC_HOME`, named by the path `$HQC_HOME/mcp.sock`.
//!
//! - Unix: a socket file at that path, mode 0600; the peer's user and pid come from the kernel
//!   (`SO_PEERCRED` / `LOCAL_PEEREPID`).
//! - Windows: a named pipe `\\.\pipe\hqc-mcp-<hash of the path>`, local clients only. Pipe names
//!   are one namespace for every user of the machine, so both ends check the other: the daemon
//!   takes a client only from a process of its own user (by the token's SID), and a client talks
//!   only to a pipe whose server process runs as its own user, so that a pipe another user
//!   created first under the name never gets a session's token. Every end opens the pipe at
//!   the identification level, so that such a pipe cannot impersonate the worker's user either.

use std::io;
use std::path::Path;

/// Who is at the other end of an accepted connection.
pub struct Peer {
    /// The peer process; `None` when the system did not say.
    pub pid: Option<u32>,
    /// The peer runs as the daemon's own OS user.
    pub same_user: bool,
}

#[cfg(unix)]
mod imp {
    use super::*;
    use anyhow::Context;
    use tokio::net::{UnixListener, UnixStream};

    pub type Stream = UnixStream;

    pub fn served(path: &Path) -> bool {
        std::os::unix::net::UnixStream::connect(path).is_ok()
    }

    pub async fn connect(path: &Path) -> io::Result<Stream> {
        UnixStream::connect(path).await
    }

    /// A connection for a program without a runtime (`hqc-mcp`).
    pub type BlockingStream = std::os::unix::net::UnixStream;

    pub fn connect_blocking(path: &Path) -> io::Result<BlockingStream> {
        std::os::unix::net::UnixStream::connect(path)
    }

    pub struct Listener(UnixListener);

    impl Listener {
        /// Binds `path` with mode 0600; a stale socket file is removed by the caller.
        pub fn bind(path: &Path) -> anyhow::Result<Self> {
            let l =
                UnixListener::bind(path).with_context(|| format!("binding {}", path.display()))?;
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
                .with_context(|| format!("chmod {}", path.display()))?;
            Ok(Self(l))
        }

        pub async fn accept(&mut self) -> io::Result<(Stream, Peer)> {
            let (s, _) = self.0.accept().await?;
            let c = s.peer_cred()?;
            let peer = Peer {
                pid: c.pid().and_then(|p| u32::try_from(p).ok()),
                same_user: c.uid() == unsafe { libc::geteuid() },
            };
            Ok((s, peer))
        }
    }

    /// The socket file stays until the daemon removes it.
    pub fn uses_file() -> bool {
        true
    }
}

#[cfg(windows)]
mod imp {
    use super::*;
    use std::os::windows::io::AsRawHandle;
    use tokio::net::windows::named_pipe::{
        ClientOptions, NamedPipeClient, NamedPipeServer, PipeMode, ServerOptions,
    };
    use windows_sys::Win32::Foundation::{ERROR_PIPE_BUSY, HANDLE};
    use windows_sys::Win32::System::Pipes::{
        GetNamedPipeClientProcessId, GetNamedPipeServerProcessId,
    };

    /// Either end of a pipe connection.
    pub enum Stream {
        Server(NamedPipeServer),
        Client(NamedPipeClient),
    }

    impl tokio::io::AsyncRead for Stream {
        fn poll_read(
            self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
            buf: &mut tokio::io::ReadBuf<'_>,
        ) -> std::task::Poll<io::Result<()>> {
            match self.get_mut() {
                Stream::Server(s) => std::pin::Pin::new(s).poll_read(cx, buf),
                Stream::Client(c) => std::pin::Pin::new(c).poll_read(cx, buf),
            }
        }
    }

    impl tokio::io::AsyncWrite for Stream {
        fn poll_write(
            self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
            buf: &[u8],
        ) -> std::task::Poll<io::Result<usize>> {
            match self.get_mut() {
                Stream::Server(s) => std::pin::Pin::new(s).poll_write(cx, buf),
                Stream::Client(c) => std::pin::Pin::new(c).poll_write(cx, buf),
            }
        }

        fn poll_flush(
            self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<io::Result<()>> {
            match self.get_mut() {
                Stream::Server(s) => std::pin::Pin::new(s).poll_flush(cx),
                Stream::Client(c) => std::pin::Pin::new(c).poll_flush(cx),
            }
        }

        fn poll_shutdown(
            self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<io::Result<()>> {
            match self.get_mut() {
                Stream::Server(s) => std::pin::Pin::new(s).poll_shutdown(cx),
                Stream::Client(c) => std::pin::Pin::new(c).poll_shutdown(cx),
            }
        }
    }

    /// `\\.\pipe\hqc-mcp-<first 16 bytes of sha256 of the path, hex>`.
    pub fn pipe_name(path: &Path) -> String {
        use sha2::Digest;
        let d = sha2::Sha256::digest(path.to_string_lossy().as_bytes());
        let hex: String = d[..16].iter().map(|b| format!("{b:02x}")).collect();
        format!(r"\\.\pipe\hqc-mcp-{hex}")
    }

    pub fn served(path: &Path) -> bool {
        // A pipe instance answers, busy or not. The probe opens it at the identification level
        // (`SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION`, as tokio's client does): a pipe
        // another user created first under the name must never let that user impersonate the
        // worker's own. And it is ours only when its server process runs as this user, which
        // is checked as `connect` checks it.
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT,
        };
        match std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .security_qos_flags(SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION)
            .open(pipe_name(path))
        {
            Ok(f) => {
                let mut pid = 0u32;
                // SAFETY: `f` is an open pipe handle; `pid` is written by the call.
                let ok = unsafe {
                    GetNamedPipeServerProcessId(f.as_raw_handle() as HANDLE, &mut pid) != 0
                };
                ok && crate::mcp::procs::runs_as_me(pid)
            }
            Err(e) => e.raw_os_error() == Some(ERROR_PIPE_BUSY as i32),
        }
    }

    pub async fn connect(path: &Path) -> io::Result<Stream> {
        let name = pipe_name(path);
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        let client = loop {
            match ClientOptions::new().pipe_mode(PipeMode::Byte).open(&name) {
                Ok(c) => break c,
                Err(e)
                    if e.raw_os_error() == Some(ERROR_PIPE_BUSY as i32)
                        && tokio::time::Instant::now() < deadline =>
                {
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                }
                Err(e) => return Err(e),
            }
        };
        let mut pid = 0u32;
        let ok =
            unsafe { GetNamedPipeServerProcessId(client.as_raw_handle() as HANDLE, &mut pid) != 0 };
        if !ok || !crate::mcp::procs::runs_as_me(pid) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("{name} is served by a process of another user"),
            ));
        }
        Ok(Stream::Client(client))
    }

    /// A connection for a program without a runtime (`hqc-mcp`): the pipe as a file, whose
    /// handle `try_clone` duplicates. A request and its answers take turns, so the one handle
    /// that is not opened for overlapped I/O is enough.
    pub type BlockingStream = std::fs::File;

    /// As [`connect`]: at the identification level, and only to a pipe whose server process runs
    /// as this user.
    pub fn connect_blocking(path: &Path) -> io::Result<BlockingStream> {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT,
        };
        let name = pipe_name(path);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let f = loop {
            match std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .security_qos_flags(SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION)
                .open(&name)
            {
                Ok(f) => break f,
                Err(e)
                    if e.raw_os_error() == Some(ERROR_PIPE_BUSY as i32)
                        && std::time::Instant::now() < deadline =>
                {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
                Err(e) => return Err(e),
            }
        };
        let mut pid = 0u32;
        // SAFETY: `f` is an open pipe handle; `pid` is written by the call.
        let ok = unsafe { GetNamedPipeServerProcessId(f.as_raw_handle() as HANDLE, &mut pid) != 0 };
        if !ok || !crate::mcp::procs::runs_as_me(pid) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("{name} is served by a process of another user"),
            ));
        }
        Ok(f)
    }

    pub struct Listener {
        name: String,
        next: NamedPipeServer,
    }

    fn instance(name: &str, first: bool) -> io::Result<NamedPipeServer> {
        ServerOptions::new()
            .first_pipe_instance(first)
            .reject_remote_clients(true)
            .pipe_mode(PipeMode::Byte)
            .create(name)
    }

    impl Listener {
        /// Creates the first instance of the pipe for `path`; fails when the name is taken.
        pub fn bind(path: &Path) -> anyhow::Result<Self> {
            use anyhow::Context;
            let name = pipe_name(path);
            let next =
                instance(&name, true).with_context(|| format!("creating the pipe {name}"))?;
            Ok(Self { name, next })
        }

        pub async fn accept(&mut self) -> io::Result<(Stream, Peer)> {
            self.next.connect().await?;
            let fresh = instance(&self.name, false)?;
            let s = std::mem::replace(&mut self.next, fresh);
            let mut pid = 0u32;
            let pid = unsafe {
                (GetNamedPipeClientProcessId(s.as_raw_handle() as HANDLE, &mut pid) != 0)
                    .then_some(pid)
            };
            let peer = Peer {
                pid,
                same_user: pid.is_some_and(crate::mcp::procs::runs_as_me),
            };
            Ok((Stream::Server(s), peer))
        }
    }

    /// A pipe leaves no file behind.
    pub fn uses_file() -> bool {
        false
    }
}

#[cfg(windows)]
pub use imp::pipe_name;
pub use imp::{connect, connect_blocking, served, uses_file, BlockingStream, Listener, Stream};

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    /// A client of this process connects, is seen as the same user with its own pid, and the
    /// two exchange lines; a second client gets its own connection; `served` sees the listener.
    #[tokio::test]
    async fn a_client_reaches_the_listener_as_the_same_user() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mcp.sock");
        assert!(!served(&path));
        let mut l = Listener::bind(&path).unwrap();
        let server = tokio::spawn(async move {
            for _ in 0..2 {
                let (s, peer) = l.accept().await.unwrap();
                assert!(peer.same_user);
                assert_eq!(peer.pid, Some(std::process::id()));
                let (rd, mut wr) = tokio::io::split(s);
                let mut line = String::new();
                BufReader::new(rd).read_line(&mut line).await.unwrap();
                wr.write_all(format!("echo {line}").as_bytes())
                    .await
                    .unwrap();
            }
            l
        });
        for n in 0..2 {
            let c = connect(&path).await.unwrap();
            let (rd, mut wr) = tokio::io::split(c);
            wr.write_all(format!("hello {n}\n").as_bytes())
                .await
                .unwrap();
            let mut line = String::new();
            BufReader::new(rd).read_line(&mut line).await.unwrap();
            assert_eq!(line, format!("echo hello {n}\n"));
        }
        let l = server.await.unwrap();
        // After the two: a probe takes a connection the listener would otherwise hand on.
        assert!(served(&path), "a listener answers");
        // One listener per path: a second bind fails while the first lives.
        assert!(Listener::bind(&path).is_err());
        drop(l);
    }
}
