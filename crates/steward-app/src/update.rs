//! steward's updater (ADR-028): whether a newer steward exists, which of its files replaces
//! this copy, and whether that file is the one steward's release signed. It goes online only
//! when the user asks (`steward update`, an online check), through steward-online's client,
//! and installs only after the user said yes, and only a file that passed [`verify`].

use std::ffi::{OsStr, OsString};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use minisign_verify::{Error, PublicKey, Signature};
use serde::Serialize;
use steward_core::text::clean;
use steward_online::fetch::Session;
use steward_online::steward::{self, Feed, plain_version};
use steward_online::{Source, Transport};

/// The public key of steward's release signing key, key id DE0E3064ACF26819: the second line of
/// minisign's `.pub` file. Made on 2026-12-18; an empty key would refuse every file.
pub const PUBLIC_KEY: &str = "RWQZaPKsZDAO3n2tMYcd7sHvdz8Ed78a1pO25WLPDeVpRK6xmtAgPTgr";
/// The running version.
pub const INSTALLED: &str = env!("CARGO_PKG_VERSION");
/// The target this steward was built for, as release files name it. Empty for a target steward
/// does not publish.
pub const TARGET: &str = if cfg!(all(
    target_os = "windows",
    target_env = "msvc",
    target_arch = "x86_64"
)) {
    WINDOWS
} else if cfg!(all(
    target_os = "linux",
    target_env = "gnu",
    target_arch = "x86_64"
)) {
    LINUX
} else if cfg!(all(
    target_os = "linux",
    target_env = "gnu",
    target_arch = "aarch64"
)) {
    LINUX_ARM
} else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
    MAC
} else {
    ""
};
const WINDOWS: &str = "x86_64-pc-windows-msvc";
const LINUX: &str = "x86_64-unknown-linux-gnu";
const LINUX_ARM: &str = "aarch64-unknown-linux-gnu";
const MAC: &str = "aarch64-apple-darwin";

pub const NO_KEY: &str = "no signing key is built into this steward";
pub const NOT_FROM_A_RELEASE: &str =
    "this steward was not installed from a release; updates are unavailable";
/// The file that names how a release package installs.
const MARKER: &str = "install-kind";
/// Where a release package puts its `install-kind` marker, from the folder of the running
/// executable: beside it (Windows installers, the archives), in `usr/lib/steward-gui` (the
/// `.deb` and the AppImage), in the bundle's `Resources` (macOS).
const MARKERS: [&str; 3] = [
    MARKER,
    "../lib/steward-gui/install-kind",
    "../Resources/install-kind",
];

/// How this copy was installed, from the marker its package carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Nsis,
    Msi,
    Deb,
    AppImage,
    App,
    Archive,
}

impl Kind {
    pub const ALL: [Self; 6] = [
        Self::Nsis,
        Self::Msi,
        Self::Deb,
        Self::AppImage,
        Self::App,
        Self::Archive,
    ];

    /// The word in the marker.
    pub fn id(self) -> &'static str {
        match self {
            Self::Nsis => "nsis",
            Self::Msi => "msi",
            Self::Deb => "deb",
            Self::AppImage => "appimage",
            Self::App => "app",
            Self::Archive => "archive",
        }
    }

    /// Name for people.
    pub fn title(self) -> &'static str {
        match self {
            Self::Nsis => "Windows setup",
            Self::Msi => "Windows Installer package",
            Self::Deb => "Debian package",
            Self::AppImage => "AppImage",
            Self::App => "macOS app",
            Self::Archive => "archive",
        }
    }
}

/// The kind of install the running executable `exe` belongs to. The first marker found
/// decides; none, or one with another word in it, means this copy cannot update itself.
pub fn install_kind(exe: &Path) -> Result<Kind, String> {
    let dir = exe.parent().ok_or(NOT_FROM_A_RELEASE)?;
    let marker = MARKERS
        .iter()
        .find_map(|m| std::fs::read_to_string(dir.join(m)).ok())
        .ok_or(NOT_FROM_A_RELEASE)?;
    let word = marker.trim();
    Kind::ALL
        .into_iter()
        .find(|k| k.id() == word)
        .ok_or_else(|| NOT_FROM_A_RELEASE.into())
}

/// The release file that replaces a copy of this kind.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum Asset {
    /// steward downloads and checks this file.
    Download { name: String },
    /// apt owns the installed package: steward only says where the file is and what to run.
    Notice {
        name: String,
        url: String,
        command: String,
    },
}

/// The file of release `version` for a copy of `kind` built for `target`, with the names the
/// release tool publishes. A kind that `target` has no package of has none.
pub fn asset(kind: Kind, target: &str, version: &str) -> Result<Asset, String> {
    let name = match (kind, target) {
        (Kind::Nsis, WINDOWS) => format!("steward_{version}_x64-setup.exe"),
        (Kind::Msi, WINDOWS) => format!("steward_{version}_x64_en-US.msi"),
        (Kind::AppImage, LINUX) => format!("steward_{version}_amd64.AppImage"),
        (Kind::App, MAC) => format!("steward_{version}_aarch64.app.tar.gz"),
        (Kind::Archive, WINDOWS) => format!("steward-{version}-{target}.zip"),
        (Kind::Archive, LINUX | LINUX_ARM | MAC) => format!("steward-{version}-{target}.tar.gz"),
        (Kind::Deb, LINUX) => {
            let name = format!("steward_{version}_amd64.deb");
            let url = steward::package_url(version, &name)
                .ok_or_else(|| format!("{version} is not a release version"))?;
            let command = format!("sudo apt install ./{name}");
            return Ok(Asset::Notice { name, url, command });
        }
        _ => {
            return Err(format!(
                "there is no {} release file for {}; updates are unavailable",
                kind.title(),
                if target.is_empty() {
                    "this system"
                } else {
                    target
                }
            ));
        }
    };
    Ok(Asset::Download { name })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Decision {
    Newer,
    UpToDate,
    NothingNewer,
}

/// Only a plain version strictly greater than the installed one is an update.
fn decide(installed: &str, offered: &str) -> Decision {
    match (plain_version(installed), plain_version(offered)) {
        (Some(i), Some(o)) if o > i => Decision::Newer,
        (Some(i), Some(o)) if o == i => Decision::UpToDate,
        _ => Decision::NothingNewer,
    }
}

/// What steward's feed says, compared with the installed version.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Latest {
    /// The latest release publishes no feed (HTTP 404): releases before the updater have none.
    NoInformation,
    UpToDate {
        version: String,
    },
    /// The feed names an older version: nothing is downloaded.
    NothingNewer {
        version: String,
    },
    Newer(Feed),
    Failed {
        why: String,
    },
}

/// Asks steward's feed through `session`, a session for [`Source::Steward`], and compares its
/// version with `installed`.
pub fn latest<T: Transport>(session: &mut Session<T>, installed: &str) -> Latest {
    let r = match session.fetch(steward::FEED, None, None, None) {
        Ok(r) => r,
        Err(why) => return Latest::Failed { why },
    };
    match r.status {
        200 => {}
        404 | 410 => return Latest::NoInformation,
        status => {
            return Latest::Failed {
                why: format!("HTTP {status}"),
            };
        }
    }
    let feed = match steward::feed(&r.body) {
        Ok(feed) => feed,
        Err(why) => return Latest::Failed { why },
    };
    match decide(installed, &feed.version) {
        Decision::Newer => Latest::Newer(feed),
        Decision::UpToDate => Latest::UpToDate {
            version: feed.version,
        },
        Decision::NothingNewer => Latest::NothingNewer {
            version: feed.version,
        },
    }
}

fn unsigned(asset: &str) -> String {
    format!("the release does not sign {asset}")
}

