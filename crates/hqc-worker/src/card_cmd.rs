//! `hqc-card`, the command a card's script calls to set values (SPEC 0.313): the worker's own
//! binary under the name `hqc-card`, through the link [`crate::cards::Cards::configure`] puts
//! first in the script's `PATH`.
//!
//! `hqc-card set key=value key:=<json> key=@<file> …` writes one line `{"set": {…}}` to the
//! descriptor `$HQC_CARD_FD`. `key=value` is a string, `key:=<json>` a JSON value, `key=@<file>` the
//! file as a `data:` URL whose type comes from the file's extension. A line the worker would drop
//! (a value over 256 KiB, or all values over 512 KiB) is refused here, a file before it is read.
//! When the worker is gone (the write fails with a broken pipe) the whole process group of the
//! script is stopped, so that a shell loop that calls this does not outlive the worker, and the
//! command exits with 1.

use std::ffi::OsStr;
use std::io::Read;
use std::path::Path;

use base64::Engine;
use serde_json::{Map, Value};

use crate::cards::{Reject, Values, MAX_LINE, MAX_VALUE};

/// The name the worker's binary acts as `hqc-card` under.
pub const NAME: &str = "hqc-card";

/// Whether the program was started as `hqc-card`.
pub fn invoked_as(arg0: &OsStr) -> bool {
    Path::new(arg0).file_name() == Some(OsStr::new(NAME))
}

/// The image types by file extension.
fn image_type(path: &str) -> Option<&'static str> {
    let ext = Path::new(path).extension()?.to_str()?.to_ascii_lowercase();
    Some(match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "bmp" => "image/bmp",
        "svg" => "image/svg+xml",
        _ => return None,
    })
}

/// The length of `data:<mime>;base64,<n bytes>` as a JSON string.
fn data_url_json_len(mime: &str, n: u64) -> u64 {
    // The quotes, `data:`, the type, `;base64,`, then four characters for every three bytes.
    2 + 5 + mime.len() as u64 + 8 + n.div_ceil(3) * 4
}

/// The line `{"set": {…}}` for `args`, with its `\n`.
pub fn build(args: &[String]) -> Result<Vec<u8>, String> {
    if args.is_empty() {
        return Err("set: no key=value given".into());
    }
    let mut set = Map::new();
    for a in args {
        let Some(at) = a.find('=') else {
            return Err(format!("{a}: expected key=value, key:=json or key=@file"));
        };
        let (key, json) = match a[..at].strip_suffix(':') {
            Some(k) => (k, true),
            None => (&a[..at], false),
        };
        if key.is_empty() {
            return Err(format!("{a}: the key is empty"));
        }
        let raw = &a[at + 1..];
        let value = if json {
            serde_json::from_str(raw).map_err(|e| format!("{key}: not JSON: {e}"))?
        } else if let Some(file) = raw.strip_prefix('@') {
            image(file)?
        } else {
            Value::String(raw.into())
        };
        set.insert(key.into(), value);
    }
    let mut line = serde_json::to_vec(&serde_json::json!({ "set": set })).expect("JSON");
    if line.len() > MAX_LINE {
        return Err(Reject::ValuesTooLarge.message().into());
    }
    Values::default()
        .apply(&line)
        .map_err(|r| r.message().to_string())?;
    line.push(b'\n');
    Ok(line)
}

/// `file` as a `data:` URL; a file that would make a value over the limit is not read.
fn image(file: &str) -> Result<Value, String> {
    let mime = image_type(file).ok_or_else(|| format!("{file}: not an image type I know"))?;
    let size = std::fs::metadata(file)
        .map_err(|e| format!("{file}: {e}"))?
        .len();
    if data_url_json_len(mime, size) > MAX_VALUE as u64 {
        return Err(format!(
            "{}: {file} is {size} bytes",
            Reject::ValueTooLarge.message()
        ));
    }
    // Not more than was checked: the file may grow between the check and the read.
    let mut bytes = Vec::new();
    std::fs::File::open(file)
        .and_then(|f| f.take(size + 1).read_to_end(&mut bytes))
        .map_err(|e| format!("{file}: {e}"))?;
    if bytes.len() as u64 > size {
        return Err(format!(
            "{}: {file} grew while it was read",
            Reject::ValueTooLarge.message()
        ));
    }
    Ok(Value::String(format!(
        "data:{mime};base64,{}",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    )))
}

/// Runs `hqc-card <args>`; the process's exit code.
pub fn run(args: &[String]) -> i32 {
    match args.split_first() {
        Some((cmd, rest)) if cmd == "set" => set(rest),
        _ => {
            eprintln!("usage: hqc-card set key=value key:=json key=@file ...");
            2
        }
    }
}

#[cfg(not(unix))]
fn set(_args: &[String]) -> i32 {
    eprintln!("hqc-card: live cards do not run on this system");
    2
}

