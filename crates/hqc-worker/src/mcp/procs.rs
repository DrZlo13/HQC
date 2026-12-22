//! Process ancestry for the MCP socket (SPEC §2.1, §7.2): a connection is accepted for a
//! session only from a process that descends from the agent process the worker started for
//! that session. Another session's agent, same OS user, can read the token from the agent's
//! command line, but its own processes descend from its own agent.

/// A process by its number and its start stamp: a number alone may be another process's once
/// the first one has exited and been reaped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Proc {
    pub pid: u32,
    /// When it started, as a stamp that only grows: on macOS the kernel's unique id of the
    /// process (`p_uniqueid`, a counter never reused until reboot, unmoved by the wall clock),
    /// on Linux its start time in clock ticks since boot, on Windows its creation time
    /// (`GetProcessTimes`, 100 ns since 1601). Only compared.
    pub start: u64,
}

impl Proc {
    /// Process `pid` as it is now; `None` if it is gone or cannot be read.
    pub fn of(pid: u32) -> Option<Self> {
        info(pid).map(|(start, _)| Self { pid, start })
    }

    /// The process still runs: its number is not another process's now.
    pub fn alive(&self) -> bool {
        info(self.pid).is_some_and(|(start, _)| start == self.start)
    }
}

/// `PROC_PIDUNIQIDENTIFIERINFO` of `<sys/proc_info.h>`, not in the `libc` crate.
#[cfg(target_os = "macos")]
const PROC_PIDUNIQIDENTIFIERINFO: libc::c_int = 17;

/// `struct proc_uniqidentifierinfo` of `<sys/proc_info.h>`.
#[cfg(target_os = "macos")]
#[repr(C)]
#[allow(dead_code)] // read by the kernel's layout, only `p_uniqueid` by us
struct UniqIdentifierInfo {
    p_uuid: [u8; 16],
    p_uniqueid: u64,
    p_puniqueid: u64,
    p_idversion: i32,
    p_orig_ppidversion: i32,
    p_reserve2: u64,
    p_reserve3: u64,
}

/// The unique id of `pid` (never reused until reboot); `None` if it is gone or cannot be read.
#[cfg(target_os = "macos")]
fn unique_id(pid: u32) -> Option<u64> {
    let mut info: UniqIdentifierInfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<UniqIdentifierInfo>() as libc::c_int;
    let n = unsafe {
        libc::proc_pidinfo(
            pid as libc::c_int,
            PROC_PIDUNIQIDENTIFIERINFO,
            0,
            (&mut info as *mut UniqIdentifierInfo).cast(),
            size,
        )
    };
    (n == size).then_some(info.p_uniqueid)
}

/// The start stamp and the parent of `pid`; `None` if it is gone or cannot be read. Two calls:
/// the id is read before and after the parent, and a change between them (the number taken
/// over meanwhile) reads as gone.
#[cfg(target_os = "macos")]
fn info(pid: u32) -> Option<(u64, u32)> {
    let id = unique_id(pid)?;
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
    let n = unsafe {
        libc::proc_pidinfo(
            pid as libc::c_int,
            libc::PROC_PIDTBSDINFO,
            0,
            (&mut info as *mut libc::proc_bsdinfo).cast(),
            size,
        )
    };
    (n == size && unique_id(pid) == Some(id)).then_some((id, info.pbi_ppid))
}

/// The start time and the parent of `pid`, read at once; `None` if it is gone or cannot be read.
#[cfg(target_os = "linux")]
fn info(pid: u32) -> Option<(u64, u32)> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // `pid (comm) state ppid ... starttime(22) ...`; `comm` may contain spaces and parentheses.
    let fields: Vec<&str> = stat[stat.rfind(')')? + 1..].split_whitespace().collect();
    Some((fields.get(19)?.parse().ok()?, fields.get(1)?.parse().ok()?))
}

/// The creation time and the parent of `pid`; `None` if it is gone or cannot be read. The
/// parent comes from a snapshot of the processes, which lists no process that has exited; the
/// creation time is read before and after it, and a change between them (the number taken over
/// meanwhile) reads as gone. Windows keeps a parent's number after the parent exits, and the
/// number may be another process's since: [`ancestors`] does not walk into a "parent" that
/// started after its child.
#[cfg(windows)]
fn info(pid: u32) -> Option<(u64, u32)> {
    let start = win::started(pid)?;
    let ppid = *win::parents().get(&pid)?;
    (win::started(pid) == Some(start)).then_some((start, ppid))
}

/// Elsewhere nothing is known of a process, and no connection is accepted.
#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
fn info(_pid: u32) -> Option<(u64, u32)> {
    None
}

/// The parent of `pid`; `None` if it is gone or cannot be read.
pub fn parent(pid: u32) -> Option<u32> {
    info(pid).map(|(_, ppid)| ppid)
}