/// Whether `bytes` are the file `asset` as steward's release signed it: the feed's signature for
/// that name verifies with `public_key` over the complete bytes, and its trusted comment, which
/// the signature covers too, is exactly `file:<asset>`. So a signature for another file,
/// version or format, by another key, or in minisign's legacy form is refused.
pub fn verify(feed: &Feed, asset: &str, bytes: &[u8], public_key: &str) -> Result<(), String> {
    if public_key.is_empty() {
        return Err(NO_KEY.into());
    }
    let key = PublicKey::from_base64(public_key)
        .map_err(|e| format!("the signing key built into this steward is unreadable: {e}"))?;
    let text = feed.signatures.get(asset).ok_or_else(|| unsigned(asset))?;
    let signature =
        Signature::decode(text).map_err(|_| format!("the signature for {asset} is unreadable"))?;
    key.verify(bytes, &signature, false).map_err(|e| match e {
        Error::UnexpectedKeyId => format!("{asset} was signed by another key"),
        Error::UnexpectedAlgorithm => {
            format!("{asset} is signed in a form steward does not accept")
        }
        _ => format!("{asset} does not match its signature"),
    })?;
    let comment = signature.trusted_comment();
    if comment != format!("file:{asset}") {
        let mut shown = clean(comment);
        shown.truncate(shown.floor_char_boundary(200));
        return Err(format!("the signature is for {shown:?}, not for {asset}"));
    }
    Ok(())
}

/// Downloads `asset` of the release `feed` names and returns its bytes only once they passed
/// [`verify`]. Nothing is asked without a key or a signature for the file.
pub fn download<T: Transport>(
    transport: &T,
    feed: &Feed,
    asset: &str,
    public_key: &str,
) -> Result<Vec<u8>, String> {
    if public_key.is_empty() {
        return Err(NO_KEY.into());
    }
    if !feed.signatures.contains_key(asset) {
        return Err(unsigned(asset));
    }
    let url = steward::package_url(&feed.version, asset)
        .ok_or_else(|| format!("{asset} of {} has no address", feed.version))?;
    let r = Session::new(transport, Source::StewardPackage).fetch(&url, None, None, None)?;
    if r.status != 200 {
        return Err(format!("{asset}: HTTP {}", r.status));
    }
    verify(feed, asset, &r.body, public_key)?;
    Ok(r.body)
}

/// What `steward update` reports.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Report {
    pub installed: &'static str,
    pub kind: Option<Kind>,
    pub latest: Latest,
    /// The file that replaces this copy, when a newer release exists.
    pub asset: Option<Asset>,
    /// Why this copy cannot update itself.
    pub unavailable: Option<String>,
}

impl Report {
    /// The newer release and this copy's kind, when this copy can install it itself: a release
    /// file for it exists and nothing makes updates unavailable.
    pub fn installable(&self) -> Option<(&Feed, Kind)> {
        match (&self.latest, self.kind, &self.asset, &self.unavailable) {
            (Latest::Newer(feed), Some(kind), Some(Asset::Download { .. }), None) => {
                Some((feed, kind))
            }
            _ => None,
        }
    }
}

/// Reads the marker beside `exe` and asks steward's feed. `public_key` is [`PUBLIC_KEY`].
pub fn report<T: Transport>(transport: &T, exe: &Path, public_key: &str) -> Report {
    let latest = latest(&mut Session::new(transport, Source::Steward), INSTALLED);
    let (kind, mut unavailable) = match install_kind(exe) {
        Ok(kind) => (Some(kind), None),
        Err(why) => (None, Some(why)),
    };
    let mut file = None;
    if let (Latest::Newer(feed), Some(kind)) = (&latest, kind) {
        match asset(kind, TARGET, &feed.version) {
            Ok(a) => file = Some(a),
            Err(why) => unavailable = Some(why),
        }
    }
    // apt installs the `.deb`; steward checks no file for it.
    if unavailable.is_none() && kind != Some(Kind::Deb) && public_key.is_empty() {
        unavailable = Some(NO_KEY.into());
    }
    Report {
        installed: INSTALLED,
        kind,
        latest,
        asset: file,
        unavailable,
    }
}

/// What installing did.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Done {
    /// What happened and what comes next, for people.
    pub text: String,
    /// The caller should exit now: a setup runs on its own, or the new copy started.
    pub exit: bool,
}

/// A program, by its absolute path, and its arguments. Run without a shell.
pub type Argv = (PathBuf, Vec<OsString>);

/// The NSIS setup, passive (a progress bar, no questions; it closes a running window), with
/// `/NS`, so that it does not create a desktop shortcut the user removed, and with `/R`, which
/// starts the window again, only when the window asked.
pub fn setup_command(setup: &Path, window: bool) -> Argv {
    let mut args = vec![OsString::from("/P"), "/NS".into()];
    if window {
        args.push("/R".into());
    }
    (setup.to_path_buf(), args)
}

/// Windows Installer, passive and without a restart. It asks for administrator rights itself.
pub fn msi_command(system32: &Path, msi: &Path) -> Argv {
    let args = [
        "/i".into(),
        msi.into(),
        "/passive".into(),
        "/norestart".into(),
    ];
    (system32.join("msiexec.exe"), args.into())
}

/// The system's `tar` unpacking `archive` (a `.zip` or a `.tar.gz`) into `into`, the files
/// owned by whoever runs it, never by the owner the archive names.
pub fn tar_command(tar: &Path, archive: &Path, into: &Path) -> Argv {
    let args = [
        "--no-same-owner".into(),
        "-xf".into(),
        archive.into(),
        "-C".into(),
        into.into(),
    ];
    (tar.to_path_buf(), args.into())
}

/// What starts the new copy of `kind` after its files were replaced: the AppImage file, the app
/// bundle through `open`, or the archive's window in `path`, its folder.
pub fn relaunch_command(kind: Kind, target: &str, path: &Path) -> Argv {
    let open = |bundle: PathBuf| {
        let args = vec!["-n".into(), bundle.into_os_string()];
        (PathBuf::from("/usr/bin/open"), args)
    };
    match (kind, target) {
        (Kind::App, _) => open(path.to_path_buf()),
        (Kind::Archive, MAC) => open(path.join("steward.app")),
        (Kind::Archive, WINDOWS) => (path.join("steward-gui.exe"), Vec::new()),
        (Kind::Archive, _) => (path.join("steward-gui"), Vec::new()),
        _ => (path.to_path_buf(), Vec::new()),
    }
}

/// `%SystemRoot%\System32`, absolute so that `PATH` cannot redirect a program.
fn system32() -> PathBuf {
    std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"))
        .join("System32")
}

/// The system's `tar`: bsdtar in System32 on Windows, which also reads zip files.
fn tar() -> PathBuf {
    if cfg!(windows) {
        system32().join("tar.exe")
    } else if Path::new("/usr/bin/tar").is_file() {
        PathBuf::from("/usr/bin/tar")
    } else {
        PathBuf::from("/bin/tar")
    }
}

/// What the top folder of a release archive for `target` holds at least: the programs the release
/// tool (`xtask`'s `TARGETS`) puts in it, and its marker.
fn archive_files(target: &str) -> &'static [&'static str] {
    match target {
        WINDOWS => &["steward.exe", "steward-gui.exe", MARKER],
        LINUX => &["steward", "steward-gui", MARKER],
        LINUX_ARM => &["steward", MARKER],
        MAC => &[
            "steward",
            "steward.app/Contents/MacOS/steward-gui",
            "steward.app/Contents/Resources/install-kind",
            MARKER,
        ],
        _ => &[],
    }
}