#[cfg(unix)]
fn set(args: &[String]) -> i32 {
    use std::io::Write;
    use std::os::fd::FromRawFd;
    let line = match build(args) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("hqc-card: {e}");
            return 2;
        }
    };
    let Some(fd) = std::env::var("HQC_CARD_FD")
        .ok()
        .and_then(|s| s.parse::<i32>().ok())
    else {
        eprintln!("hqc-card: HQC_CARD_FD is not set: this runs in the script of a live card");
        return 2;
    };
    // SAFETY: the descriptor is the script's channel, which this process does not close.
    let mut out = std::mem::ManuallyDrop::new(unsafe { std::fs::File::from_raw_fd(fd) });
    match out.write_all(&line) {
        Ok(()) => 0,
        Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => {
            // The worker is gone. Stop the script, this command with it, but exit with 1.
            unsafe {
                libc::signal(libc::SIGTERM, libc::SIG_IGN);
                libc::kill(0, libc::SIGTERM);
            }
            1
        }
        Err(e) => {
            eprintln!("hqc-card: writing to descriptor {fd}: {e}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    fn parsed(line: &[u8]) -> Value {
        assert_eq!(line.last(), Some(&b'\n'));
        serde_json::from_slice(&line[..line.len() - 1]).unwrap()
    }

    #[test]
    fn strings_json_and_the_first_equals_sign() {
        let line = build(&args(&[
            "status=ok",
            "n:=3",
            "list:=[1,\"a\"]",
            "eq=a=b",
            "j=x:=y",
        ]))
        .unwrap();
        assert_eq!(
            parsed(&line),
            serde_json::json!({"set": {
                "status": "ok", "n": 3, "list": [1, "a"], "eq": "a=b", "j": "x:=y"
            }})
        );
        let null = build(&args(&["gone:=null"])).unwrap();
        assert_eq!(parsed(&null), serde_json::json!({"set": {"gone": null}}));
    }

    #[test]
    fn what_is_not_a_pair_is_refused() {
        for bad in [&["nokey"][..], &["=v"], &[":=1"], &["a:=nope"], &[]] {
            assert!(build(&args(bad)).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_file_is_a_data_url_by_its_extension() {
        let d = tempfile::tempdir().unwrap();
        let png = d.path().join("shot.PNG");
        std::fs::write(&png, b"\x89PNG").unwrap();
        let line = build(&args(&[&format!("img=@{}", png.display())])).unwrap();
        assert_eq!(
            parsed(&line)["set"]["img"],
            "data:image/png;base64,iVBORw=="
        );
        let txt = d.path().join("a.txt");
        std::fs::write(&txt, b"x").unwrap();
        assert!(build(&args(&[&format!("img=@{}", txt.display())])).is_err());
        assert!(build(&args(&["img=@/no/such/file.png"])).is_err());
    }

    /// The size is checked on the file's length, before it is read: a file of the right size is
    /// refused though it could not be read (a sparse file is as large as it says).
    #[test]
    fn a_file_over_the_limit_is_refused_before_it_is_read() {
        let d = tempfile::tempdir().unwrap();
        // 3 * ((256 KiB - 30) / 4) bytes make a data URL just over the limit.
        let big = d.path().join("big.png");
        let f = std::fs::File::create(&big).unwrap();
        f.set_len(200_000).unwrap();
        let e = build(&args(&[&format!("img=@{}", big.display())])).unwrap_err();
        assert!(e.starts_with("hqc: value too large"), "{e}");
        // Just under: 190_000 bytes are 253_336 characters of base64.
        let ok = d.path().join("ok.png");
        std::fs::File::create(&ok)
            .unwrap()
            .set_len(190_000)
            .unwrap();
        assert!(build(&args(&[&format!("img=@{}", ok.display())])).is_ok());
        assert_eq!(
            data_url_json_len("image/png", 190_000),
            2 + 5 + 9 + 8 + 253_336
        );
    }

    #[test]
    fn the_limits_of_the_worker_hold_here_too() {
        let big = "x".repeat(MAX_VALUE);
        let e = build(&args(&[&format!("a={big}")])).unwrap_err();
        assert_eq!(e, "hqc: value too large");
        let half = "x".repeat(MAX_VALUE - 100);
        let e = build(&args(&[
            &format!("a={half}"),
            &format!("b={half}"),
            &format!("c={half}"),
        ]))
        .unwrap_err();
        assert_eq!(e, "hqc: values too large");
    }

    #[test]
    fn it_is_known_by_its_name() {
        assert!(invoked_as(OsStr::new("/w/bin/hqc-card")));
        assert!(invoked_as(OsStr::new("hqc-card")));
        assert!(!invoked_as(OsStr::new("/w/bin/hqc-worker")));
        assert!(!invoked_as(OsStr::new("/w/hqc-card/hqc-worker")));
    }
}
