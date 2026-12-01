//! The daemon raises its own soft limit on open files at start (launchd gives a job 256): the
//! real binary starts with a soft limit of 64 and its fake `claude` reports the limit it
//! inherits when `capabilities::detect` runs `claude --version`.

#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::time::{Duration, Instant};

#[test]
fn the_daemon_raises_its_soft_limit_on_open_files() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let roots = dir.path().join("roots");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&roots).unwrap();
    let seen = dir.path().join("nofile");
    let claude = dir.path().join("claude");
    std::fs::write(
        &claude,
        format!(
            "#!/bin/sh\ncase \"$1\" in --version) ulimit -n > '{}';; esac\necho '2.1.0 (Claude Code)'\n",
            seen.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(0o755)).unwrap();
    // A closed local port: the worker only has to get as far as `claude --version`.
    let port = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    std::fs::write(
        home.join("worker.toml"),
        format!(
            "hub_url = \"http://127.0.0.1:{port}\"\nallowed_roots = [\"{}\"]\nclaude_bin = \"{}\"\n",
            roots.display(),
            claude.display()
        ),
    )
    .unwrap();
    std::fs::write(home.join("token"), "test-token").unwrap();

    let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_hqc-worker"));
    cmd.arg("run")
        .env("HQC_HOME", &home)
        .env("HQC_TOKEN_STORE", "file")
        .env("HQC_WORKER_CONFIG", home.join("worker.toml"))
        // Not the developer's ~/.claude: the daemon reads it and starts the mirror over it.
        .env("CLAUDE_CONFIG_DIR", dir.path().join("claude-config"))
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    // SAFETY: only async-signal-safe getrlimit/setrlimit run between fork and exec.
    unsafe {
        cmd.pre_exec(|| {
            let mut lim = libc::rlimit {
                rlim_cur: 0,
                rlim_max: 0,
            };
            if libc::getrlimit(libc::RLIMIT_NOFILE, &mut lim) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            lim.rlim_cur = 64;
            if libc::setrlimit(libc::RLIMIT_NOFILE, &lim) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = cmd.spawn().unwrap();

    let deadline = Instant::now() + Duration::from_secs(20);
    let text = loop {
        // The file may exist before the script writes to it.
        if let Ok(t) = std::fs::read_to_string(&seen) {
            if !t.trim().is_empty() {
                break t;
            }
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("`claude --version` never ran");
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let _ = child.kill();
    let _ = child.wait();
    let limit: u64 = text.trim().parse().unwrap_or_else(|_| {
        // `ulimit -n` prints "unlimited" when there is no cap.
        assert_eq!(text.trim(), "unlimited");
        u64::MAX
    });
    assert!(limit > 64, "the soft limit stayed at {limit}");
}