/// The files the `steward.app` of a release must hold.
const APP_FILES: [&str; 2] = ["Contents/MacOS/steward", "Contents/MacOS/steward-gui"];

/// Fails unless each of `files` is a file in `dir`.
fn require(dir: &Path, files: &[&str]) -> Result<(), String> {
    match files.iter().find(|f| !dir.join(f).is_file()) {
        Some(f) => Err(format!("the release file has no {f}; nothing was replaced")),
        None => Ok(()),
    }
}

/// The AppImage to replace: `APPIMAGE`, which the AppImage's runtime sets, naming an existing
/// regular file by its absolute path. Every program started from an AppImage inherits its
/// `APPIMAGE`, so it counts only when the running executable `exe` lies under `APPDIR`, the
/// absolute folder the same runtime mounted the AppImage on.
pub fn appimage_file(
    appimage: Option<&Path>,
    appdir: Option<&Path>,
    exe: &Path,
) -> Result<PathBuf, String> {
    let path = appimage
        .filter(|p| p.is_absolute())
        .ok_or("APPIMAGE does not name this AppImage: run steward from its AppImage")?;
    let real = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    if !appdir.is_some_and(|d| d.is_absolute() && real(exe).starts_with(real(d))) {
        return Err(format!(
            "steward does not run from the mounted AppImage (APPDIR), so {} may belong to \
             another program and is not replaced: run steward from its own AppImage",
            path.display()
        ));
    }
    match path.symlink_metadata() {
        Ok(m) if m.is_file() => Ok(path.to_path_buf()),
        _ => Err(format!("{} is not an AppImage file", path.display())),
    }
}

/// The `.app` bundle the running executable sits in: `<bundle>/Contents/MacOS/<exe>`.
pub fn app_bundle(exe: &Path) -> Result<PathBuf, String> {
    let macos = exe
        .parent()
        .filter(|d| d.file_name() == Some(OsStr::new("MacOS")));
    let contents = macos
        .and_then(Path::parent)
        .filter(|d| d.file_name() == Some(OsStr::new("Contents")));
    contents
        .and_then(Path::parent)
        .filter(|b| b.extension() == Some(OsStr::new("app")))
        .map(Path::to_path_buf)
        .ok_or_else(|| format!("{} is not inside an app bundle", exe.display()))
}

/// The folder a release archive was unpacked into: the one holding its marker. That is the
/// executable's own folder, or, for the window of the macOS archive, which runs from
/// `steward.app/Contents/MacOS`, the folder holding `steward.app`.
pub fn archive_root(exe: &Path) -> Result<PathBuf, String> {
    let dir = exe.parent().ok_or(NOT_FROM_A_RELEASE)?;
    let root = if dir.ends_with("steward.app/Contents/MacOS") {
        dir.ancestors().nth(3)
    } else {
        Some(dir)
    };
    root.filter(|r| r.join(MARKER).is_file())
        .map(Path::to_path_buf)
        .ok_or_else(|| format!("no archive's {} beside {}", MARKER, exe.display()))
}

/// `<name>.old`: where the current file waits while it is replaced.
fn aside(name: &OsStr) -> OsString {
    let mut old = name.to_os_string();
    old.push(".old");
    old
}

/// Removes a file or a folder, if it is there.
fn remove(path: &Path) -> std::io::Result<()> {
    match path.symlink_metadata() {
        Ok(m) if m.is_dir() => std::fs::remove_dir_all(path),
        Ok(_) => std::fs::remove_file(path),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

/// Creates `dir`, mode 0700 on unix. A folder the user cannot write says so.
fn create_private(dir: &Path) -> Result<(), String> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir).map_err(|e| written(dir, &e))
}

fn written(path: &Path, e: &std::io::Error) -> String {
    let folder = path.parent().unwrap_or(path).display();
    match e.kind() {
        ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem => format!(
            "steward cannot write to {folder}, and it never asks for administrator rights; \
             install the new version yourself, or move steward to a folder you can write"
        ),
        _ => format!("{}: {e}", path.display()),
    }
}

/// Moves each entry of `new` named in `names` into `root`: a stale `<name>.old` is removed, the
/// current `<name>` becomes `<name>.old` (Windows allows that for a running program), and the
/// new one moves in. On any failure the steps done are undone in reverse.
pub fn swap(root: &Path, new: &Path, names: &[OsString]) -> Result<(), String> {
    swap_with(root, new, names, &mut |from, to| std::fs::rename(from, to))
}

/// [`swap`] with `mv` for every rename, so tests can make one fail.
fn swap_with(
    root: &Path,
    new: &Path,
    names: &[OsString],
    mv: &mut dyn FnMut(&Path, &Path) -> std::io::Result<()>,
) -> Result<(), String> {
    // (name, whether the current one was set aside, whether the new one moved in)
    let mut done: Vec<(&OsStr, bool, bool)> = Vec::new();
    let mut failed = None;
    for name in names {
        let (current, old) = (root.join(name), root.join(aside(name)));
        // On Windows a steward from before the last update that still runs keeps it.
        if let Err(e) = remove(&old) {
            failed = Some(format!(
                "{} is still in use ({e}): close every steward window and command, then try \
                 again",
                old.display()
            ));
            break;
        }
        let present = current.symlink_metadata().is_ok();
        if present && let Err(e) = mv(&current, &old) {
            failed = Some(written(&current, &e));
            break;
        }
        done.push((name, present, false));
        if let Err(e) = mv(&new.join(name), &current) {
            failed = Some(written(&current, &e));
            break;
        }
        if let Some(last) = done.last_mut() {
            last.2 = true;
        }
    }
    let Some(why) = failed else {
        return Ok(());
    };
    let mut stuck = Vec::new();
    for (name, present, moved) in done.into_iter().rev() {
        let current = root.join(name);
        let back = (!moved || mv(&current, &new.join(name)).is_ok())
            && (!present || mv(&root.join(aside(name)), &current).is_ok());
        if !back {
            stuck.push(current.display().to_string());
        }
    }
    Err(if stuck.is_empty() {
        format!("{why}; every file was put back")
    } else {
        format!(
            "{why}; could not put back {}: the old ones end in .old",
            stuck.join(", ")
        )
    })
}

/// Replaces the file `target` with `bytes`: written beside it as a new hidden file (whatever had
/// that name is removed first, so a link there is never followed) with its permissions, then
/// renamed over it.
pub fn replace_file(target: &Path, bytes: &[u8]) -> Result<(), String> {
    let (Some(dir), Some(name)) = (target.parent(), target.file_name()) else {
        return Err(format!("{} is not a file", target.display()));
    };
    let permissions = std::fs::metadata(target)
        .map_err(|e| format!("{}: {e}", target.display()))?
        .permissions();
    let mut hidden = OsString::from(".");
    hidden.push(name);
    hidden.push(".update");
    let new = dir.join(hidden);
    remove(&new).map_err(|e| written(&new, &e))?;
    let result = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&new)
        .and_then(|mut f| {
            f.write_all(bytes)?;
            f.set_permissions(permissions)
        })
        .and_then(|()| std::fs::rename(&new, target))
        .map_err(|e| written(&new, &e));
    if result.is_err() {
        let _ = std::fs::remove_file(&new);
    }
    result
}

/// Runs `argv` to its end, without a shell, a console window or standard input.
fn run(argv: &Argv) -> Result<(), String> {
    let (program, args) = argv;
    if !program.is_absolute() {
        return Err(format!("{} is not an absolute path", program.display()));
    }
    let mut command = Command::new(program);
    command.args(args).stdin(Stdio::null());
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut command, 0x0800_0000); // CREATE_NO_WINDOW
    let out = command
        .output()
        .map_err(|e| format!("could not run {}: {e}", program.display()))?;
    if out.status.success() {
        return Ok(());
    }
    let said = String::from_utf8_lossy(&out.stderr);
    let said = clean(said.lines().next().unwrap_or_default());
    Err(format!(
        "{} failed ({}): {said}",
        program.display(),
        out.status
    ))
}

