//! Process ancestry for the MCP socket (SPEC §2.1, §7.2): a connection is accepted for a
//! session only from a process that descends from the agent process the worker started for
//! that session. Another session's agent, same OS user, can read the token from the agent's
//! command line, but its own processes descend from its own agent.

/// The parent of `pid`; `None` if it is gone or cannot be read.
#[cfg(target_os = "macos")]
pub fn parent(pid: u32) -> Option<u32> {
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
    (n == size).then_some(info.pbi_ppid)
}

/// The parent of `pid`; `None` if it is gone or cannot be read.
#[cfg(target_os = "linux")]
pub fn parent(pid: u32) -> Option<u32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // `pid (comm) state ppid ...`; `comm` may contain spaces and parentheses.
    let rest = &stat[stat.rfind(')')? + 1..];
    rest.split_whitespace().nth(1)?.parse().ok()
}

/// The parent of `pid`; `None` if it is gone or cannot be read. Windows keeps the parent's
/// pid after the parent exits, and the pid may be reused since: a "parent" that started after
/// `pid` is not its parent.
#[cfg(windows)]
pub fn parent(pid: u32) -> Option<u32> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snap == INVALID_HANDLE_VALUE {
        return None;
    }
    let mut e: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    e.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
    let mut found = None;
    let mut ok = unsafe { Process32FirstW(snap, &mut e) } != 0;
    while ok {
        if e.th32ProcessID == pid {
            found = Some(e.th32ParentProcessID);
            break;
        }
        ok = unsafe { Process32NextW(snap, &mut e) } != 0;
    }
    unsafe { CloseHandle(snap) };
    let ppid = found?;
    match (win::started(ppid), win::started(pid)) {
        (Some(p), Some(c)) if p <= c => Some(ppid),
        _ => None,
    }
}

/// Elsewhere the parent is not known, and no connection is accepted.
#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
pub fn parent(_pid: u32) -> Option<u32> {
    None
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
    use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, HANDLE};
    use windows_sys::Win32::Security::{
        GetLengthSid, GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER,
    };
    use windows_sys::Win32::System::Threading::{
        GetProcessTimes, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    /// A process handle, closed on drop.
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

/// `pid` is `ancestor` or one of its descendants.
pub fn descends_from(pid: u32, ancestor: u32) -> bool {
    let mut p = pid;
    for _ in 0..MAX_DEPTH {
        if p == ancestor {
            return true;
        }
        match parent(p) {
            Some(next) if next != p && next > 1 => p = next,
            _ => return false,
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ancestry() {
        let me = std::process::id();
        assert!(descends_from(me, me));
        let parent_pid = parent(me).expect("our parent");
        assert!(descends_from(me, parent_pid));
        #[cfg(unix)]
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        #[cfg(windows)]
        let mut child = std::process::Command::new("ping")
            .args(["-n", "30", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let c = child.id();
        assert_eq!(parent(c), Some(me));
        assert!(descends_from(c, me), "a child descends from us");
        assert!(!descends_from(me, c), "we do not descend from our child");
        assert!(!descends_from(me, 1), "launchd / init is never walked into");
        child.kill().unwrap();
        child.wait().unwrap();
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
