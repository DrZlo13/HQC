//! What differs between the systems the worker runs on, where a few lines do it.
//!
//! File modes: on Unix the worker's private folders and files are 0700 and 0600. Windows has no
//! mode bits; there they are created inside `HQC_HOME`, in the user's profile, and inherit its
//! ACL, which already keeps other users out. [`DirBuilderExt::mode`] and
//! [`OpenOptionsExt::mode`] are then no-ops, so that the same code builds on both.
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