/// The executable `pid` runs; `None` if it is gone or cannot be read.
#[cfg(target_os = "macos")]
pub fn executable(pid: u32) -> Option<std::path::PathBuf> {
    let mut buf = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    let n = unsafe {
        libc::proc_pidpath(
            pid as libc::c_int,
            buf.as_mut_ptr().cast(),
            buf.len() as u32,
        )
    };
    if n <= 0 {
        return None;
    }
    buf.truncate(n as usize);
    use std::os::unix::ffi::OsStringExt;
    Some(std::ffi::OsString::from_vec(buf).into())
}

/// The executable `pid` runs; `None` if it is gone or cannot be read.
#[cfg(target_os = "linux")]
pub fn executable(pid: u32) -> Option<std::path::PathBuf> {
    std::fs::read_link(format!("/proc/{pid}/exe")).ok()
}

/// The executable `pid` runs; `None` if it is gone or cannot be read.
#[cfg(windows)]
pub fn executable(pid: u32) -> Option<std::path::PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::System::Threading::QueryFullProcessImageNameW;
    let h = win::Process::open(pid)?;
    let mut buf = vec![0u16; 32768];
    let mut len = buf.len() as u32;
    if unsafe { QueryFullProcessImageNameW(h.0, 0, buf.as_mut_ptr(), &mut len) } == 0 {
        return None;
    }
    buf.truncate(len as usize);
    Some(std::ffi::OsString::from_wide(&buf).into())
}

/// Whether `pid` runs as the OS user this process runs as (the SIDs of their tokens).
#[cfg(windows)]
pub fn runs_as_me(pid: u32) -> bool {
    let theirs = win::Process::open(pid).and_then(|h| win::user_sid(h.0));
    let mine = win::user_sid(unsafe { windows_sys::Win32::System::Threading::GetCurrentProcess() });
    matches!((theirs, mine), (Some(a), Some(b)) if a == b)
}

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
pub fn executable(_pid: u32) -> Option<std::path::PathBuf> {
    None
}

#[cfg(windows)]
mod win {
    use std::collections::HashMap;

    use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Security::{
        GetLengthSid, GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER,
    };
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::Threading::{
        GetProcessTimes, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    /// A handle, closed on drop.
    pub struct Process(pub HANDLE);

    impl Process {
        pub fn open(pid: u32) -> Option<Self> {
            let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
            (!h.is_null()).then_some(Self(h))
        }
    }

    impl Drop for Process {
        fn drop(&mut self) {
            unsafe { CloseHandle(self.0) };
        }
    }

    /// When `pid` started, in 100 ns since 1601.
    pub fn started(pid: u32) -> Option<u64> {
        let h = Process::open(pid)?;
        let z = FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        };
        let (mut c, mut e, mut k, mut u) = (z, z, z, z);
        if unsafe { GetProcessTimes(h.0, &mut c, &mut e, &mut k, &mut u) } == 0 {
            return None;
        }
        Some((u64::from(c.dwHighDateTime) << 32) | u64::from(c.dwLowDateTime))
    }

    /// The parent's number of every process that runs now, by its own.
    pub fn parents() -> HashMap<u32, u32> {
        let mut out = HashMap::new();
        let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
        if snap == INVALID_HANDLE_VALUE {
            return out;
        }
        let snap = Process(snap);
        let mut e: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
        e.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut ok = unsafe { Process32FirstW(snap.0, &mut e) } != 0;
        while ok {
            out.insert(e.th32ProcessID, e.th32ParentProcessID);
            ok = unsafe { Process32NextW(snap.0, &mut e) } != 0;
        }
        out
    }

    /// The bytes of the user SID of the process `h`.
    pub fn user_sid(h: HANDLE) -> Option<Vec<u8>> {
        let mut token: HANDLE = std::ptr::null_mut();
        if unsafe { OpenProcessToken(h, TOKEN_QUERY, &mut token) } == 0 {
            return None;
        }
        let token = Process(token);
        let mut len = 0u32;
        unsafe { GetTokenInformation(token.0, TokenUser, std::ptr::null_mut(), 0, &mut len) };
        if len == 0 {
            return None;
        }
        // u64 words: TOKEN_USER holds a pointer and must be aligned.
        let mut buf = vec![0u64; (len as usize).div_ceil(8)];
        if unsafe {
            GetTokenInformation(token.0, TokenUser, buf.as_mut_ptr().cast(), len, &mut len)
        } == 0
        {
            return None;
        }
        let tu = unsafe { &*(buf.as_ptr() as *const TOKEN_USER) };
        let sid = tu.User.Sid;
        let n = unsafe { GetLengthSid(sid) } as usize;
        Some(unsafe { std::slice::from_raw_parts(sid as *const u8, n) }.to_vec())
    }
}

/// `pid` runs `program` (both canonical when they can be).
pub fn runs(pid: u32, program: &std::path::Path) -> bool {
    let canon = |p: &std::path::Path| crate::sys::canonical(p).unwrap_or_else(|_| p.to_path_buf());
    executable(pid).is_some_and(|e| canon(&e) == canon(program))
}

/// Longest chain of parents walked from a peer to its agent.
const MAX_DEPTH: usize = 32;

