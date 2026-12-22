//! What differs between the systems the worker runs on, where a few lines do it.
//!
//! File modes: on Unix the worker's private folders and files are 0700 and 0600. Windows has no
//! mode bits; there [`owner_only`] closes a folder or a file to every user but the worker's own
//! with a protected DACL, since what it inherits from its parent may let others in: the worker
//! closes `HQC_HOME` at its start and every key store and secrets folder as it makes them.
//! [`DirBuilderExt::mode`] and [`OpenOptionsExt::mode`] are no-ops there, so that the same code
//! builds on both.
//!
//! Canonical paths: [`Canonical::canonical`].

use std::path::{Path, PathBuf};

#[cfg(unix)]
pub use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};

/// `mode` on Windows: no-op (see the module).
#[cfg(not(unix))]
pub trait DirBuilderExt {
    fn mode(&mut self, mode: u32) -> &mut Self;
}

#[cfg(not(unix))]
impl DirBuilderExt for std::fs::DirBuilder {
    fn mode(&mut self, _mode: u32) -> &mut Self {
        self
    }
}

/// `mode` on Windows: no-op (see the module).
#[cfg(not(unix))]
pub trait OpenOptionsExt {
    fn mode(&mut self, mode: u32) -> &mut Self;
}

#[cfg(not(unix))]
impl OpenOptionsExt for std::fs::OpenOptions {
    fn mode(&mut self, _mode: u32) -> &mut Self {
        self
    }
}

/// [`Path::canonicalize`] as the worker uses it: on Windows without the `\\?\` prefix the
/// system puts before every canonical path, where the path is a plain one on a drive or a
/// share. The worker compares the paths it canonicalized with each other (roots, workspaces,
/// bindings), and the hub and the client show them: `C:\Users\me\x`, not `\\?\C:\Users\me\x`.
pub trait Canonical {
    fn canonical(&self) -> std::io::Result<PathBuf>;
}

impl Canonical for Path {
    fn canonical(&self) -> std::io::Result<PathBuf> {
        let c = self.canonicalize()?;
        #[cfg(windows)]
        let c = plain(c);
        Ok(c)
    }
}

/// `\\?\C:\x` as `C:\x`, `\\?\UNC\server\share\x` as `\\server\share\x`, when the result is
/// short enough for the classic API (under 260) and has no part the classic API reads otherwise
/// (a trailing dot or space, a device name such as `con`); anything else as it is.
#[cfg(windows)]
fn plain(c: PathBuf) -> PathBuf {
    let Some(s) = c.to_str() else { return c };
    let out = if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        let b = rest.as_bytes();
        if !(b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'\\') {
            return c;
        }
        rest.to_string()
    } else {
        return c;
    };
    const DEVICES: [&str; 22] = [
        "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8",
        "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
    ];
    let odd = out.split('\\').skip(1).any(|part| {
        let stem = part.split('.').next().unwrap_or("").to_ascii_lowercase();
        part.ends_with('.') || part.ends_with(' ') || DEVICES.contains(&stem.as_str())
    });
    if out.len() >= 260 || odd {
        return c;
    }
    out.into()
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn verbatim_prefixes_go_where_the_classic_path_reads_the_same() {
        let p = |s: &str| plain(PathBuf::from(s));
        assert_eq!(p(r"\\?\C:\Users\me\x"), PathBuf::from(r"C:\Users\me\x"));
        assert_eq!(p(r"\\?\UNC\nas\share\x"), PathBuf::from(r"\\nas\share\x"));
        for kept in [r"\\?\C:\a\con", r"\\?\C:\a\b.", r"\\?\Volume{1}\x", r"C:\x"] {
            assert_eq!(p(kept), PathBuf::from(kept), "{kept}");
        }
        let long = format!(r"\\?\C:\{}", "a".repeat(300));
        assert_eq!(p(&long), PathBuf::from(&long));
        let here = std::env::current_dir().unwrap();
        assert!(!here
            .canonical()
            .unwrap()
            .to_string_lossy()
            .starts_with(r"\\?\"));
    }
}

/// [`Canonical::canonical`] of `p`, in place of `std::fs::canonicalize`.
pub fn canonical(p: impl AsRef<Path>) -> std::io::Result<PathBuf> {
    p.as_ref().canonical()
}

/// The user's home folder: `$HOME`, and on Windows, where it is usually unset outside Git Bash,
/// `%USERPROFILE%`. An empty value counts as unset.
pub fn home_dir() -> Option<PathBuf> {
    let var = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty());
    #[cfg(windows)]
    let home = var("HOME").or_else(|| var("USERPROFILE"));
    #[cfg(not(windows))]
    let home = var("HOME");
    home.map(PathBuf::from)
}

