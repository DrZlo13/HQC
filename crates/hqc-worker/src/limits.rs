//! Process limits the worker sets for itself at start.

/// Raises the soft limit on open files to the hard limit; returns the soft limit before and
/// after. launchd starts a job with a soft limit of 256, and the daemon holds a socket for
/// every MCP proxy (`hqc-worker mcp`) each agent runs, besides its pipes: a dozen agents
/// reach 256 and the next spawn fails with "Too many open files". Children inherit the
/// raised limit.
///
/// On macOS the target is capped at `kern.maxfilesperproc`: `setrlimit` fails there with a
/// soft value above it, whatever the hard limit says.
#[cfg(unix)]
pub fn raise_open_files() -> std::io::Result<(u64, u64)> {
    let mut lim = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: `lim` is a valid, writable `rlimit` for the duration of the call.
    if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut lim) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    // `rlim_t` is `u64` on every 64-bit unix the worker builds for.
    let before = lim.rlim_cur;
    let target = lim.rlim_max;
    #[cfg(target_os = "macos")]
    let target = {
        let mut max: libc::c_int = 0;
        let mut size = std::mem::size_of::<libc::c_int>();
        // SAFETY: the name is NUL-terminated and `max` is a writable c_int of `size` bytes.
        let r = unsafe {
            libc::sysctlbyname(
                c"kern.maxfilesperproc".as_ptr(),
                (&mut max as *mut libc::c_int).cast(),
                &mut size,
                std::ptr::null_mut(),
                0,
            )
        };
        if r == 0 && max > 0 {
            target.min(max as u64)
        } else {
            target
        }
    };
    if target <= before {
        return Ok((before, before));
    }
    lim.rlim_cur = target;
    // SAFETY: `lim` is a valid `rlimit`; the hard limit is unchanged.
    if unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &lim) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok((before, target))
}

#[cfg(not(unix))]
pub fn raise_open_files() -> std::io::Result<(u64, u64)> {
    Ok((0, 0))
}
