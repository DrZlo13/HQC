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
    /// on Linux its start time in clock ticks since boot. Only compared.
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

/// Elsewhere nothing is known of a process, and no connection is accepted.
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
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

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub fn executable(_pid: u32) -> Option<std::path::PathBuf> {
    None
}

/// `pid` runs `program` (both canonical when they can be).
pub fn runs(pid: u32, program: &std::path::Path) -> bool {
    let canon = |p: &std::path::Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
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

/// `peer` is `ancestor` or one of its descendants, both as they were recorded.
pub fn descends_from(peer: Proc, ancestor: Proc) -> bool {
    ancestors(peer).contains(&ancestor)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ancestry() {
        let me = Proc::of(std::process::id()).unwrap();
        assert!(me.alive());
        assert!(descends_from(me, me));
        let up = Proc::of(parent(me.pid).expect("our parent")).unwrap();
        assert!(descends_from(me, up));
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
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
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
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
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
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
    }
}