/// Whether `a` and `b` name the same environment variable: without case on Windows.
pub fn same_var(a: &str, b: &str) -> bool {
    if cfg!(windows) {
        a.eq_ignore_ascii_case(b)
    } else {
        a == b
    }
}

/// Windows: the processes the worker starts do not inherit its own stdin, stdout and stderr. A
/// child gets every inheritable handle of its parent there, not only its three streams, so a
/// program an agent left running would keep the worker's log file open, and `>> worker.log` of
/// the worker's next start would fail on it. On Unix a child's streams replace the worker's own.
pub fn keep_std_handles() {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{SetHandleInformation, HANDLE_FLAG_INHERIT};
        use windows_sys::Win32::System::Console::{
            GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
        };
        for which in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
            // SAFETY: only the inherit flag of a handle of this process changes; a missing
            // stream is a null handle, which the call refuses.
            unsafe { SetHandleInformation(GetStdHandle(which), HANDLE_FLAG_INHERIT, 0) };
        }
    }
}

/// Windows: `path` gets a protected DACL with one entry, for the user this process runs as
/// (full access, inherited by the files and folders made in it), and so does everything already
/// inside it when `path` is a folder: nothing is inherited from the parent any more, so the
/// token, the ssh keys and the outbox are closed to other local users wherever `HQC_HOME` lies.
/// Each of them must belong to that user first, as on Unix: the owner of an object may always
/// rewrite its DACL, so another user who made `HQC_HOME` (a folder outside the profile, such as
/// `C:\hqc`) could open it again and replace `worker.toml`; such a path is refused with
/// `PermissionDenied` before anything is changed on it. So is a link (a junction, which anyone
/// may make) of another user's inside it: the worker would write through it into their folder.
/// A link of this user's own is left alone, but `path` itself must not be one. The
/// Administrators group counts as that user: what an elevated process makes belongs to the group,
/// and an administrator can take any file over anyway. Elsewhere the mode bits do it and this
/// does nothing.
pub fn owner_only(path: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        win::owner_only(path)
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        Ok(())
    }
}

/// [`owner_only`] for the worker's home folder, which is made when it is missing: 0700 on Unix,
/// as the first `enroll` always made it, so that `worker.toml` is not readable by other users.
pub fn private_home(dir: &Path) -> std::io::Result<()> {
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    owner_only(dir)
}

