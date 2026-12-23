//! Reads one configuration file the user registered, read-only (ADR-035). Its real path must be the
//! registered one, checked right before it is opened, and it must be a regular file on this disk of at
//! most 1 MiB. What is read goes only to `steward_core::config::read`, and no error quotes it.

use std::io::Read;
use std::path::PathBuf;

use steward_core::config::MAX_BYTES;

use crate::exec::{CommandOutput, Exec, sh};
use crate::repo::{
    check_path, failure, larger_than, leaves_this_computer, moved, on_this_disk, same_path,
};
use crate::windows::strip_verbatim;

const NOT_THERE: &str = "is not there, or steward may not see it";
const NOT_REGULAR: &str = "is not a regular file";
const IN_CLOUD: &str = "is only in the cloud; opening it would download it";
const UNREADABLE: &str = "cannot be read";
/// Why a distro's path that is really on the Windows host is refused.
pub const ON_WINDOWS: &str = "is on a Windows drive: register it with its Windows path";

/// The rules for the text of a file's path, before anything is looked at.
pub fn check_file(path: &str, windows: bool) -> Result<(), String> {
    check_path(path, windows)?;
    let top = path.split('/').nth(1).filter(|_| !windows);
    match top {
        Some(top @ ("proc" | "sys" | "dev")) => {
            Err(format!("path must not be in /{top}, which holds no files"))
        }
        _ => Ok(()),
    }
}

/// The real path of a file of the host, and as text.
fn resolve(path: &str) -> Result<(PathBuf, String), String> {
    if leaves_this_computer(path) {
        return Err(format!("{path} leads to the network, or into a WSL distro"));
    }
    let real = std::fs::canonicalize(path).map_err(|_| format!("{path} {NOT_THERE}"))?;
    let text = real
        .to_str()
        .ok_or_else(|| format!("{path} is not a path in Unicode"))?;
    // A network drive's real path starts with `\\`, which `check_path` refuses.
    let text = if cfg!(windows) {
        strip_verbatim(text)
    } else {
        text.to_string()
    };
    check_file(&text, cfg!(windows)).map_err(|e| {
        if text == path {
            return format!("{path}: {e}");
        }
        format!("{path} is really {text}: {e}")
    })?;
    Ok((real, text))
}

/// Whether steward may open what is at a real path of the host. Does not open it.
fn look(real: &std::path::Path, path: &str) -> Result<(), String> {
    let meta = std::fs::symlink_metadata(real).map_err(|_| format!("{path} {NOT_THERE}"))?;
    if !meta.is_file() {
        return Err(format!("{path} {NOT_REGULAR}"));
    }
    if !on_this_disk(&meta) {
        return Err(format!("{path} {IN_CLOUD}"));
    }
    if meta.len() > MAX_BYTES {
        return Err(format!("{path} is {}", larger_than(MAX_BYTES)));
    }
    Ok(())
}

/// The real path of a file of the host, if steward may read it. Does not open it.
pub fn host_file(path: &str) -> Result<String, String> {
    let (real, text) = resolve(path)?;
    look(&real, path)?;
    Ok(text)
}

/// Reads the file at the registered path `path` of the host.
pub fn read_host(path: &str) -> Result<Vec<u8>, String> {
    let (real, text) = resolve(path)?;
    if !same_path(&text, path, cfg!(windows)) {
        return Err(moved(path, &text));
    }
    look(&real, path)?;
    let mut bytes = Vec::new();
    std::fs::File::open(&real)
        .and_then(|f| f.take(MAX_BYTES + 1).read_to_end(&mut bytes))
        .map_err(|_| format!("{path} {UNREADABLE}"))?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(format!("{path} is {}", larger_than(MAX_BYTES)));
    }
    Ok(bytes)
}

/// Checks the file at `$1` and, when `$2` is `read`, prints its size, a NUL and its content. Exits 3 when it
/// is not there, 4 when its real path, which it prints, is another one, 5 when it is no regular file, 6 when it
/// cannot be read, 7 above 1 MiB and 8 on a drive of the Windows host (9p, or virtiofs): from there nobody can
/// tell a file that is only in the cloud, and opening it would download it.
pub const FILE_SCRIPT: &str = r#"# steward-file
real=$(readlink -f -- "$1") && [ -e "$real" ] || exit 3
[ "$real" = "$1" ] || { printf '%s' "$real"; exit 4; }
[ -f "$real" ] || exit 5
case $(stat -f -c %t -- "$real") in *1021997|*6a656a63) exit 8;; esac
[ -r "$real" ] || exit 6
size=$(stat -c %s -- "$real") || exit 3
[ "$size" -le 1048576 ] || exit 7
[ "$2" = read ] || exit 0
printf '%s\0' "$size"
head -c "$size" -- "$real"
"#;

/// Why a file is refused, from how [`FILE_SCRIPT`] ended. `None`: it was not.
fn refused(path: &str, out: &CommandOutput) -> Option<String> {
    let why = match out.code {
        Some(0) => return None,
        Some(3) => NOT_THERE,
        Some(4) => return Some(moved(path, &out.stdout_text())),
        Some(5) => NOT_REGULAR,
        Some(6) => UNREADABLE,
        Some(7) => return Some(format!("{path} is {}", larger_than(MAX_BYTES))),
        Some(8) => ON_WINDOWS,
        _ => return Some(format!("{path} {UNREADABLE}: {}", failure(out))),
    };
    Some(format!("{path} {why}"))
}

/// [`host_file`] for a file in a distro, which must be running.
pub async fn wsl_file<E: Exec>(exec: &E, path: &str) -> Result<String, String> {
    let mut path = path.to_string();
    // The second time with the real path the first one printed.
    for last in [false, true] {
        check_file(&path, false)?;
        let out = sh(exec, FILE_SCRIPT, &[path.as_str(), "check"])
            .await
            .map_err(|e| e.to_string())?;
        match refused(&path, &out) {
            None => break,
            Some(_) if out.code == Some(4) && !last => {
                path =
                    String::from_utf8(out.stdout).map_err(|_| "its real path is not UTF-8 text")?;
            }
            Some(why) => return Err(why),
        }
    }
    Ok(path)
}

/// [`read_host`] for a file in a distro, which must be running.
pub async fn read_wsl<E: Exec>(exec: &E, path: &str) -> Result<Vec<u8>, String> {
    check_file(path, false)?;
    let out = sh(exec, FILE_SCRIPT, &[path, "read"])
        .await
        .map_err(|e| e.to_string())?;
    if let Some(why) = refused(path, &out) {
        return Err(why);
    }
    let end = out.stdout.iter().position(|b| *b == 0);
    let size: Option<usize> =
        end.and_then(|end| std::str::from_utf8(&out.stdout[..end]).ok()?.parse().ok());
    let content = end.map(|end| &out.stdout[end + 1..]);
    match (size, content) {
        (Some(size), Some(content)) if content.len() == size && size as u64 <= MAX_BYTES => {
            Ok(content.to_vec())
        }
        _ => Err(format!("{path} changed while it was read; try again")),
    }
}
