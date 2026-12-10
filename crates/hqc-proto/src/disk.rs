//! The free space a disk has for a conversation file that moves to another worker (SPEC §8.1):
//! the hub measures it for the parts it keeps, each worker for the file it takes in.

use std::path::Path;

/// Free bytes on the disk that holds `path` (its deepest existing ancestor); 0 if unknown.
pub fn free_bytes(path: &Path) -> u64 {
    use std::os::unix::ffi::OsStrExt;
    let Some(existing) = path.ancestors().find(|p| p.exists()) else {
        return 0;
    };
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