#[cfg(windows)]
mod win {
    use super::*;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{CloseHandle, LocalFree, HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Security::Authorization::{
        ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
        GetSecurityInfo, SetSecurityInfo, SDDL_REVISION_1, SE_FILE_OBJECT,
    };
    use windows_sys::Win32::Security::{
        GetSecurityDescriptorDacl, GetTokenInformation, TokenUser, ACL, DACL_SECURITY_INFORMATION,
        OWNER_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION, PSID, TOKEN_QUERY,
        TOKEN_USER,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_LIST_DIRECTORY,
        FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING, READ_CONTROL,
        WRITE_DAC,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    /// The text of a NUL-terminated wide string.
    pub fn wide(p: *const u16) -> String {
        let mut n = 0;
        // SAFETY: the caller passes a NUL-terminated string that lives for the call.
        while unsafe { *p.add(n) } != 0 {
            n += 1;
        }
        // SAFETY: `n` is the length before the NUL, inside that string.
        unsafe { String::from_utf16_lossy(std::slice::from_raw_parts(p, n)) }
    }

    /// `path` as a NUL-terminated wide string.
    fn nul(path: &Path) -> Vec<u16> {
        path.as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    /// The SID of the user this process runs as, as `S-1-5-…`.
    pub fn my_sid() -> std::io::Result<String> {
        let mut token: HANDLE = std::ptr::null_mut();
        // SAFETY: the current process is always there; `token` is written by the call.
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
        let mut len = 0u32;
        // SAFETY: a null buffer with no length asks for the size.
        unsafe { GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut len) };
        if len == 0 {
            // SAFETY: `token` is the handle the call above opened.
            unsafe { CloseHandle(token) };
            return Err(std::io::Error::last_os_error());
        }
        // u64 words: `TOKEN_USER` holds a pointer and must be aligned.
        let mut buf = vec![0u64; (len as usize).div_ceil(8)];
        // SAFETY: `buf` has the `len` bytes the first call asked for.
        let ok = unsafe {
            GetTokenInformation(token, TokenUser, buf.as_mut_ptr().cast(), len, &mut len)
        } != 0;
        // SAFETY: `token` is the handle the call above opened.
        unsafe { CloseHandle(token) };
        if !ok {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: `buf` holds the `TOKEN_USER` the call wrote; its SID points into `buf`.
        let sid = unsafe { (*(buf.as_ptr() as *const TOKEN_USER)).User.Sid };
        sid_text(sid)
    }

    /// The text of `sid`, as `S-1-5-…`.
    fn sid_text(sid: PSID) -> std::io::Result<String> {
        let mut text: *mut u16 = std::ptr::null_mut();
        // SAFETY: `sid` is a valid SID for the call; `text` is freed below.
        if unsafe { ConvertSidToStringSidW(sid, &mut text) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
        let s = wide(text);
        // SAFETY: the system allocated `text`; `LocalFree` takes it back.
        unsafe { LocalFree(text.cast()) };
        Ok(s)
    }

    /// The Administrators group (`BUILTIN\Administrators`).
    pub const ADMINISTRATORS: &str = "S-1-5-32-544";

    /// A file, a folder or a link itself (not what it points to), open: the owner that is read
    /// and the DACL that is set are of one object, whatever takes its path meanwhile.
    pub struct Object(HANDLE);

    impl Object {
        fn open(path: &Path, access: u32) -> std::io::Result<Self> {
            Self::with(path, access, FILE_SHARE_DELETE)
        }

        /// Open so that the path keeps naming this object until it is dropped: without
        /// `FILE_SHARE_DELETE` nobody can rename or delete it. The right to read its content is
        /// asked for because Windows checks the sharing only of handles that have one like it.
        pub fn hold(path: &Path, access: u32) -> std::io::Result<Self> {
            Self::with(path, access | FILE_LIST_DIRECTORY, 0)
        }

        fn with(path: &Path, access: u32, share: u32) -> std::io::Result<Self> {
            let name = nul(path);
            // SAFETY: `name` is a NUL-terminated path; no security attributes, no template.
            let h = unsafe {
                CreateFileW(
                    name.as_ptr(),
                    access,
                    FILE_SHARE_READ | FILE_SHARE_WRITE | share,
                    std::ptr::null(),
                    OPEN_EXISTING,
                    FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                    std::ptr::null_mut(),
                )
            };
            if h == INVALID_HANDLE_VALUE {
                return Err(std::io::Error::last_os_error());
            }
            Ok(Self(h))
        }

        /// The SID of its owner, as `S-1-5-…`.
        fn owner(&self) -> std::io::Result<String> {
            let mut owner: PSID = std::ptr::null_mut();
            let mut sd: *mut std::ffi::c_void = std::ptr::null_mut();
            // SAFETY: our open handle; `owner` points into `sd`, freed below.
            let code = unsafe {
                GetSecurityInfo(
                    self.0,
                    SE_FILE_OBJECT,
                    OWNER_SECURITY_INFORMATION,
                    &mut owner,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    &mut sd,
                )
            };
            if code != 0 {
                return Err(std::io::Error::from_raw_os_error(code as i32));
            }
            let out = if owner.is_null() {
                Err(std::io::Error::other(
                    "the security descriptor has no owner",
                ))
            } else {
                sid_text(owner)
            };
            // SAFETY: the system allocated `sd`; `LocalFree` takes it back.
            unsafe { LocalFree(sd.cast()) };
            out
        }

        /// The protected DACL of `sid` alone on it.
        fn close_to(&self, sid: &str) -> std::io::Result<()> {
            // `D:P` — protected, nothing inherited from the parent; `(A;OICI;FA;;;<sid>)` — full
            // access for that SID, inherited by the files (OI) and the folders (CI) made in it.
            let sddl: Vec<u16> = std::ffi::OsStr::new(&format!("D:P(A;OICI;FA;;;{sid})"))
                .encode_wide()
                .chain(std::iter::once(0))
                .collect();
            let mut sd: *mut std::ffi::c_void = std::ptr::null_mut();
            // SAFETY: `sddl` is NUL-terminated; `sd` is freed below.
            if unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    sddl.as_ptr(),
                    SDDL_REVISION_1,
                    &mut sd,
                    std::ptr::null_mut(),
                )
            } == 0
            {
                return Err(std::io::Error::last_os_error());
            }
            let (mut present, mut defaulted) = (0i32, 0i32);
            let mut dacl: *mut ACL = std::ptr::null_mut();
            // SAFETY: `sd` is the descriptor the call above made; `dacl` points into it.
            let got =
                unsafe { GetSecurityDescriptorDacl(sd, &mut present, &mut dacl, &mut defaulted) };
            let out = if got == 0 {
                Err(std::io::Error::last_os_error())
            } else if present == 0 || dacl.is_null() {
                Err(std::io::Error::other("the security descriptor has no DACL"))
            } else {
                // SAFETY: our open handle and the descriptor's DACL; the owner and the group
                // are left as they are.
                let code = unsafe {
                    SetSecurityInfo(
                        self.0,
                        SE_FILE_OBJECT,
                        DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                        dacl,
                        std::ptr::null_mut(),
                    )
                };
                if code == 0 {
                    Ok(())
                } else {
                    Err(std::io::Error::from_raw_os_error(code as i32))
                }
            };
            // SAFETY: the system allocated `sd`; `LocalFree` takes it back.
            unsafe { LocalFree(sd.cast()) };
            out
        }
    }

    impl Drop for Object {
        fn drop(&mut self) {
            // SAFETY: our own handle, not used after this.
            unsafe { CloseHandle(self.0) };
        }
    }

    /// The SID of the owner of `path`, as `S-1-5-…`; a link is not followed.
    pub fn owner(path: &Path) -> std::io::Result<String> {
        Object::open(path, READ_CONTROL)?.owner()
    }

    /// `owner` of `path` is `sid` or the Administrators group, or the refusal that names it.
    fn mine(path: &Path, owner: &str, sid: &str) -> std::io::Result<()> {
        if owner == sid || owner == ADMINISTRATORS {
            return Ok(());
        }
        Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!(
                "{} belongs to {owner}, not to the user the worker runs as ({sid}): its owner \
                 could open it to others again; make the worker's user its owner (`icacls <path> \
                 /setowner <user> /T`) or use another folder",
                path.display()
            ),
        ))
    }

