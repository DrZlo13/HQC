//! The free space a disk has for a conversation file that moves to another worker (SPEC §8.1):
//! the hub measures it for the parts it keeps, each worker for the file it takes in.

use std::path::Path;

/// Free bytes on the disk that holds `path` (its deepest existing ancestor); 0 if unknown.
pub fn free_bytes(path: &Path) -> u64 {
    let Some(existing) = path.ancestors().find(|p| p.exists()) else {
        return 0;
    };
    free_at(existing)
}

#[cfg(unix)]
fn free_at(existing: &Path) -> u64 {
    use std::os::unix::ffi::OsStrExt;
    let Ok(c) = std::ffi::CString::new(existing.as_os_str().as_bytes()) else {
        return 0;
    };
    let mut st = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: `c` is a NUL-terminated path and `st` is written whole when the call returns 0.
    if unsafe { libc::statvfs(c.as_ptr(), st.as_mut_ptr()) } != 0 {
        return 0;
    }
    // SAFETY: the call succeeded.
    let st = unsafe { st.assume_init() };
    #[allow(clippy::unnecessary_cast)]
    {
        (st.f_bavail as u64).saturating_mul(st.f_frsize as u64)
    }
}

/// The bytes free to this user (quotas counted) on the volume of `existing`.
#[cfg(windows)]
fn free_at(existing: &Path) -> u64 {
    use std::os::windows::ffi::OsStrExt;
    let wide: Vec<u16> = existing
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut free: u64 = 0;
    // SAFETY: `wide` is a NUL-terminated path; the call writes only the one counter it is given.
    let ok = unsafe {
        windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut free,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        0
    } else {
        free
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_disk_has_free_space_and_a_missing_path_reads_its_ancestor() {
        let dir = std::env::temp_dir();
        assert!(super::free_bytes(&dir) > 0);
        assert!(super::free_bytes(&dir.join("no-such-dir/below")) > 0);
    }
}
