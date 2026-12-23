//! Reading one registered configuration file (ADR-035), on made-up files in a temporary folder.

#![allow(clippy::unwrap_used)] // Tests may panic on unexpected values.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use steward_core::config::MAX_BYTES;
use steward_discovery::exec::{CommandOutput, Exec, ExecError};
use steward_discovery::file::{FILE_SCRIPT, check_file, host_file, read_host, read_wsl, wsl_file};

const MARKER: &str = "marker-hunter2";

/// A folder of its own, deleted at the end.
struct Temp(PathBuf);

impl Temp {
    fn new() -> Self {
        use std::sync::atomic::{AtomicU32, Ordering};
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("steward-file-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(std::fs::canonicalize(dir).unwrap())
    }

    /// Writes a file and gives its path as a user has it.
    fn write(&self, name: &str, content: &[u8]) -> String {
        let path = self.0.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, content).unwrap();
        plain(&path)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn plain(path: &Path) -> String {
    path.to_str().unwrap().replace(r"\\?\", "")
}

/// A folder link that needs no privilege: a junction on Windows, a symbolic link elsewhere.
fn link_folder(to: &Path, link: &Path) {
    #[cfg(windows)]
    {
        let args = ["/d", "/c", "mklink", "/J", &plain(link), &plain(to)];
        let done = std::process::Command::new("cmd").args(args).output();
        assert!(done.unwrap().status.success());
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(to, link).unwrap();
}

#[test]
fn a_file_is_read_only_at_its_real_path() {
    let t = Temp::new();
    let real = t.write("real/app.conf", MARKER.as_bytes());
    assert_eq!(host_file(&real).unwrap(), real);
    assert_eq!(read_host(&real).unwrap(), MARKER.as_bytes());

    link_folder(&t.0.join("real"), &t.0.join("linked"));
    let linked = plain(&t.0.join("linked").join("app.conf"));
    assert_eq!(
        host_file(&linked).unwrap(),
        real,
        "followed once, to register it"
    );
    let why = read_host(&linked).unwrap_err();
    assert!(
        why.contains("register that path") && !why.contains(MARKER),
        "{why}"
    );

    let folder = plain(&t.0.join("real"));
    let missing = plain(&t.0.join("missing.conf"));
    for (path, says) in [
        (&folder, "is not a regular file"),
        (&missing, "is not there"),
    ] {
        for why in [host_file(path).unwrap_err(), read_host(path).unwrap_err()] {
            assert!(why.contains(says), "{why}");
        }
    }
}

#[test]
fn a_file_over_the_limit_is_not_read() {
    let t = Temp::new();
    let most = vec![b'a'; usize::try_from(MAX_BYTES).unwrap()];
    let path = t.write("most.conf", &most);
    assert_eq!(read_host(&path).unwrap().len(), most.len());
    let path = t.write("more.conf", &[&most[..], b"a"].concat());
    assert!(
        read_host(&path)
            .unwrap_err()
            .ends_with("is larger than 1 MiB")
    );
    assert!(host_file(&path).is_err());
}

/// The attribute a cloud folder's placeholder carries; opening it would download it.
#[cfg(windows)]
#[test]
fn a_file_that_is_only_in_the_cloud_is_not_opened() {
    let t = Temp::new();
    let path = t.write("profile.ps1", MARKER.as_bytes());
    let done = std::process::Command::new("attrib")
        .args(["+O", &path])
        .output();
    assert!(done.unwrap().status.success());
    for why in [host_file(&path).unwrap_err(), read_host(&path).unwrap_err()] {
        assert!(why.contains("only in the cloud"), "{why}");
    }
}

#[test]
fn folders_that_hold_no_files_are_refused_by_the_text_of_the_path() {
    for path in ["/proc/self/environ", "/sys/kernel/x", "/dev/stdin"] {
        assert!(
            check_file(path, false)
                .unwrap_err()
                .contains("holds no files"),
            "{path}"
        );
    }
    for path in ["/home/user/dev/x.conf", "/etc/wsl.conf"] {
        assert_eq!(check_file(path, false), Ok(()));
    }
    assert!(check_file(r"\\server\share\x.conf", true).is_err());
    assert!(check_file(r"\\wsl.localhost\Ubuntu\etc\wsl.conf", true).is_err());
}

/// Answers the script and records its arguments.
struct Distro(Vec<CommandOutput>, Mutex<Vec<Vec<String>>>);

impl Distro {
    fn new(answers: &[(i32, &[u8])]) -> Self {
        let answer = |(code, stdout): &(i32, &[u8])| CommandOutput {
            code: Some(*code),
            stdout: stdout.to_vec(),
            stderr: Vec::new(),
        };
        Self(answers.iter().map(answer).collect(), Mutex::default())
    }
}

impl Exec for Distro {
    async fn run(&self, program: &str, args: &[&str]) -> Result<CommandOutput, ExecError> {
        assert_eq!(
            (program, &args[..3]),
            ("/bin/sh", &["-c", FILE_SCRIPT, "sh"][..])
        );
        let mut calls = self.1.lock().unwrap();
        calls.push(args[3..].iter().map(|a| a.to_string()).collect());
        Ok(self.0[calls.len() - 1].clone())
    }
}

#[tokio::test]
async fn a_distros_file_is_taken_whole_or_not_at_all() {
    let d = Distro::new(&[(0, b"5\0a\0b\nc")]);
    assert_eq!(read_wsl(&d, "/etc/x.conf").await.unwrap(), b"a\0b\nc");
    assert_eq!(d.1.lock().unwrap()[0], ["/etc/x.conf", "read"]);
    let bad: [(i32, &[u8], &str); 11] = [
        (0, b"6\0short", "changed while it was read"),
        (0, b"1\0marker-hunter2", "changed while it was read"),
        (0, b"x\0marker-hunter2", "changed while it was read"),
        (0, b"marker-hunter2", "changed while it was read"),
        (3, b"", "is not there"),
        (4, b"/real/x.conf", "is really /real/x.conf"),
        (5, b"", "not a regular file"),
        (6, b"", "cannot be read"),
        (7, b"", "larger than 1 MiB"),
        (8, b"", "with its Windows path"),
        (1, b"marker-hunter2", "cannot be read"),
    ];
    for (code, stdout, says) in bad {
        let why = read_wsl(&Distro::new(&[(code, stdout)]), "/etc/x.conf").await;
        let why = why.unwrap_err();
        assert!(why.contains(says) && !why.contains(MARKER), "{code}: {why}");
    }
    // Nothing runs for a path that is not accepted.
    let none = Distro::new(&[]);
    assert!(read_wsl(&none, "/etc/../x").await.is_err());
    assert!(read_wsl(&none, "/proc/1/environ").await.is_err());
}

#[tokio::test]
async fn a_distros_link_is_followed_once() {
    let d = Distro::new(&[(4, b"/home/user/dotfiles/x.conf"), (0, b"")]);
    let real = wsl_file(&d, "/home/user/x.conf").await.unwrap();
    assert_eq!(real, "/home/user/dotfiles/x.conf");
    assert_eq!(
        d.1.lock().unwrap()[1],
        ["/home/user/dotfiles/x.conf", "check"]
    );
    let d = Distro::new(&[(4, b"/a/x"), (4, b"/b/x")]);
    assert!(wsl_file(&d, "/c/x").await.unwrap_err().contains("/b/x"));
    let d = Distro::new(&[(4, b"/proc/1/environ")]);
    assert!(
        wsl_file(&d, "/c/x").await.is_err(),
        "the real path is checked too"
    );
}

/// The real script with the real `/bin/sh`, on temporary files.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_script_reads_only_what_it_should() {
    use steward_discovery::exec::HostExec;

    let t = Temp::new();
    let e = HostExec::new("/".into());
    let odd = t.write("-n $(x) 'q'.conf", b"a\0b\n\n");
    assert_eq!(read_wsl(&e, &odd).await.unwrap(), b"a\0b\n\n");
    assert_eq!(wsl_file(&e, &odd).await.unwrap(), odd);
    let link = t.0.join("link.conf");
    std::os::unix::fs::symlink(&odd, &link).unwrap();
    let why = read_wsl(&e, &plain(&link)).await.unwrap_err();
    assert!(why.contains("register that path"), "{why}");
    assert_eq!(wsl_file(&e, &plain(&link)).await.unwrap(), odd);
    link_folder(&t.0, &t.0.join("folder"));
    let through = plain(&t.0.join("folder").join("-n $(x) 'q'.conf"));
    assert!(
        read_wsl(&e, &through)
            .await
            .unwrap_err()
            .contains("register that path")
    );

    let most = vec![b'a'; usize::try_from(MAX_BYTES).unwrap()];
    let path = t.write("most.conf", &most);
    assert_eq!(read_wsl(&e, &path).await.unwrap().len(), most.len());
    let path = t.write("more.conf", &[&most[..], b"a"].concat());
    assert!(
        read_wsl(&e, &path)
            .await
            .unwrap_err()
            .contains("larger than")
    );
    let pipe = plain(&t.0.join("pipe"));
    let made = std::process::Command::new("mkfifo").arg(&pipe).status();
    assert!(made.unwrap().success());
    for path in [&pipe, &plain(&t.0)] {
        let why = read_wsl(&e, path).await.unwrap_err();
        assert!(why.contains("not a regular file"), "{why}");
        assert!(read_host(path).unwrap_err().contains("not a regular file"));
    }
    let missing = plain(&t.0.join("missing"));
    assert!(
        read_wsl(&e, &missing)
            .await
            .unwrap_err()
            .contains("is not there")
    );
}