    /// Closes `path`, a file or a folder of `sid` that `open` opens, to everyone else.
    pub fn close(
        path: &Path,
        sid: &str,
        open: fn(&Path, u32) -> std::io::Result<Object>,
    ) -> std::io::Result<Object> {
        let o = match open(path, READ_CONTROL | WRITE_DAC) {
            Ok(o) => o,
            // Another user's object may let itself be read but not changed: name its owner.
            Err(e) => {
                mine(path, &owner(path)?, sid)?;
                return Err(e);
            }
        };
        mine(path, &o.owner()?, sid)?;
        o.close_to(sid)?;
        Ok(o)
    }

    /// [`super::owner_only`].
    pub fn owner_only(path: &Path) -> std::io::Result<()> {
        let sid = my_sid()?;
        let kind = std::fs::symlink_metadata(path)?;
        if kind.is_symlink() {
            return Err(std::io::Error::other(format!(
                "{} is a link: use the folder it points to",
                path.display()
            )));
        }
        // Held to the end: another user who could write in the folder before it was closed must
        // not put one of their own in its place.
        let _held = close(path, &sid, Object::hold)?;
        // What was made before the folder was closed keeps the entries it inherited then.
        let mut dirs = Vec::new();
        if kind.is_dir() {
            dirs.push(path.to_path_buf());
        }
        while let Some(dir) = dirs.pop() {
            for e in std::fs::read_dir(&dir)? {
                let e = e?;
                let kind = e.file_type()?;
                if kind.is_symlink() {
                    mine(&e.path(), &owner(&e.path())?, &sid)?;
                    continue;
                }
                close(&e.path(), &sid, Object::open)?;
                if kind.is_dir() {
                    dirs.push(e.path());
                }
            }
        }
        Ok(())
    }
}