/// Starts `argv` on its own, without a shell or standard streams, and does not wait for it.
fn start(argv: &Argv, dir: &Path) -> Result<(), String> {
    let (program, args) = argv;
    if !program.is_absolute() {
        return Err(format!("{} is not an absolute path", program.display()));
    }
    let mut command = Command::new(program);
    command
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut command, 0x0000_0208); // DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    command
        .spawn()
        .map(drop)
        .map_err(|e| format!("could not start {}: {e}", program.display()))
}

/// `updates` in steward's data directory: where release files are downloaded. Never beside a
/// `--db` file.
pub fn downloads() -> Option<PathBuf> {
    crate::data_dir().map(|d| d.join("updates"))
}

/// Saves the verified `bytes` of release file `name` as `<downloads>/<version>/<name>`, after
/// removing the version folders earlier updates left there (a setup that still runs keeps its
/// file).
fn save(downloads: &Path, version: &str, name: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    for entry in std::fs::read_dir(downloads).into_iter().flatten().flatten() {
        if entry.file_name().to_str().and_then(plain_version).is_some() {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
    let dir = downloads.join(version);
    create_private(&dir)?;
    let file = dir.join(name);
    std::fs::write(&file, bytes).map_err(|e| written(&file, &e))?;
    Ok(file)
}

/// Where the install step of a kind replaces steward, found before anything is downloaded.
enum Place {
    Setup,
    AppImage(PathBuf),
    Bundle(PathBuf),
    Root(PathBuf),
}

/// This copy of steward, as an update replaces it.
pub struct Installed<'a> {
    pub kind: Kind,
    /// The running executable.
    pub exe: &'a Path,
    /// The `APPIMAGE` variable: the AppImage this copy runs from.
    pub appimage: Option<&'a Path>,
    /// The `APPDIR` variable: where the AppImage's runtime mounted it.
    pub appdir: Option<&'a Path>,
    /// Where release files are downloaded: [`downloads`].
    pub downloads: &'a Path,
}

/// Installs the release `feed` names over `this` copy. `window` is true when the window asked:
/// the new copy then starts (the NSIS setup starts it itself). Nothing is written, unpacked or
/// run before [`download`] returned bytes that passed [`verify`] with `public_key`, which is
/// [`PUBLIC_KEY`].
pub fn install<T: Transport>(
    transport: &T,
    feed: &Feed,
    this: &Installed,
    window: bool,
    public_key: &str,
) -> Result<Done, String> {
    // ponytail: no lock against two updates at once (two windows, or the window and the CLI);
    // the later rename or setup wins, or fails. A lock file in `updates/` if that ever happens.
    let (kind, version) = (this.kind, &feed.version);
    let name = match asset(kind, TARGET, version)? {
        Asset::Download { name } => name,
        Asset::Notice { url, command, .. } => {
            return Err(format!(
                "apt manages this copy: download {url} and install it with `{command}`"
            ));
        }
    };
    let place = match kind {
        Kind::Nsis | Kind::Msi => Place::Setup,
        Kind::AppImage => Place::AppImage(appimage_file(this.appimage, this.appdir, this.exe)?),
        Kind::App => Place::Bundle(app_bundle(this.exe)?),
        Kind::Archive => Place::Root(archive_root(this.exe)?),
        Kind::Deb => return Err(format!("there is no {} to install", kind.title())),
    };
    let bytes = download(transport, feed, &name, public_key)?;
    let (replaced, relaunch, folder) = match place {
        Place::Setup => {
            let file = save(this.downloads, version, &name, &bytes)?;
            let dir = file.parent().unwrap_or(this.downloads);
            let text = if kind == Kind::Msi {
                start(&msi_command(&system32(), &file), dir)?;
                format!(
                    "Windows Installer installs steward {version} now and asks for administrator \
                     rights first. It does not start steward again: start it when it is done."
                )
            } else {
                start(&setup_command(&file, window), dir)?;
                let then = if window {
                    "starts the window again"
                } else {
                    "then run steward again"
                };
                format!(
                    "The setup of steward {version} runs now: it closes a running steward window \
                     and replaces steward; {then}."
                )
            };
            return Ok(Done { text, exit: true });
        }
        Place::AppImage(file) => {
            replace_file(&file, &bytes)?;
            let parent = file.parent().unwrap_or(&file).to_path_buf();
            (file.clone(), file, parent)
        }
        Place::Bundle(bundle) => {
            let parent = bundle.parent().unwrap_or(&bundle).to_path_buf();
            let file = save(this.downloads, version, &name, &bytes)?;
            let unpacked = unpack(&file, version, &parent)?;
            let new = unpacked.join("steward.app");
            let result = require(&new, &APP_FILES).and_then(|()| {
                let names = bundle.file_name().map(OsStr::to_os_string);
                let names: Vec<OsString> = names.into_iter().collect();
                if let Some(n) = names.first() {
                    std::fs::rename(&new, unpacked.join(n)).map_err(|e| written(&new, &e))?;
                }
                swap(&parent, &unpacked, &names)?;
                // Nothing runs from the old bundle any more that needs its files.
                for n in &names {
                    let _ = remove(&parent.join(aside(n)));
                }
                Ok(())
            });
            let _ = remove(&unpacked);
            result?;
            (bundle.clone(), bundle, parent)
        }
        Place::Root(root) => {
            let file = save(this.downloads, version, &name, &bytes)?;
            let unpacked = unpack(&file, version, &root)?;
            let top = unpacked.join(format!("steward-{version}-{TARGET}"));
            let result = require(&top, archive_files(TARGET)).and_then(|()| {
                let mut names: Vec<OsString> = std::fs::read_dir(&top)
                    .and_then(|d| d.map(|e| e.map(|e| e.file_name())).collect())
                    .map_err(|e: std::io::Error| format!("{}: {e}", top.display()))?;
                names.sort();
                swap(&root, &top, &names)
            });
            let _ = remove(&unpacked);
            result?;
            (root.clone(), root.clone(), root)
        }
    };
    let text = format!(
        "Replaced steward in {} with steward {version}.",
        replaced.display()
    );
    if !window {
        return Ok(Done {
            text: format!("{text} Run steward again to use it."),
            exit: false,
        });
    }
    match start(&relaunch_command(kind, TARGET, &relaunch), &folder) {
        Ok(()) => Ok(Done { text, exit: true }),
        Err(why) => Ok(Done {
            text: format!("{text} The new window did not start ({why}): start it yourself."),
            exit: false,
        }),
    }
}

/// Unpacks the release file `file` with the system's `tar` into a new hidden folder in
/// `beside`, which it returns.
fn unpack(file: &Path, version: &str, beside: &Path) -> Result<PathBuf, String> {
    let into = beside.join(format!(".steward-update-{version}"));
    remove(&into).map_err(|e| written(&into, &e))?;
    create_private(&into)?;
    let unpacked = run(&tar_command(&tar(), file, &into));
    if unpacked.is_err() {
        let _ = remove(&into);
    }
    unpacked.map(|()| into)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)] // Tests may panic on unexpected values.

    use std::sync::Mutex;
    use std::time::Duration;

    use steward_online::{Request, Response, TransportError};

    use super::*;

    const PACKAGE: &[u8] = include_bytes!("../tests/fixtures/update/package.bin");
    const ASSET: &str = "steward_0.2.0_x64-setup.exe";
    const GOOD: &str = include_str!("../tests/fixtures/update/good.minisig");

    /// A truncated or mispasted key would refuse every release; the verify job alone would find it.
    #[test]
    fn the_built_in_key_is_a_minisign_public_key() {
        assert!(PublicKey::from_base64(PUBLIC_KEY).is_ok());
    }

    fn key() -> &'static str {
        include_str!("../tests/fixtures/update/test.pub")
            .lines()
            .nth(1)
            .unwrap()
    }

    type Answer = fn(&Request) -> Result<Response, TransportError>;
    /// An install kind, a target and the file it updates from, if any.
    type Case<'a> = (Kind, &'a str, Option<Result<Asset, String>>);

    /// Answers every request with `answer` and keeps what was asked. No time passes.
    struct Net {
        sent: Mutex<Vec<Request>>,
        answer: Answer,
    }

    impl Net {
        fn new(answer: Answer) -> Self {
            Self {
                sent: Mutex::default(),
                answer,
            }
        }

        fn sent(&self) -> Vec<(Source, String)> {
            let sent = self.sent.lock().unwrap();
            sent.iter().map(|r| (r.source, r.url.clone())).collect()
        }
    }

    impl Transport for Net {
        fn send(&self, r: &Request) -> Result<Response, TransportError> {
            self.sent.lock().unwrap().push(r.clone());
            (self.answer)(r)
        }
        fn wait(&self, _: Duration) {}
    }

    fn ok(body: &[u8]) -> Result<Response, TransportError> {
        Ok(Response {
            status: 200,
            body: body.to_vec(),
            ..Response::default()
        })
    }

    fn status(status: u16) -> Result<Response, TransportError> {
        Ok(Response {
            status,
            ..Response::default()
        })
    }

    fn feed(version: &str, signatures: &[(&str, &str)]) -> Feed {
        Feed {
            version: version.into(),
            published_ms: None,
            notes: String::new(),
            signatures: signatures
                .iter()
                .map(|(a, s)| (a.to_string(), s.to_string()))
                .collect(),
        }
    }

    fn feed_json(version: &str) -> Vec<u8> {
        serde_json::json!({
            "version": version,
            "pub_date": "2026-12-20T10:00:00Z",
            "notes": "Faster scans.",
            "signatures": { ASSET: GOOD },
        })
        .to_string()
        .into_bytes()
    }

    #[test]
    fn only_a_plain_greater_version_is_an_update() {
        use Decision::*;
        for (installed, offered, want) in [
            ("0.1.1", "0.2.0", Newer),
            ("0.1.1", "0.1.2", Newer),
            ("0.9.9", "1.0.0", Newer),
            ("0.1.9", "0.1.10", Newer),
            ("0.1.1", "0.1.1", UpToDate),
            ("0.2.0", "0.1.1", NothingNewer),
            ("0.1.10", "0.1.9", NothingNewer),
            ("0.1.1", "0.2.0-rc.1", NothingNewer),
            ("0.1.1", "v0.2.0", NothingNewer),
            ("0.1.1", "0.2", NothingNewer),
            ("0.1.1", "00.2.0", NothingNewer),
            ("0.1.1", "", NothingNewer),
        ] {
            assert_eq!(decide(installed, offered), want, "{installed} {offered}");
        }
    }

    #[test]
    fn the_feed_decides_and_a_missing_feed_is_no_information() {
        let answers: [(Answer, &str); 6] = [
            (|_| ok(&feed_json("0.2.0")), "newer"),
            (|_| ok(&feed_json("0.1.1")), "up_to_date"),
            (|_| ok(&feed_json("0.1.0")), "nothing_newer"),
            (|_| status(404), "no_information"),
            (|_| ok(&feed_json("0.2.0-rc.1")), "failed"),
            (
                |_| Err(TransportError::Network("dns error".into())),
                "failed",
            ),
        ];
        for (answer, want) in answers {
            let net = Net::new(answer);
            let latest = latest(&mut Session::new(&net, Source::Steward), "0.1.1");
            let got = serde_json::to_value(&latest).unwrap();
            assert_eq!(got["status"], want, "{got}");
            assert_eq!(net.sent()[0], (Source::Steward, steward::FEED.to_string()));
            if want == "newer" {
                assert_eq!(got["version"], "0.2.0");
                assert_eq!(got["notes"], "Faster scans.");
                assert!(got.get("signatures").is_none(), "{got}");
            }
        }
    }

    #[test]
    fn the_marker_beside_the_executable_names_the_install_kind() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let exe = bin.join("steward");
        let write = |path: &str, text: &str| {
            let path = bin.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };

        assert_eq!(install_kind(&exe).unwrap_err(), NOT_FROM_A_RELEASE);
        write("../Resources/install-kind", "app\n");
        assert_eq!(install_kind(&exe), Ok(Kind::App));
        write("../lib/steward-gui/install-kind", "appimage\r\n");
        assert_eq!(
            install_kind(&exe),
            Ok(Kind::AppImage),
            "the second place wins"
        );
        write("install-kind", "nsis");
        assert_eq!(install_kind(&exe), Ok(Kind::Nsis), "the first place wins");
        for word in ["msi", "deb", "archive"] {
            write("install-kind", word);
            assert_eq!(install_kind(&exe).map(Kind::id), Ok(word));
        }
        // The first marker found decides, even when it says nothing known.
        for unknown in ["", "NSIS", "nsis archive", "portable", "../nsis"] {
            write("install-kind", unknown);
            assert_eq!(
                install_kind(&exe).unwrap_err(),
                NOT_FROM_A_RELEASE,
                "{unknown}"
            );
        }
    }

    #[test]
    fn each_install_kind_updates_from_its_own_release_file() {
        let download = |name: &str| Ok(Asset::Download { name: name.into() });
        let cases = [
            (Kind::Nsis, WINDOWS, Some(download("steward_0.2.0_x64-setup.exe"))),
            (Kind::Msi, WINDOWS, Some(download("steward_0.2.0_x64_en-US.msi"))),
            (Kind::Archive, WINDOWS, Some(download("steward-0.2.0-x86_64-pc-windows-msvc.zip"))),
            (Kind::AppImage, LINUX, Some(download("steward_0.2.0_amd64.AppImage"))),
            (Kind::Archive, LINUX, Some(download("steward-0.2.0-x86_64-unknown-linux-gnu.tar.gz"))),
            (
                Kind::Deb,
                LINUX,
                Some(Ok(Asset::Notice {
                    name: "steward_0.2.0_amd64.deb".into(),
                    url: "https://github.com/gabaeba/steward/releases/download/v0.2.0/steward_0.2.0_amd64.deb".into(),
                    command: "sudo apt install ./steward_0.2.0_amd64.deb".into(),
                })),
            ),
            (Kind::Archive, LINUX_ARM, Some(download("steward-0.2.0-aarch64-unknown-linux-gnu.tar.gz"))),
            (Kind::App, MAC, Some(download("steward_0.2.0_aarch64.app.tar.gz"))),
            (Kind::Archive, MAC, Some(download("steward-0.2.0-aarch64-apple-darwin.tar.gz"))),
        ];
        let mut all: Vec<Case> = cases.into();
        for target in [
            WINDOWS,
            LINUX,
            LINUX_ARM,
            MAC,
            "",
            "riscv64gc-unknown-linux-gnu",
        ] {
            for kind in Kind::ALL {
                if !all.iter().any(|(k, t, _)| *k == kind && *t == target) {
                    all.push((kind, target, None));
                }
            }
        }
        assert_eq!(all.len(), 36);
        for (kind, target, want) in all {
            let got = asset(kind, target, "0.2.0");
            match want {
                Some(want) => assert_eq!(got, want, "{kind:?} on {target}"),
                None => {
                    let e = got.unwrap_err();
                    assert!(
                        e.ends_with("updates are unavailable"),
                        "{kind:?} on {target}: {e}"
                    );
                }
            }
        }
        // The names are the ones the release tool publishes.
        assert_eq!(WINDOWS, "x86_64-pc-windows-msvc");
        assert_eq!(MAC, "aarch64-apple-darwin");
    }

    #[test]
    fn only_the_signed_file_with_its_own_name_passes() {
        let signed = feed("0.2.0", &[(ASSET, GOOD)]);
        assert_eq!(verify(&signed, ASSET, PACKAGE, key()), Ok(()));

        let refused = |f: &Feed, bytes: &[u8], key: &str| verify(f, ASSET, bytes, key).unwrap_err();
        let one = |sig: &str| feed("0.2.0", &[(ASSET, sig)]);
        let fixture = |name: &str| {
            let path = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures/update")
                .join(name);
            std::fs::read_to_string(path).unwrap()
        };

        assert_eq!(refused(&signed, PACKAGE, ""), NO_KEY);
        assert_eq!(
            refused(
                &feed("0.2.0", &[("steward_0.2.0_x64_en-US.msi", GOOD)]),
                PACKAGE,
                key()
            ),
            format!("the release does not sign {ASSET}")
        );
        let mut changed = PACKAGE.to_vec();
        changed[0] ^= 1;
        assert_eq!(
            refused(&signed, &changed, key()),
            format!("{ASSET} does not match its signature")
        );
        assert_eq!(
            refused(&signed, &PACKAGE[..PACKAGE.len() - 1], key()),
            format!("{ASSET} does not match its signature")
        );
        // The trusted comment is signed too: changing it breaks the signature.
        let renamed = GOOD.replace(
            "trusted comment: file:steward_0.2.0_x64-setup.exe",
            "trusted comment: file:steward_0.2.0_x64-setup.exe\tnew",
        );
        assert_eq!(
            refused(&one(&renamed), PACKAGE, key()),
            format!("{ASSET} does not match its signature")
        );
        assert_eq!(
            refused(&one(&fixture("other-key.minisig")), PACKAGE, key()),
            format!("{ASSET} was signed by another key")
        );
        for (other, comment) in [
            ("other-format.minisig", "file:steward_0.2.0_x64_en-US.msi"),
            ("other-version.minisig", "file:steward_0.1.9_x64-setup.exe"),
        ] {
            assert_eq!(
                refused(&one(&fixture(other)), PACKAGE, key()),
                format!("the signature is for {comment:?}, not for {ASSET}")
            );
        }
        let e = refused(&one(&fixture("default-comment.minisig")), PACKAGE, key());
        assert!(e.starts_with("the signature is for \"timestamp:"), "{e}");
        // A legacy signature is good, but not in the form steward accepts.
        let legacy = fixture("legacy.minisig");
        let pk = PublicKey::from_base64(key()).unwrap();
        assert!(
            pk.verify(PACKAGE, &Signature::decode(&legacy).unwrap(), true)
                .is_ok()
        );
        assert_eq!(
            refused(&one(&legacy), PACKAGE, key()),
            format!("{ASSET} is signed in a form steward does not accept")
        );
        assert_eq!(
            refused(&one("untrusted comment: x\nnot base64"), PACKAGE, key()),
            format!("the signature for {ASSET} is unreadable")
        );
        assert!(refused(&signed, PACKAGE, "RWQ").contains("unreadable"));
    }

    #[test]
    fn a_download_is_returned_only_after_its_signature_passed() {
        let net = Net::new(|_| ok(PACKAGE));
        let signed = feed("0.2.0", &[(ASSET, GOOD)]);
        assert_eq!(download(&net, &signed, ASSET, key()).unwrap(), PACKAGE);
        assert_eq!(
            net.sent(),
            [(
                Source::StewardPackage,
                "https://github.com/gabaeba/steward/releases/download/v0.2.0/steward_0.2.0_x64-setup.exe".to_string()
            )]
        );

        let changed = Net::new(|_| ok(b"steward test packagf\n"));
        assert!(download(&changed, &signed, ASSET, key()).is_err());
        let missing = Net::new(|_| status(404));
        assert!(download(&missing, &signed, ASSET, key()).is_err());

        // Without a key, a signature or an address nothing is asked.
        let net = Net::new(|_| ok(PACKAGE));
        assert_eq!(download(&net, &signed, ASSET, "").unwrap_err(), NO_KEY);
        let other = "steward_0.2.0_amd64.AppImage";
        assert!(download(&net, &signed, other, key()).is_err());
        let odd = feed("0.2.0", &[("../x", GOOD)]);
        assert!(download(&net, &odd, "../x", key()).is_err());
        assert!(net.sent().is_empty());
    }

    #[test]
    fn the_report_names_the_file_or_why_there_is_none() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("steward.exe");
        let newer = Net::new(|_| ok(&feed_json("99.0.0")));
        let r = report(&newer, &exe, key());
        assert_eq!((&r.kind, &r.asset), (&None, &None));
        assert_eq!(r.unavailable.as_deref(), Some(NOT_FROM_A_RELEASE));
        assert!(matches!(r.latest, Latest::Newer(ref f) if f.version == "99.0.0"));
        assert!(r.installable().is_none());

        std::fs::write(dir.path().join("install-kind"), "archive").unwrap();
        let want = asset(Kind::Archive, TARGET, "99.0.0");
        let r = report(&newer, &exe, key());
        assert_eq!(
            (r.kind, &r.asset),
            (Some(Kind::Archive), &want.clone().ok())
        );
        assert_eq!(r.unavailable, want.clone().err());
        let installs = r.installable().map(|(f, k)| (f.version.clone(), k));
        let expected = want.is_ok().then(|| ("99.0.0".to_string(), Kind::Archive));
        assert_eq!(installs, expected);
        let r = report(&newer, &exe, "");
        assert_eq!(r.unavailable, Some(want.err().unwrap_or(NO_KEY.into())));
        assert!(r.installable().is_none(), "no key, no install");
        let same = report(&Net::new(|_| ok(&feed_json(INSTALLED))), &exe, key());
        assert!(same.installable().is_none(), "up to date");

        // apt installs a `.deb`, so it needs no key; an AppImage marker on Windows is no AppImage.
        let kind = |word: &str| std::fs::write(dir.path().join("install-kind"), word).unwrap();
        kind("deb");
        let deb = report(&newer, &exe, "");
        kind("appimage");
        let appimage = report(&newer, &exe, key());
        assert!(deb.installable().is_none());
        // The `.deb` notice is never something to install, whatever else the report says.
        let notice = Report {
            asset: asset(Kind::Deb, LINUX, "99.0.0").ok(),
            kind: Some(Kind::Deb),
            unavailable: None,
            ..report(&newer, &exe, key())
        };
        assert!(matches!(notice.asset, Some(Asset::Notice { .. })));
        assert!(notice.installable().is_none());
        assert_eq!(appimage.installable().is_some(), TARGET == LINUX);
        if TARGET == LINUX {
            assert!(matches!(deb.asset, Some(Asset::Notice { .. })));
            assert_eq!(deb.unavailable, None);
        }
        if TARGET == WINDOWS {
            assert_eq!(deb.asset, None);
            let e = appimage.unavailable.unwrap();
            assert!(e.starts_with("there is no AppImage release file"), "{e}");
        }

        let none = Net::new(|_| status(404));
        let r = report(&none, &exe, key());
        assert_eq!((r.latest, r.asset), (Latest::NoInformation, None));
    }

    fn args(argv: &Argv) -> Vec<String> {
        argv.1
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn each_program_is_run_by_its_absolute_path_with_fixed_arguments() {
        let dir = tempfile::tempdir().unwrap();
        let file = |name: &str| dir.path().join(name);

        // Only the window asks the setup to start it again.
        let cli = setup_command(&file("steward_0.2.0_x64-setup.exe"), false);
        assert_eq!(cli.0, file("steward_0.2.0_x64-setup.exe"));
        // `/NS`: a passive setup would otherwise put back a desktop shortcut the user removed.
        assert_eq!(args(&cli), ["/P", "/NS"]);
        let window = setup_command(&file("steward_0.2.0_x64-setup.exe"), true);
        assert_eq!(args(&window), ["/P", "/NS", "/R"]);

        let msi = file("steward_0.2.0_x64_en-US.msi");
        if cfg!(windows) {
            assert!(system32().is_absolute(), "{}", system32().display());
        }
        let (program, a) = msi_command(&file("System32"), &msi);
        assert_eq!(program, file("System32").join("msiexec.exe"));
        assert_eq!(
            a,
            [
                OsString::from("/i"),
                msi.into(),
                "/passive".into(),
                "/norestart".into()
            ]
        );

        let archive = file("steward-0.2.0-x86_64-pc-windows-msvc.zip");
        let (tar_program, a) = tar_command(&tar(), &archive, &file("into"));
        assert!(tar_program.is_absolute(), "{}", tar_program.display());
        if cfg!(windows) {
            assert!(tar_program.ends_with("System32/tar.exe"));
        } else {
            assert!(
                tar_program == Path::new("/usr/bin/tar") || tar_program == Path::new("/bin/tar")
            );
        }
        // Unpacking as root must not hand the files to the owner the archive names.
        assert_eq!(
            a,
            [
                OsString::from("--no-same-owner"),
                "-xf".into(),
                archive.into(),
                "-C".into(),
                file("into").into()
            ]
        );

        let open = |path: PathBuf| {
            (
                PathBuf::from("/usr/bin/open"),
                vec!["-n".into(), path.into()],
            )
        };
        let root = file("steward");
        for (kind, target, path, want) in [
            (
                Kind::AppImage,
                LINUX,
                file("steward.AppImage"),
                (file("steward.AppImage"), Vec::new()),
            ),
            (
                Kind::App,
                MAC,
                file("steward.app"),
                open(file("steward.app")),
            ),
            (
                Kind::Archive,
                MAC,
                root.clone(),
                open(root.join("steward.app")),
            ),
            (
                Kind::Archive,
                WINDOWS,
                root.clone(),
                (root.join("steward-gui.exe"), Vec::new()),
            ),
            (
                Kind::Archive,
                LINUX,
                root.clone(),
                (root.join("steward-gui"), Vec::new()),
            ),
        ] {
            let got = relaunch_command(kind, target, &path);
            // `/usr/bin/open` has no drive, so Windows calls it relative; macOS does not.
            assert!(got.0.has_root(), "{kind:?}");
            assert_eq!(got, want, "{kind:?} on {target}");
        }

        // A program found through PATH is never run.
        // Names that no system has, so a broken guard fails to start rather than runs anything.
        for relative in [
            PathBuf::from("steward-test-no-such-program.exe"),
            PathBuf::from("bin/steward-test-no-such-program"),
        ] {
            let argv = (relative, Vec::new());
            assert!(run(&argv).unwrap_err().contains("not an absolute path"));
            assert!(
                start(&argv, dir.path())
                    .unwrap_err()
                    .contains("not an absolute path")
            );
        }
    }

    /// `files` as (name, content) in `dir`; a name ending in `/` is a folder with one file.
    fn fill(dir: &Path, files: &[(&str, &str)]) {
        for (name, text) in files {
            let path = dir.join(name.trim_end_matches('/'));
            if name.ends_with('/') {
                std::fs::create_dir_all(&path).unwrap();
                std::fs::write(path.join("inside"), text).unwrap();
            } else {
                std::fs::write(path, text).unwrap();
            }
        }
    }

    /// Every entry of `dir` with its content (a folder's is that of its file `inside`).
    fn contents(dir: &Path) -> Vec<(String, String)> {
        let mut all: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| {
                let e = e.unwrap();
                let path = e.path();
                let text = if path.is_dir() {
                    std::fs::read_to_string(path.join("inside")).unwrap()
                } else {
                    std::fs::read_to_string(&path).unwrap()
                };
                (e.file_name().to_string_lossy().into_owned(), text)
            })
            .collect();
        all.sort();
        all
    }

    #[test]
    fn the_swap_replaces_each_entry_and_undoes_everything_on_a_failure() {
        let old = [
            ("steward.exe", "old cli"),
            ("steward.exe.old", "stale"),
            ("steward.app/", "old app"),
            ("notes.txt", "the user's"),
        ];
        let new = [
            ("steward.exe", "new cli"),
            ("steward.app/", "new app"),
            ("install-kind", "archive\n"),
        ];
        let setup = || {
            let dir = tempfile::tempdir().unwrap();
            let (root, top) = (dir.path().join("root"), dir.path().join("top"));
            std::fs::create_dir_all(&root).unwrap();
            std::fs::create_dir_all(&top).unwrap();
            fill(&root, &old);
            fill(&top, &new);
            let mut names: Vec<OsString> = new
                .iter()
                .map(|(n, _)| n.trim_end_matches('/').into())
                .collect();
            names.sort();
            (dir, root, top, names)
        };

        let (_dir, root, top, names) = setup();
        swap(&root, &top, &names).unwrap();
        let s = |a: &str, b: &str| (a.to_string(), b.to_string());
        assert_eq!(
            contents(&root),
            [
                s("install-kind", "archive\n"),
                s("notes.txt", "the user's"),
                s("steward.app", "new app"),
                s("steward.app.old", "old app"),
                s("steward.exe", "new cli"),
                s("steward.exe.old", "old cli"),
            ]
        );
        assert!(contents(&top).is_empty());
        // The next update removes what the last one set aside.
        fill(&top, &[("steward.exe", "newest cli")]);
        swap(&root, &top, &["steward.exe".into()]).unwrap();
        assert!(contents(&root).contains(&s("steward.exe.old", "new cli")));

        // On Windows a steward from before the last update that still runs keeps its `.old`:
        // a running program cannot be deleted, as a file opened without sharing cannot.
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            fill(&top, &[("steward.exe", "next cli")]);
            let before = contents(&root);
            let running = std::fs::OpenOptions::new()
                .read(true)
                .share_mode(0)
                .open(root.join("steward.exe.old"))
                .unwrap();
            let e = swap(&root, &top, &["steward.exe".into()]).unwrap_err();
            drop(running);
            assert!(
                e.contains("steward.exe.old is still in use")
                    && e.contains("close every steward window and command, then try again"),
                "{e}"
            );
            assert!(!e.contains("cannot write"), "{e}");
            assert_eq!(contents(&root), before);
        }

        // Five renames: every one of them failing leaves both folders as they were, but for
        // the stale copy, which is gone once its entry was reached (before rename 4).
        for fail in 1..=5 {
            let (_dir, root, top, names) = setup();
            let mut calls = 0;
            let e = swap_with(&root, &top, &names, &mut |from, to| {
                calls += 1;
                if calls == fail {
                    return Err(std::io::Error::other("injected"));
                }
                std::fs::rename(from, to)
            })
            .unwrap_err();
            assert!(e.ends_with("every file was put back"), "{fail}: {e}");
            let mut want: Vec<_> = old
                .iter()
                .filter(|(n, _)| *n != "steward.exe.old" || fail < 4)
                .map(|(n, t)| s(n.trim_end_matches('/'), t))
                .collect();
            want.sort();
            assert_eq!(contents(&root), want, "rename {fail} failed");
            let mut back: Vec<_> = new
                .iter()
                .map(|(n, t)| s(n.trim_end_matches('/'), t))
                .collect();
            back.sort();
            assert_eq!(contents(&top), back, "rename {fail} failed");
        }
    }

    #[test]
    fn only_its_own_appimage_is_replaced_in_place_with_its_permissions() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("steward_0.1.1_amd64.AppImage");
        std::fs::write(&file, "old").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o750)).unwrap();
        }
        // The runtime mounts the AppImage on APPDIR, and steward runs from inside it.
        let mnt = tempfile::tempdir().unwrap();
        let program = |path: &str| {
            let path = mnt.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "").unwrap();
            path
        };
        let (mount, exe) = (
            mnt.path().join(".mount_steward"),
            program(".mount_steward/usr/bin/steward"),
        );
        assert_eq!(
            appimage_file(Some(&file), Some(&mount), &exe),
            Ok(file.clone())
        );

        // Started from a terminal another AppImage opened, an extracted steward inherits that
        // one's APPIMAGE and APPDIR, or the APPIMAGE alone.
        let other = dir.path().join("Other.AppImage");
        std::fs::write(&other, "another program").unwrap();
        program(".mount_other/AppRun");
        program(".mount_stew/AppRun");
        let extracted = program("squashfs-root/usr/bin/steward");
        for (appdir, exe) in [
            (Some(mnt.path().join(".mount_other")), &extracted),
            (None, &extracted),
            (None, &exe),
            (Some(PathBuf::from(".mount_steward")), &exe),
            // A folder whose name only starts the same does not hold it.
            (Some(mnt.path().join(".mount_stew")), &exe),
        ] {
            let e = appimage_file(Some(&other), appdir.as_deref(), exe).unwrap_err();
            assert!(
                e.contains("run steward from its own AppImage"),
                "{appdir:?}: {e}"
            );
        }
        assert_eq!(std::fs::read(&other).unwrap(), b"another program");

        // A file left where the new one is written is replaced; a link there is not followed.
        let temporary = dir.path().join(".steward_0.1.1_amd64.AppImage.update");
        std::fs::write(&temporary, "left by an update that failed").unwrap();
        #[cfg(unix)]
        {
            std::fs::remove_file(&temporary).unwrap();
            std::os::unix::fs::symlink(&other, &temporary).unwrap();
        }
        replace_file(&file, b"new").unwrap();
        assert_eq!(std::fs::read(&other).unwrap(), b"another program");
        assert!(file.symlink_metadata().unwrap().is_file());
        assert_eq!(std::fs::read(&file).unwrap(), b"new");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&file).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o750);
        }
        let names: Vec<_> = std::fs::read_dir(dir.path()).unwrap().collect();
        assert_eq!(names.len(), 2, "no temporary file is left");

        for wrong in [
            None,
            Some(PathBuf::from("steward.AppImage")),
            // Relative to the working folder, where a file of that name exists.
            Some(PathBuf::from("Cargo.toml")),
            Some(dir.path().to_path_buf()),
            Some(dir.path().join("missing.AppImage")),
        ] {
            let found = appimage_file(wrong.as_deref(), Some(&mount), &exe);
            assert!(found.is_err(), "{wrong:?}");
        }
    }

    #[test]
    fn the_install_folders_are_found_from_the_running_executable() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("steward-0.1.1-aarch64-apple-darwin");
        let macos = root.join("steward.app/Contents/MacOS");
        std::fs::create_dir_all(&macos).unwrap();
        assert!(archive_root(&root.join("steward")).is_err(), "no marker");
        std::fs::write(root.join("install-kind"), "archive\n").unwrap();
        assert_eq!(archive_root(&root.join("steward")), Ok(root.clone()));
        assert_eq!(archive_root(&macos.join("steward-gui")), Ok(root.clone()));
        assert!(archive_root(&dir.path().join("other/MacOS/steward-gui")).is_err());

        let bundle = root.join("steward.app");
        assert_eq!(app_bundle(&macos.join("steward-gui")), Ok(bundle));
        for wrong in ["steward", "steward.app/steward", "x/Contents/MacOS/steward"] {
            assert!(app_bundle(&dir.path().join(wrong)).is_err(), "{wrong}");
        }

        // Each published archive holds its programs and its marker.
        for target in [WINDOWS, LINUX, LINUX_ARM, MAC] {
            let files = archive_files(target);
            assert!(files.contains(&"install-kind"), "{target}");
            assert!(files.iter().any(|f| f.starts_with("steward")), "{target}");
            let top = dir.path().join(target);
            for f in files {
                std::fs::create_dir_all(top.join(f).parent().unwrap()).unwrap();
                std::fs::write(top.join(f), "x").unwrap();
            }
            assert_eq!(require(&top, files), Ok(()));
            std::fs::remove_file(top.join(files[0])).unwrap();
            assert!(require(&top, files).unwrap_err().contains(files[0]));
        }
        assert!(archive_files("").is_empty());
    }

    #[test]
    fn nothing_is_installed_without_a_verified_file() {
        let dir = tempfile::tempdir().unwrap();
        let (root, downloads) = (dir.path().join("root"), dir.path().join("updates"));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("install-kind"), "archive\n").unwrap();
        let exe = root.join("steward.exe");
        let this = |kind| Installed {
            kind,
            exe: &exe,
            appimage: None,
            appdir: None,
            downloads: &downloads,
        };

        // Without a key nothing is even asked.
        let signed = feed("0.2.0", &[(ASSET, GOOD)]);
        let net = Net::new(|_| ok(PACKAGE));
        for kind in Kind::ALL {
            let e = install(&net, &signed, &this(kind), false, "").unwrap_err();
            assert!(!e.is_empty());
        }
        assert!(net.sent().is_empty());

        // A file that fails its check is never written or unpacked.
        if let Ok(Asset::Download { name }) = asset(Kind::Archive, TARGET, "0.2.0") {
            let signed = feed("0.2.0", &[(&name, GOOD)]);
            let changed = Net::new(|_| ok(b"steward test packagf\n"));
            let e = install(&changed, &signed, &this(Kind::Archive), true, key()).unwrap_err();
            assert_eq!(e, format!("{name} does not match its signature"));
            assert_eq!(changed.sent().len(), 1);
        }
        assert_eq!(
            contents(&root),
            [("install-kind".to_string(), "archive\n".to_string())]
        );
        assert!(!downloads.exists());
    }

    #[test]
    fn a_download_is_saved_in_its_version_folder_after_older_ones_are_removed() {
        let dir = tempfile::tempdir().unwrap();
        let downloads = dir.path().join("updates");
        std::fs::create_dir_all(&downloads).unwrap();
        fill(&downloads, &[("0.1.0/", "older"), ("other/", "kept")]);
        let file = save(&downloads, "0.2.0", "steward.zip", b"verified").unwrap();
        assert_eq!(file, downloads.join("0.2.0").join("steward.zip"));
        assert_eq!(std::fs::read(&file).unwrap(), b"verified");
        let s = |a: &str, b: &str| (a.to_string(), b.to_string());
        let mut left: Vec<String> = std::fs::read_dir(&downloads)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        left.sort();
        assert_eq!(left, ["0.2.0", "other"]);
        assert_eq!(
            contents(&downloads.join("0.2.0")),
            [s("steward.zip", "verified")]
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(downloads.join("0.2.0"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o700);
        }
    }
}