/// `peer` and its parents, nearest first, up to [`MAX_DEPTH`] of them; the walk stops before
/// pid 1 (launchd or init is nobody's agent). Empty when `peer` is gone or its number is
/// another process's now. A parent with a later start stamp than its child is not that child's parent but
/// a process that took the number of one that exited during the walk: the walk stops there.
pub fn ancestors(peer: Proc) -> Vec<Proc> {
    let Some((start, mut ppid)) = info(peer.pid) else {
        return vec![];
    };
    if start != peer.start {
        return vec![];
    }
    let mut chain = vec![peer];
    while chain.len() < MAX_DEPTH && ppid > 1 {
        let child = chain[chain.len() - 1];
        if ppid == child.pid {
            break;
        }
        match info(ppid) {
            Some((start, next)) if start <= child.start => {
                chain.push(Proc { pid: ppid, start });
                ppid = next;
            }
            _ => break,
        }
    }
    chain
}

/// `pid` descends from one of `own`, processes of the worker that run now. The rules of
/// [`ancestors`], but over one snapshot of the processes: the mirror asks this on every pass, for
/// every live session outside the worker, and a snapshot is slow.
#[cfg(windows)]
pub fn descends_from_any(pid: u32, own: &std::collections::HashSet<u32>) -> bool {
    let parents = win::parents();
    let (mut at, mut born) = (pid, win::started(pid));
    for _ in 0..MAX_DEPTH {
        let Some(&up) = parents.get(&at) else {
            return false;
        };
        let up_born = win::started(up);
        if up_born.is_none() || up_born > born {
            return false;
        }
        if own.contains(&up) {
            return true;
        }
        (at, born) = (up, up_born);
    }
    false
}

/// `peer` is `ancestor` or one of its descendants, both as they were recorded.
pub fn descends_from(peer: Proc, ancestor: Proc) -> bool {
    ancestors(peer).contains(&ancestor)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A child that waits half a minute.
    fn sleeper() -> std::process::Child {
        #[cfg(unix)]
        let mut cmd = std::process::Command::new("sleep");
        #[cfg(unix)]
        cmd.arg("30");
        #[cfg(windows)]
        let mut cmd = std::process::Command::new("ping");
        #[cfg(windows)]
        cmd.args(["-n", "30", "127.0.0.1"])
            .stdout(std::process::Stdio::null());
        cmd.spawn().unwrap()
    }

    #[test]
    fn ancestry() {
        let me = Proc::of(std::process::id()).unwrap();
        assert!(me.alive());
        assert!(descends_from(me, me));
        let up = Proc::of(parent(me.pid).expect("our parent")).unwrap();
        assert!(descends_from(me, up));
        let mut child = sleeper();
        let c = Proc::of(child.id()).unwrap();
        assert_eq!(parent(c.pid), Some(me.pid));
        assert!(descends_from(c, me), "a child descends from us");
        assert!(!descends_from(me, c), "we do not descend from our child");
        let init = Proc { pid: 1, start: 0 };
        assert!(
            !descends_from(me, init),
            "launchd / init is never walked into"
        );
        assert_eq!(ancestors(c)[..2], [c, me], "nearest first");
        assert!(ancestors(c).len() <= MAX_DEPTH);
        #[cfg(windows)]
        {
            assert!(descends_from_any(c.pid, &[me.pid].into()));
            assert!(descends_from_any(c.pid, &[up.pid].into()));
            assert!(!descends_from_any(me.pid, &[c.pid].into()));
        }
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(!c.alive(), "reaped: its number proves nothing");
        assert!(ancestors(c).is_empty());
        assert!(!descends_from(c, me));
    }

    /// The same number with another start stamp is another process: one that took the number
    /// of one that exited (SPEC §7.2).
    #[test]
    fn a_number_with_another_start_time_is_another_process() {
        let me = Proc::of(std::process::id()).unwrap();
        let reused = Proc {
            start: me.start + 1,
            ..me
        };
        assert!(!reused.alive());
        assert!(ancestors(reused).is_empty(), "the peer is not that process");
        let mut child = sleeper();
        let c = Proc::of(child.id()).unwrap();
        assert!(c.start >= me.start, "a child starts after its parent");
        assert!(
            !descends_from(c, reused),
            "an agent recorded with another start stamp is not an ancestor"
        );
        assert!(descends_from(c, me));
        child.kill().unwrap();
        child.wait().unwrap();
    }

    /// On macOS the stamp is the kernel's unique id: a counter, so a child's is greater than its
    /// parent's whatever the wall clock does (SPEC §7.2).
    #[cfg(target_os = "macos")]
    #[test]
    fn a_macos_stamp_is_the_unique_id() {
        let me = Proc::of(std::process::id()).unwrap();
        assert_eq!(unique_id(me.pid), Some(me.start));
        let mut child = sleeper();
        let c = Proc::of(child.id()).unwrap();
        assert!(c.start > me.start, "a later process has a greater id");
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(unique_id(c.pid), None, "a reaped process has none");
    }

    #[test]
    fn executables() {
        let me = std::env::current_exe().unwrap();
        assert!(runs(std::process::id(), &me));
        assert!(!runs(std::process::id(), std::path::Path::new("/bin/sh")));
        #[cfg(windows)]
        assert!(runs_as_me(std::process::id()));
    }
}