#[cfg(all(test, windows))]
mod acl_tests {
    use super::*;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Authorization::{
        ConvertSecurityDescriptorToStringSecurityDescriptorW, GetNamedSecurityInfoW,
        SDDL_REVISION_1, SE_FILE_OBJECT,
    };
    use windows_sys::Win32::Security::{ACL, DACL_SECURITY_INFORMATION};

    /// The DACL of `path` as SDDL.
    fn dacl(path: &Path) -> String {
        let name: Vec<u16> = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let mut dacl: *mut ACL = std::ptr::null_mut();
        let mut sd: *mut std::ffi::c_void = std::ptr::null_mut();
        // SAFETY: `name` is a NUL-terminated path; the buffers are freed below.
        let code = unsafe {
            GetNamedSecurityInfoW(
                name.as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut dacl,
                std::ptr::null_mut(),
                &mut sd,
            )
        };
        assert_eq!(code, 0, "reading the DACL of {}", path.display());
        let mut text: *mut u16 = std::ptr::null_mut();
        let mut len = 0u32;
        // SAFETY: `sd` is the descriptor the call above made; `text` is freed below.
        let ok = unsafe {
            ConvertSecurityDescriptorToStringSecurityDescriptorW(
                sd,
                SDDL_REVISION_1,
                DACL_SECURITY_INFORMATION,
                &mut text,
                &mut len,
            )
        };
        assert_ne!(ok, 0, "the DACL of {} as SDDL", path.display());
        let s = win::wide(text);
        // SAFETY: the system allocated both; `LocalFree` takes them back.
        unsafe {
            LocalFree(sd.cast());
            LocalFree(text.cast());
        }
        s
    }

    /// The SIDs named in a DACL's SDDL.
    fn sids(sddl: &str) -> Vec<&str> {
        sddl.split(|c: char| !(c.is_ascii_alphanumeric() || c == '-'))
            .filter(|t| t.starts_with("S-1-"))
            .collect()
    }

    /// A folder, a subfolder and a file in it end with one entry, the user's own, and nothing
    /// inherited; a file made afterwards inherits it; doing it twice changes nothing.
    #[test]
    fn owner_only_leaves_the_users_entry_alone_and_nothing_inherited() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonical().unwrap();
        let keys = root.join("keys");
        std::fs::create_dir_all(&keys).unwrap();
        let key = keys.join("id_ed25519");
        std::fs::write(&key, b"key").unwrap();
        owner_only(&root).unwrap();
        let sid = win::my_sid().unwrap();
        for p in [&root, &keys, &key] {
            let sddl = dacl(p);
            assert!(sddl.starts_with("D:P"), "{sddl}");
            assert!(sddl.contains("FA"), "{sddl}");
            assert_eq!(sids(&sddl), vec![sid.as_str()], "{sddl}");
        }
        // Made after: the one entry of the folder it is in, marked as inherited.
        let later = keys.join("later");
        std::fs::write(&later, b"x").unwrap();
        let sddl = dacl(&later);
        assert!(sddl.contains("(A;ID;FA;"), "{sddl}");
        assert_eq!(sids(&sddl), vec![sid.as_str()], "{sddl}");
        let before = dacl(&root);
        owner_only(&root).unwrap();
        assert_eq!(dacl(&root), before);
    }
    /// The owner is read as the SID text; a folder made by this process belongs to its user, or
    /// to the Administrators group when the process is elevated; `owner_only` takes both and
    /// leaves the owner as it is (SPEC §2.1).
    #[test]
    fn a_folder_of_this_user_is_its_own() {
        let dir = tempfile::tempdir().unwrap();
        let mine = [win::my_sid().unwrap(), win::ADMINISTRATORS.to_string()];
        let f = dir.path().join("worker.toml");
        std::fs::write(&f, b"x").unwrap();
        let owner = win::owner(&f).unwrap();
        assert!(mine.contains(&owner), "{owner}");
        assert_eq!(win::owner(dir.path()).unwrap(), owner);
        owner_only(dir.path()).unwrap();
        assert_eq!(win::owner(&f).unwrap(), owner);
    }

    /// The folder cannot be replaced by another while its content is being closed.
    #[test]
    fn a_folder_being_closed_keeps_its_path() {
        let dir = tempfile::tempdir().unwrap();
        let (home, other) = (dir.path().join("home"), dir.path().join("other"));
        std::fs::create_dir_all(&home).unwrap();
        let sid = win::my_sid().unwrap();
        let held = win::close(&home, &sid, win::Object::hold).unwrap();
        assert!(std::fs::rename(&home, &other).is_err());
        std::fs::write(home.join("worker.toml"), b"x").unwrap();
        drop(held);
        std::fs::rename(&home, &other).unwrap();
    }

    /// A link inside is not followed, so what it points to keeps its DACL; the folder itself must
    /// not be a link.
    #[test]
    fn links_are_not_followed() {
        let dir = tempfile::tempdir().unwrap();
        let (home, other) = (dir.path().join("home"), dir.path().join("other"));
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        let link = home.join("outbox");
        let made = std::process::Command::new("cmd")
            .args(["/d", "/c", "mklink", "/J"])
            .args([&link, &other])
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
        let before = dacl(&other);
        owner_only(&home).unwrap();
        assert!(dacl(&home).starts_with("D:P"));
        assert_eq!(dacl(&other), before);
        let e = owner_only(&link).unwrap_err();
        assert!(e.to_string().contains("is a link"), "{e}");
        assert_eq!(dacl(&other), before);
    }

    /// A folder of anyone else is refused, and nothing on it changes: the system's own folder
    /// belongs to TrustedInstaller.
    #[test]
    fn a_folder_of_another_owner_is_refused() {
        let dir = PathBuf::from(std::env::var_os("SystemRoot").unwrap());
        let before = dacl(&dir);
        let e = owner_only(&dir).unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::PermissionDenied);
        assert!(e.to_string().contains("belongs to S-1-5-80-"), "{e}");
        assert_eq!(dacl(&dir), before);
    }
}
