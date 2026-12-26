//! Reads a registered repository, offline and read-only (ADR-031). A listing gives names, kinds
//! and sizes, [`select`] alone decides which of them are opened, and each is checked again right
//! before it is read. steward runs nothing of the repository and no package manager.

use std::collections::{BTreeMap, HashSet, VecDeque};
use std::io::Read;
use std::path::{Path, PathBuf};

use steward_core::repo::{
    Demand, LeftOut, Manager, Needed, Origin, Package, Project, Reading, Use,
};
use steward_core::text::clean;
use steward_core::version::compare;

use crate::exec::{CommandOutput, Exec, OUTPUT_LIMIT, sh};
use crate::windows::strip_verbatim;

mod actions;
mod cargo;
mod demands;
mod docker;
mod go;
mod npm;
mod pnpm;
mod python;
mod yaml;
mod yarn;

/// The only files steward opens in a repository, with the most it reads of each, besides workflows and `*.Dockerfile`
/// ([`limit`]). The scripts below name them too.
const FILES: [(&str, u64); 24] = [
    ("Cargo.toml", MANIFEST),
    ("Cargo.lock", LOCK),
    ("package.json", MANIFEST),
    ("package-lock.json", LOCK),
    ("pnpm-lock.yaml", LOCK),
    ("yarn.lock", LOCK),
    ("go.mod", MANIFEST),
    ("go.work", MANIFEST),
    ("pyproject.toml", MANIFEST),
    ("uv.lock", LOCK),
    ("poetry.lock", LOCK),
    ("pylock.toml", LOCK),
    (actions::ACTION[0], MANIFEST),
    (actions::ACTION[1], MANIFEST),
    (docker::DOCKERFILE, MANIFEST),
    (docker::COMPOSE[0], MANIFEST),
    (docker::COMPOSE[1], MANIFEST),
    (docker::COMPOSE[2], MANIFEST),
    (docker::COMPOSE[3], MANIFEST),
    (demands::FILES[0], VERSION_FILE),
    (demands::FILES[1], VERSION_FILE),
    (demands::FILES[2], VERSION_FILE),
    (demands::FILES[3], VERSION_FILE),
    (demands::FILES[4], VERSION_FILE),
];
const MIB: u64 = 1024 * 1024;
const MANIFEST: u64 = MIB;
const LOCK: u64 = 8 * MIB;
const VERSION_FILE: u64 = 64 * 1024;
/// Folders that hold copies, build output and test data. Hidden folders are skipped too.
const SKIPPED: [&str; 8] = [
    "node_modules",
    "site-packages",
    "target",
    "vendor",
    "dist",
    "fixtures",
    "__fixtures__",
    "testdata",
];
const MAX_LEVELS: usize = 8;
const MAX_FOLDERS: usize = 20_000;
const MAX_FILES: usize = 800;
const MAX_TOTAL: u64 = 24 * MIB;
/// The files that name versions of tools have limits of their own, so that they never take the place of
/// a file with packages.
const MAX_VERSION_FILES: usize = 400;
const MAX_VERSION_TOTAL: u64 = MIB;
/// So do the files that name actions and images.
const MAX_NAMING_FILES: usize = 400;
const MAX_NAMING_TOTAL: u64 = 4 * MIB;
/// The paths of one call of [`READ_SCRIPT`], in characters: Windows allows 32,767 for the whole
/// command line.
const MAX_PATHS: usize = 16_000;

// What follows bounds the memory and the time a hostile file can take, far above real projects.
/// Of a path below the repository, in bytes and in parts.
const MAX_PATH: usize = 512;
const MAX_PARTS: usize = 32;
/// Packages in one lock file.
const MAX_PACKAGES: usize = 100_000;
/// Declared dependencies looked up in all files of one repository.
const MAX_USES: usize = 100_000;
/// Dependencies one manifest declares.
const MAX_DECLARED: usize = 2_000;
/// Entries of one lock file that say who needs a package. With more, none is kept.
const MAX_NEEDS: usize = 50_000;
/// Lines of what was left out, and characters of the name in each.
const MAX_LEFT_OUT: usize = 200;
const MAX_NAME: usize = 200;
/// For [`parse`].
const STACK: usize = 64 * 1024 * 1024;

const LINK: &str = "a link";
const CHANGED: &str = "it could not be read, or changed while it was read";
const NOT_REGULAR: &str = "not a regular file on this disk";
const ODD_PATH: &str = "a path steward does not accept";
const FOLDER_NOT_HERE: &str = "a folder that is not on this disk";
const UV_TOML: &str = "uv.toml";
const NOT_OPENED: &str =
    "it can name another index for uv; steward does not open it, since it can hold passwords";
const PINS_ACTIONS: &str = "GitHub's lock file: it pins the tags in the workflows to commits, and steward does not read it";
const ODD_NAME: &str = "a name steward does not accept";
const NAMING_LIMIT: &str = "the first of those over the limits for workflows, actions and container files, 400 files and 4 MiB together";
const OTHER_CASE: &str =
    "its name is written with other capitals; steward reads it only when it is written like this";
const TOO_DEEP: &str = "folders more than 8 levels down were not searched";
const TOO_MANY_FOLDERS: &str = "only the first 20000 folders were searched";
/// Why a folder in a repository is left out of its reading.
pub const PROFESSIONAL: &str = "registered as professional, not read";
const INDIRECT: &str = "indirect packages, since a professional folder can be what needs them";
const ODD_ENTRIES: &str =
    "entries left out for a name, a version or a folder steward does not accept";

/// The most steward reads of the file at `path`. `None`: it is never opened. Of `.github` only the workflows and the
/// repository's own actions with their Dockerfiles are.
fn limit(path: &str) -> Option<u64> {
    let name = file_name(path);
    if in_github(path) {
        let own = actions::ACTION.contains(&name) || docker::is_dockerfile(path);
        let own = own && path.starts_with(".github/actions/");
        return (own || actions::is_workflow(path)).then_some(MANIFEST);
    }
    if docker::is_dockerfile(path) {
        return Some(MANIFEST);
    }
    FILES.iter().find(|(n, _)| *n == name).map(|(_, l)| *l)
}

/// The one hidden folder steward enters, at the top of a repository alone.
fn in_github(path: &str) -> bool {
    path == ".github" || path.starts_with(".github/")
}

/// Whether a folder of this name is one like any other: it can be called `rust-toolchain` or `Dockerfile`. A folder with
/// the name of a file that names packages is named as left out instead, since that file can be missing for it.
fn can_be_folder(path: &str) -> bool {
    is_version_file(file_name(path)) || names_others(path)
}

/// Whether the file only says which actions and images are used. It names no package and no owner of the repository's own, so
/// what is wrong with it never holds back a package.
fn names_others(path: &str) -> bool {
    let name = file_name(path);
    let of_docker = docker::is_dockerfile(path) || docker::COMPOSE.contains(&name);
    actions::is_workflow(path) || actions::ACTION.contains(&name) || of_docker
}

/// A file that is named as left out and never opened: the name to tell, and why. `uv.toml` can set another index and hold
/// passwords. Where a name differs from a listed one only in capitals, Windows and macOS open the file for it all the same,
/// and WSL on a drive of Windows. Not for a file with versions of tools: it proves nothing about a package.
fn only_named(path: &str) -> Option<(&'static str, &'static str)> {
    if in_github(path) {
        return (path == actions::LOCK).then_some(("actions.lock", PINS_ACTIONS));
    }
    let name = file_name(path);
    if name.eq_ignore_ascii_case(UV_TOML) {
        return Some((UV_TOML, NOT_OPENED));
    }
    let same = |n: &&str| *n != name && n.eq_ignore_ascii_case(name) && !is_version_file(n);
    let listed = FILES.iter().map(|(n, _)| *n).find(same)?;
    Some((listed, OTHER_CASE))
}

/// Whether a file with this name says nothing but versions of tools. What is wrong with one is told in its
/// [`Demand`] and never as left out: a file that was left out can have named an npm scope.
fn is_version_file(name: &str) -> bool {
    demands::FILES.contains(&name)
}

pub(crate) fn larger_than(bytes: u64) -> String {
    match bytes / MIB {
        0 => format!("larger than {} KiB", bytes / 1024),
        n => format!("larger than {n} MiB"),
    }
}

/// Whether steward does not enter the folder at `path`, below the repository: by its name, or because Unity fills it
/// with packages it downloads.
fn closed(path: &str) -> bool {
    if in_github(path) && !path.starts_with(".github/actions/") {
        return ![".github", ".github/actions", actions::WORKFLOWS].contains(&path);
    }
    let name = file_name(path);
    let mut last = path.rsplit('/');
    let unity = ["PackageCache", "Library"]
        .iter()
        .all(|n| last.next().is_some_and(|p| p.eq_ignore_ascii_case(n)));
    name.starts_with('.') || SKIPPED.iter().any(|s| s.eq_ignore_ascii_case(name)) || unity
}

/// Git's own name for its folder, without case as on Windows.
fn is_git(name: &str) -> bool {
    name.eq_ignore_ascii_case(".git")
}

fn has_control(s: &str) -> bool {
    s.contains('\t') || clean(s) != s
}

/// A path below the repository, written with `/`: no empty, `.` or `..` part, no control
/// character, no backslash and no colon (`C:` as a part would replace the root on Windows), and
/// not too long. Comes before anything else that is done with a path.
fn relative(path: &str) -> bool {
    path.len() <= MAX_PATH
        && path.split('/').count() <= MAX_PARTS
        && !has_control(path)
        && !path.contains(['\\', ':'])
        && path.split('/').all(|p| !matches!(p, "" | "." | ".."))
}

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// The folder of a file below the repository, `.` at its top.
fn dir_of(path: &str) -> &str {
    path.rsplit_once('/').map_or(".", |(dir, _)| dir)
}

/// `to` seen from `dir`, both written with `/`. `None` when it leads out of the repository.
fn join(dir: &str, to: &str) -> Option<String> {
    let mut parts: Vec<&str> = Vec::new();
    for p in dir.split('/').chain(to.split('/')) {
        match p {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            p => parts.push(p),
        }
    }
    Some(if parts.is_empty() {
        ".".into()
    } else {
        parts.join("/")
    })
}

/// A name for a line about what was left out.
fn shown(path: &str) -> String {
    let start: String = path.chars().take(MAX_NAME).collect();
    clean(&start)
}

/// The folders of a registered repository that are registered as professional themselves and may
/// not be read, by their paths below it, without case: they come from what was registered, not from
/// the disk.
struct Withheld(HashSet<String>);

impl Withheld {
    fn new(folders: &[String]) -> Self {
        Self(folders.iter().map(|f| f.to_lowercase()).collect())
    }

    /// Whether `path` is one of them or below one.
    fn holds(&self, path: &str) -> bool {
        if self.0.is_empty() {
            return false;
        }
        let path = path.to_lowercase();
        let mut ends = path.match_indices('/').map(|(i, _)| i);
        self.0.contains(&path) || ends.any(|i| self.0.contains(&path[..i]))
    }
}

/// Whether a reading was made without each of the folders `withheld`: it says so itself.
pub fn made_without(reading: &Reading, withheld: &[String]) -> bool {
    let told = |f: &String| LeftOut::new(f, PROFESSIONAL);
    withheld.iter().all(|f| reading.left_out.contains(&told(f)))
}

/// The rules for the text of a registered path, before anything is looked at. `windows`: a path of a
/// Windows host, otherwise a unix one.
pub fn check_path(path: &str, windows: bool) -> Result<(), String> {
    if has_control(path) {
        return Err("path has a control character".into());
    }
    let parts = if windows {
        let unified = path.replace('/', "\\");
        let lower = unified.to_ascii_lowercase();
        if lower.starts_with(r"\\wsl.localhost\") || lower.starts_with(r"\\wsl$\") {
            return Err(
                "path is inside a WSL distro: use --env wsl:<distro> with the path inside it, \
                 such as /home/user/project"
                    .into(),
            );
        }
        if unified.starts_with(r"\\") {
            return Err(r"path must be on a local drive, not start with \\".into());
        }
        let b = unified.as_bytes();
        if !(b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'\\') {
            return Err(format!(
                "path must be absolute, such as C:\\code, not {path:?}"
            ));
        }
        unified[3..].to_string()
    } else {
        let Some(rest) = path.strip_prefix('/') else {
            return Err(format!(
                "path must be absolute, such as /home/user/code, not {path:?}"
            ));
        };
        rest.to_string()
    };
    let parts: Vec<&str> = parts.split(['\\', '/'][usize::from(!windows)]).collect();
    if parts.iter().all(|p| p.is_empty()) {
        return Err("path must be a folder or a file, not a whole drive or file system".into());
    }
    if let Some(p) = parts.iter().find(|p| matches!(**p, "" | "." | "..")) {
        return Err(format!("path must not have a part {p:?}"));
    }
    if windows && parts.iter().any(|p| p.contains(':')) {
        return Err("path must not have a second colon".into());
    }
    // Windows drops them, so the same folder would have two names.
    if windows && parts.iter().any(|p| p.ends_with(['.', ' '])) {
        return Err("path must not have a part that ends with a dot or a space".into());
    }
    Ok(())
}

/// Whether two paths of the host name the same folder or file as text.
pub(crate) fn same_path(a: &str, b: &str, windows: bool) -> bool {
    a == b || (windows && a.to_lowercase() == b.to_lowercase())
}

/// The real path of a repository's folder on the host, if steward may read it: a folder on a
/// local disk, not a root, not the home folder, with `.git` at its top, which is never opened.
pub fn host_folder(path: &str) -> Result<String, String> {
    if leaves_this_computer(path) {
        return Err(format!("{path} leads to the network, or into a WSL distro"));
    }
    let real = std::fs::canonicalize(path).map_err(|e| format!("{path} cannot be read: {e}"))?;
    let text = real
        .to_str()
        .ok_or_else(|| format!("{path} is not a path in Unicode"))?;
    // A network drive's real path starts with `\\`, which `check_path` refuses.
    let text = if cfg!(windows) {
        strip_verbatim(text)
    } else {
        text.to_string()
    };
    check_path(&text, cfg!(windows)).map_err(|e| {
        if text == path {
            return format!("{path}: {e}");
        }
        format!("{path} is really {text}: {e}")
    })?;
    if !real.is_dir() {
        return Err(format!("{path} is not a folder"));
    }
    let home = std::env::home_dir().and_then(|h| std::fs::canonicalize(h).ok());
    if home.is_some_and(|h| h == real) {
        return Err(format!("{path} is your home folder"));
    }
    // Not followed: a link can lead to a network share.
    if std::fs::symlink_metadata(real.join(".git")).is_err() {
        return Err(no_git(path));
    }
    Ok(text)
}

/// Whether a link on the way leads to a network share. Asking Windows for the real path would go there, and
/// start the distro whose share it is; reading a link does not. Only text elsewhere: a unix path has no share.
#[cfg(windows)]
pub(crate) fn leaves_this_computer(path: &str) -> bool {
    let link = |path: &Path| {
        let is_link = std::fs::symlink_metadata(path).is_ok_and(|m| m.is_symlink());
        is_link.then(|| std::fs::read_link(path).ok()).flatten()
    };
    leads_to_share(PathBuf::from(path), link)
}

/// `link`: where a path leads that is a link itself.
#[cfg(windows)]
fn leads_to_share(mut path: PathBuf, link: impl Fn(&Path) -> Option<PathBuf>) -> bool {
    /// As many links as Windows follows.
    const LINKS: usize = 63;
    for _ in 0..LINKS {
        if is_share(&path) {
            return true;
        }
        let mut whole = PathBuf::new();
        let mut parts = path.components();
        let to = parts.find_map(|part| {
            // What stands before it has no link in it any more.
            if part == std::path::Component::ParentDir {
                whole.pop();
                return None;
            }
            whole.push(part);
            link(&whole)
        });
        let Some(to) = to else {
            return false;
        };
        // A relative one begins where the link is.
        let from = whole.parent().unwrap_or(&whole);
        path = from.join(to).join(parts.as_path());
    }
    false
}

#[cfg(windows)]
fn is_share(path: &Path) -> bool {
    use std::path::{Component, Prefix};
    let Some(Component::Prefix(p)) = path.components().next() else {
        return false;
    };
    !matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
}

#[cfg(not(windows))]
pub(crate) fn leaves_this_computer(_: &str) -> bool {
    false
}

fn no_git(path: &str) -> String {
    format!("{path} has no .git at its top, so it is not a repository's folder")
}

pub(crate) fn moved(path: &str, real: &str) -> String {
    format!("{path} is really {}; register that path", clean(real))
}

/// Reads the repository at the registered path `path` of the host, without the folders `withheld`
/// below it, which may not be read.
pub fn read_host(path: &str, withheld: &[String]) -> Result<Reading, String> {
    let real = host_folder(path)?;
    if !same_path(&real, path, cfg!(windows)) {
        return Err(moved(path, &real));
    }
    let root = std::fs::canonicalize(path).map_err(|e| format!("{path} cannot be read: {e}"))?;
    let listing = list_host(&root, &Withheld::new(withheld));
    let selected = select(&listing.entries, withheld);
    let read = selected
        .files
        .iter()
        .map(|(f, _)| (f.clone(), read_file(&root, f)))
        .collect();
    Ok(reading(withheld, listing.notes, selected, read))
}

/// Puts a reading together from what was left out on the way and what each selected file gave.
fn reading(
    withheld: &[String],
    notes: Vec<LeftOut>,
    selected: Selection,
    read: Vec<(String, Result<Vec<u8>, String>)>,
) -> Reading {
    let mut left_out: Vec<LeftOut> = withheld
        .iter()
        .map(|f| LeftOut::new(f, PROFESSIONAL))
        .chain(notes)
        .chain(selected.left_out)
        .collect();
    let mut unread = selected.unread;
    let mut files = Vec::new();
    for (path, content) in read {
        match content {
            Ok(bytes) => files.push((path, bytes)),
            Err(why) if is_version_file(file_name(&path)) => {
                unread.push(demands::unread(&path, &why));
            }
            Err(why) => left_out.push(LeftOut::new(path, why)),
        }
    }
    let Reading {
        reader,
        mut projects,
        left_out: more,
        own_scopes,
        mut scopes_unknown,
        mut module_owners_unknown,
        mut demands,
    } = parse_beside(
        &files,
        Beside {
            manifest_hidden: !withheld.is_empty() || left_out.iter().any(hides_index),
            actions_locked: left_out.iter().any(|l| l.file == actions::LOCK),
        },
    );
    // One for `.` stands for all: there were too many.
    if let Some(all) = demands
        .as_mut()
        .filter(|all| all.iter().all(|d| d.file != "."))
    {
        all.extend(unread);
        demands::settle(all);
    }
    scopes_unknown |= !withheld.is_empty() || left_out.iter().any(hides_scopes);
    module_owners_unknown |= !withheld.is_empty() || left_out.iter().any(hides_module_owners);
    left_out.extend(more);
    // A lock file can cover such a folder too, with its own package and all it needs. Only what the
    // other members ask for themselves is surely not the folder's.
    if !withheld.is_empty() {
        let apart = Withheld::new(withheld);
        let mut dropped = 0;
        for p in &mut projects {
            p.members.retain(|m| !apart.holds(m));
            let all = p.packages.len();
            p.packages.retain_mut(|p| {
                p.used_by.retain(|u| !apart.holds(&u.member));
                // The folder's own package can be among those that need it.
                p.needed_by = None;
                !p.used_by.is_empty()
            });
            dropped += all - p.packages.len();
            p.unread.retain(|m| !apart.holds(m));
        }
        if dropped > 0 {
            left_out.push(LeftOut::new(".", format!("{INDIRECT}: {dropped}")));
        }
    }
    let more = left_out.len().saturating_sub(MAX_LEFT_OUT);
    left_out.truncate(MAX_LEFT_OUT);
    // Whole for those registered: [`made_without`] compares them.
    for l in left_out.iter_mut().filter(|l| l.why != PROFESSIONAL) {
        l.file = shown(&l.file);
    }
    if more > 0 {
        left_out.push(LeftOut::new(".", format!("more that was left out: {more}")));
    }
    Reading {
        reader,
        projects,
        left_out,
        own_scopes,
        scopes_unknown,
        module_owners_unknown,
        demands,
    }
}

/// Whether what was left out could have named an npm scope of the repository's own packages.
fn hides_scopes(l: &LeftOut) -> bool {
    let names = [
        "package.json",
        "package-lock.json",
        "pnpm-lock.yaml",
        "yarn.lock",
    ];
    hides(l, &names)
}

/// The same for an owner of Go modules.
fn hides_module_owners(l: &LeftOut) -> bool {
    hides(l, &["go.mod", "go.work"])
}

/// The same for another index that uv puts in the place of PyPI.
fn hides_index(l: &LeftOut) -> bool {
    hides(l, &["pyproject.toml", UV_TOML])
}

/// Whether what was left out is or can have been one of the files `names`. Folders far down are common and hardly
/// ever hold the only package of an owner, so they do not count.
fn hides(l: &LeftOut, names: &[&str]) -> bool {
    // A folder in the cloud can hold one, and a path that is not accepted can be cut before its name.
    let anything = [FOLDER_NOT_HERE, ODD_PATH].contains(&l.why.as_str());
    match l.file.as_str() {
        f if in_github(f) => false,
        _ if anything => true,
        "." => l.why != TOO_DEEP,
        f => names.contains(&file_name(f)),
    }
}

/// Whether what was left out can have asked for the version of a tool.
pub fn hides_demands(l: &LeftOut) -> bool {
    // A whole folder, or a path cut before its name.
    let anything = [FOLDER_NOT_HERE, ODD_PATH].contains(&l.why.as_str());
    match l.file.as_str() {
        f if in_github(f) => false,
        _ if anything => true,
        "." => l.why != TOO_DEEP && !l.why.starts_with(INDIRECT),
        // Entries that are left out are packages; the rest of the file was read.
        f => {
            matches!(file_name(f), "Cargo.toml" | "package.json") && !l.why.starts_with(ODD_ENTRIES)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    File,
    Link,
    /// Named `.git`, whatever it is.
    Git,
    /// Neither: a folder, a device, or a file that is only in the cloud.
    Other,
}

/// One listed name. Its path is relative to the repository, written with `/`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub path: String,
    pub kind: Kind,
    pub size: u64,
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Listing {
    entries: Vec<Entry>,
    /// What the listing itself left out.
    notes: Vec<LeftOut>,
}

/// Lists the files with a listed name and every `.git`, without entering a link, a skipped folder,
/// another repository or a folder that may not be read.
fn list_host(root: &Path, withheld: &Withheld) -> Listing {
    let mut out = Listing::default();
    let mut folders = VecDeque::from([(root.to_path_buf(), String::new(), 0)]);
    let (mut searched, mut unreadable, mut deep) = (0, 0, false);
    while let Some((dir, prefix, level)) = folders.pop_front() {
        if searched == MAX_FOLDERS {
            out.notes.push(LeftOut::new(".", TOO_MANY_FOLDERS));
            break;
        }
        searched += 1;
        let Ok(names) = std::fs::read_dir(&dir) else {
            unreadable += 1;
            continue;
        };
        let (mut below, mut git) = (Vec::new(), false);
        for e in names.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let Ok(kind) = e.file_type() else { continue };
            let path = format!("{prefix}{name}");
            if is_git(&name) {
                git = true;
                out.entries.push(Entry {
                    path,
                    kind: Kind::Git,
                    size: 0,
                });
            } else if limit(&path).is_some() && !(kind.is_dir() && can_be_folder(&path))
                || !kind.is_dir() && only_named(&path).is_some()
            {
                let meta = e.metadata().ok().filter(on_this_disk);
                out.entries.push(Entry {
                    path,
                    // True for a junction too.
                    kind: if kind.is_symlink() {
                        Kind::Link
                    } else if kind.is_file() && meta.is_some() {
                        Kind::File
                    } else {
                        Kind::Other
                    },
                    size: meta.map_or(0, |m| m.len()),
                });
            // Not a link to a folder: that is a link and nothing else.
            } else if kind.is_dir() && !closed(&path) && !withheld.holds(&path) {
                if e.metadata().is_ok_and(|m| on_this_disk(&m)) {
                    below.push((e.path(), format!("{path}/"), level + 1));
                } else {
                    out.notes.push(LeftOut::new(path, FOLDER_NOT_HERE));
                }
            }
        }
        if git && level > 0 {
            continue;
        }
        if level == MAX_LEVELS {
            deep |= !below.is_empty();
        } else {
            folders.extend(below);
        }
    }
    if deep {
        out.notes.push(LeftOut::new(".", TOO_DEEP));
    }
    if unreadable > 0 {
        out.notes.push(LeftOut::new(
            ".",
            format!("folders that could not be read: {unreadable}"),
        ));
    }
    out
}

/// False for a file or folder that reading would download first (a cloud folder's placeholder).
#[cfg(windows)]
pub(crate) fn on_this_disk(m: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const OFFLINE: u32 = 0x1000;
    const RECALL_ON_OPEN: u32 = 0x4_0000;
    const RECALL_ON_DATA_ACCESS: u32 = 0x40_0000;
    m.file_attributes() & (OFFLINE | RECALL_ON_OPEN | RECALL_ON_DATA_ACCESS) == 0
}

/// The same for iCloud.
#[cfg(target_os = "macos")]
pub(crate) fn on_this_disk(m: &std::fs::Metadata) -> bool {
    use std::os::macos::fs::MetadataExt;
    const SF_DATALESS: u32 = 0x4000_0000;
    m.st_flags() & SF_DATALESS == 0
}

#[cfg(not(any(windows, target_os = "macos")))]
pub(crate) fn on_this_disk(_: &std::fs::Metadata) -> bool {
    true
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Selection {
    /// The files to open with their listed sizes, by path.
    pub files: Vec<(String, u64)>,
    pub left_out: Vec<LeftOut>,
    /// The files with versions of tools that are not opened, and why.
    pub unread: Vec<Demand>,
}

/// Decides which listed files are opened; nothing else in steward does. The listing is not
/// trusted: every path is checked again, before anything else is done with it. `withheld`: folders
/// below the repository that may not be read.
pub fn select(entries: &[Entry], withheld: &[String]) -> Selection {
    let mut out = Selection::default();
    let withheld = Withheld::new(withheld);
    let (mut good, mut odd) = (Vec::new(), Vec::new());
    for e in entries {
        let name = file_name(&e.path);
        if relative(&e.path) {
            good.push(e);
        } else if e.kind != Kind::Git && is_version_file(name) {
            odd.push(e.path.as_str());
        // Also in other capitals, since nothing is read of either.
        } else if e.kind != Kind::Git
            && (names_others(&e.path) || only_named(&e.path).is_some_and(|(n, _)| names_others(n)))
        {
            out.left_out.push(LeftOut::new(shown(&e.path), ODD_NAME));
        } else if e.kind != Kind::Git && (limit(&e.path).is_some() || only_named(&e.path).is_some())
        {
            out.left_out.push(LeftOut::new(shown(&e.path), ODD_PATH));
        }
    }
    let nested: HashSet<&str> = good
        .iter()
        .filter(|e| e.kind == Kind::Git)
        .filter_map(|e| Some(e.path.rsplit_once('/')?.0))
        .collect();
    // In another repository, a skipped folder or one that may not be read.
    let hidden = |path: &str| {
        let mut above = path.match_indices('/').map(|(i, _)| &path[..i]);
        withheld.holds(path) || above.any(|f| nested.contains(f) || closed(f))
    };
    for folder in &nested {
        if !hidden(folder) && !closed(folder) {
            out.left_out.push(LeftOut::new(
                *folder,
                "another repository; register it by itself to read it",
            ));
        }
    }

    let levels = |path: &str| path.matches('/').count();
    let (mut files, mut versions, mut naming) = (Vec::new(), Vec::new(), Vec::new());
    for e in good {
        let name = file_name(&e.path);
        let Some(limit) = limit(&e.path) else {
            let told = only_named(&e.path).filter(|_| e.kind != Kind::Git && !hidden(&e.path));
            if let Some((n, why)) = told {
                let file = format!("{}{n}", e.path.strip_suffix(name).unwrap_or_default());
                out.left_out.push(LeftOut::new(file, why));
            }
            continue;
        };
        if e.kind == Kind::Git || hidden(&e.path) {
            continue;
        }
        let is_version = is_version_file(file_name(&e.path));
        let why = if levels(&e.path) > MAX_LEVELS {
            "more than 8 folders down".to_string()
        } else if e.kind == Kind::Link {
            LINK.into()
        } else if e.kind != Kind::File {
            NOT_REGULAR.into()
        } else if e.size > limit {
            larger_than(limit)
        } else {
            let list = if is_version {
                &mut versions
            } else if names_others(&e.path) {
                &mut naming
            } else {
                &mut files
            };
            list.push((e.path.clone(), e.size));
            continue;
        };
        if is_version {
            out.unread.push(demands::unread(&e.path, &why));
        } else {
            out.left_out.push(LeftOut::new(&e.path, why));
        }
    }
    // The limits keep what is nearest the top, where a workspace has its lock file.
    for list in [&mut files, &mut versions, &mut naming] {
        list.sort_by_cached_key(|(path, _)| (levels(path), path.clone()));
        list.dedup_by(|a, b| a.0 == b.0);
    }
    if files.len() > MAX_FILES {
        let more = files.len() - MAX_FILES;
        out.left_out.push(LeftOut::new(
            ".",
            format!("files over the limit of {MAX_FILES} in one repository: {more}"),
        ));
        files.truncate(MAX_FILES);
    }
    let mut total = 0;
    for (path, size) in files {
        if total + size > MAX_TOTAL {
            let why = format!("all files together are {}", larger_than(MAX_TOTAL));
            out.left_out.push(LeftOut::new(path, why));
        } else {
            total += size;
            out.files.push((path, size));
        }
    }
    // Workflows and actions first: they can be asked about, and a repository can have hundreds of Dockerfiles.
    naming.sort_by_key(|(path, _)| {
        !(actions::is_workflow(path) || actions::ACTION.contains(&file_name(path)))
    });
    let mut total = 0;
    let mut fits = |(_, size): &(String, u64)| {
        total += size;
        total <= MAX_NAMING_TOTAL
    };
    let kept = naming
        .iter()
        .take(MAX_NAMING_FILES)
        .take_while(|f| fits(f))
        .count();
    let over = naming.split_off(kept);
    // Under the name of the first: `.` would count as a file that can have named an owner.
    if let Some((first, _)) = over.first() {
        out.left_out.push(LeftOut::new(
            first,
            format!("{NAMING_LIMIT}: {}", over.len()),
        ));
    }
    out.files.extend(naming);
    // All or none: the nearest file counts, so one that is missing makes another one look like it.
    let count = versions.len() + out.unread.len();
    if count > MAX_VERSION_FILES {
        let why = format!(
            "{count} files name versions of tools; steward reads at most {MAX_VERSION_FILES}"
        );
        (versions, out.unread) = (Vec::new(), vec![demands::unread(".", &why)]);
    }
    let mut total = 0;
    for (path, size) in versions {
        if total + size > MAX_VERSION_TOTAL {
            let why = format!(
                "all of its kind together are {}",
                larger_than(MAX_VERSION_TOTAL)
            );
            out.unread.push(demands::unread(&path, &why));
        } else {
            total += size;
            out.files.push((path, size));
        }
    }
    let odd = odd.into_iter().filter(|p| !hidden(p)).count();
    if odd > 0 {
        out.unread.push(demands::at_odd_paths(odd));
    }
    out.files.sort();
    out.left_out.sort_by(|a, b| a.file.cmp(&b.file));
    out
}

/// Reads one file of the host's repository at `root`, a path as `canonicalize` gives it. Refuses
/// another name, a path that is not plainly below the root, a link on the way, and more than the
/// file's limit, whatever [`select`] said.
pub fn read_file(root: &Path, file: &str) -> Result<Vec<u8>, String> {
    let limit = limit(file).filter(|_| relative(file)).ok_or(ODD_PATH)?;
    let mut path: PathBuf = root.to_path_buf();
    path.extend(file.split('/'));
    let real = std::fs::canonicalize(&path).map_err(|_| CHANGED)?;
    if real != path {
        return Err(LINK.into());
    }
    let meta = std::fs::symlink_metadata(&path).map_err(|_| CHANGED)?;
    if !meta.is_file() || !on_this_disk(&meta) {
        return Err(NOT_REGULAR.into());
    }
    let mut bytes = Vec::new();
    std::fs::File::open(&path)
        .and_then(|f| f.take(limit + 1).read_to_end(&mut bytes))
        .map_err(|_| CHANGED)?;
    if bytes.len() as u64 > limit {
        return Err(larger_than(limit));
    }
    Ok(bytes)
}

/// Enters the repository at `$1` and stops unless it may be read. Every script starts with it.
macro_rules! enter {
    () => {
        r#"cd -P -- "$1" 2>/dev/null || exit 3
root=$(pwd -P)
[ "$root" = "$1" ] || { printf '%s' "$root"; exit 4; }
[ "$root" != "$(cd -P -- "${HOME:-/}" 2>/dev/null && pwd -P)" ] || exit 6
[ -L .git ] || [ -e .git ] || exit 5
"#
    };
}

/// Checks the folder at `$1`. Exits 3 when it cannot be entered, 4 when its real path, which it
/// prints, is another one, 5 without `.git` and 6 when it is the home folder.
pub const CHECK_SCRIPT: &str = concat!("# steward-repo-check\n", enter!());

/// Lists the repository at `$1`: `<kind> <size> <path>` and a NUL for each folder it searches,
/// each file with a listed name and each `.git`. Opens no file. What follows `$1` are arguments of
/// `find` that keep it out of folders ([`keep_out`]).
pub const LIST_SCRIPT: &str = concat!(
    "# steward-repo-list\n",
    enter!(),
    r#"shift
exec find . -xdev -mindepth 1 -maxdepth 9 "$@" \
  \( -iname .git -printf '%y %s %P\0' -prune \) -o \
  \( -path './.github/*' ! -path ./.github/workflows ! -path './.github/workflows/*' \
     ! -path ./.github/actions ! -path './.github/actions/*' -prune \) -o \
  \( -path './.github/workflows/*' \( \( -name '*.yml' -o -name '*.yaml' -o -name actions.lock \) \
     -printf '%y %s %P\0' -prune -o -type d -prune -o -true \) \) -o \
  \( -path './.github/actions/*' ! -type d ! -iname action.yml ! -iname action.yaml ! -iname Dockerfile \
     ! -name '*.Dockerfile' \) -o \
  \( -type d \( -name '.*' ! -path ./.github -o -iname node_modules -o -iname target -o -iname vendor -o -iname dist \
     -o -iname fixtures -o -iname __fixtures__ -o -iname testdata -o -iname site-packages \
     -o -ipath '*/Library/PackageCache' \) -prune \) -o \
  \( \( -type d -o -iname Cargo.toml -o -iname Cargo.lock -o -iname package.json \
     -o -iname package-lock.json -o -iname pnpm-lock.yaml -o -iname yarn.lock \
     -o -iname go.mod -o -iname go.work -o -iname pyproject.toml -o -iname uv.lock -o -iname uv.toml \
     -o -iname poetry.lock -o -iname pylock.toml -o -iname action.yml -o -iname action.yaml \
     -o -iname Dockerfile -o -name '*.Dockerfile' -o -iname compose.yaml -o -iname compose.yml \
     -o -iname docker-compose.yaml -o -iname docker-compose.yml \
     -o -iname rust-toolchain.toml -o -iname rust-toolchain -o -iname .nvmrc -o -iname .node-version \
     -o -iname .tool-versions \) \
     -printf '%y %s %P\0' \)
"#
);

/// Prints the files `$2`, `$3`, ... of the repository at `$1`, each as `<size>`, a NUL and that
/// many bytes, or as `-` and a NUL when it is not a readable regular file of at most 8 MiB
/// at that very path.
pub const READ_SCRIPT: &str = concat!(
    "# steward-repo-read\n",
    enter!(),
    r#"shift
for f in "$@"; do
  if [ -f "$f" ] && [ -r "$f" ] && [ ! -L "$f" ] && [ "$(readlink -f -- "$f")" = "$root/$f" ] &&
    size=$(stat -c %s -- "$f") && [ "$size" -le 8388608 ]; then
    printf '%s\0' "$size"
    head -c "$size" -- "$f"
  else
    printf '%s\0' -
  fi
done
"#
);

/// Why the folder at `path` is refused, from how a script ended. `None`: it was entered.
fn refused(path: &str, out: &CommandOutput) -> Option<String> {
    Some(match out.code {
        Some(3) => format!("{path} is not a folder steward can enter"),
        Some(4) => moved(path, &out.stdout_text()),
        Some(5) => no_git(path),
        Some(6) => format!("{path} is your home folder"),
        _ => return None,
    })
}

/// How a script failed. Without what it printed, which can be the content of a file.
pub(crate) fn failure(out: &CommandOutput) -> String {
    CommandOutput {
        code: out.code,
        stdout: Vec::new(),
        stderr: out.stderr.clone(),
    }
    .failure()
}

/// The arguments that keep `find` out of the folders that may not be read: `-ipath PATTERN -prune -o`
/// for each, the characters a pattern gives a meaning escaped.
fn keep_out(withheld: &[String]) -> Vec<String> {
    let pattern = |folder: &String| {
        let mut out = String::from("./");
        for c in folder.chars() {
            if "*?[\\".contains(c) {
                out.push('\\');
            }
            out.push(c);
        }
        out
    };
    withheld
        .iter()
        .flat_map(|f| ["-ipath".into(), pattern(f), "-prune".into(), "-o".into()])
        .collect()
}

/// The real path of a repository's folder in a distro, checked as [`host_folder`] does. The
/// distro must be running.
pub async fn wsl_folder<E: Exec>(exec: &E, path: &str) -> Result<String, String> {
    let mut path = path.to_string();
    // The second time with the real path the first one printed.
    for last in [false, true] {
        check_path(&path, false)?;
        let out = sh(exec, CHECK_SCRIPT, &[path.as_str()])
            .await
            .map_err(|e| e.to_string())?;
        if out.success() {
            break;
        }
        if out.code != Some(4) || last {
            return Err(refused(&path, &out).unwrap_or_else(|| failure(&out)));
        }
        path = String::from_utf8(out.stdout).map_err(|_| "its real path is not UTF-8 text")?;
    }
    Ok(path)
}

/// Reads the repository at the registered path `path` of a distro, which must be running, without
/// the folders `withheld` below it, which may not be read.
pub async fn read_wsl<E: Exec>(
    exec: &E,
    path: &str,
    withheld: &[String],
) -> Result<Reading, String> {
    check_path(path, false)?;
    let keep_out = keep_out(withheld);
    let mut args = vec![path];
    args.extend(keep_out.iter().map(String::as_str));
    let out = sh(exec, LIST_SCRIPT, &args)
        .await
        .map_err(|e| e.to_string())?;
    if let Some(why) = refused(path, &out) {
        return Err(why);
    }
    // find exits 1 when it could not read some folder, and lists the rest.
    let partly = out.code == Some(1) && !out.stdout.is_empty();
    if !out.success() && !partly {
        return Err(format!("its files could not be listed: {}", failure(&out)));
    }
    let mut listing = parse_listing(&out.stdout)?;
    if partly {
        let why = "some folders could not be read";
        listing.notes.push(LeftOut::new(".", why));
    }
    let selected = select(&listing.entries, withheld);
    let mut read = Vec::new();
    for files in chunks(&selected.files) {
        let mut args = vec![path];
        args.extend(&files);
        let out = sh(exec, READ_SCRIPT, &args)
            .await
            .map_err(|e| e.to_string())?;
        if let Some(why) = refused(path, &out) {
            return Err(why);
        }
        if !out.success() {
            return Err(format!("its files could not be read: {}", failure(&out)));
        }
        let contents = parse_frames(&out.stdout, &files)?;
        read.extend(files.iter().map(|f| f.to_string()).zip(contents));
    }
    Ok(reading(withheld, listing.notes, selected, read))
}

/// The files of each call of [`READ_SCRIPT`]. [`select`] already keeps all of them together under
/// 29 MiB, below what one command may print.
fn chunks(files: &[(String, u64)]) -> Vec<Vec<&str>> {
    let mut out: Vec<Vec<&str>> = Vec::new();
    let mut chars = MAX_PATHS;
    for (f, _) in files {
        // Each path is an argument of its own: a space and quotes around it.
        let more = f.chars().count() + 3;
        if chars + more > MAX_PATHS {
            out.push(Vec::new());
            chars = 0;
        }
        chars += more;
        if let Some(chunk) = out.last_mut() {
            chunk.push(f);
        }
    }
    out
}

/// Parses what [`LIST_SCRIPT`] printed. All of it or nothing: a `.git` missing at its end would make
/// another repository look like a part of this one.
fn parse_listing(bytes: &[u8]) -> Result<Listing, String> {
    let mut out = Listing::default();
    if bytes.len() as u64 >= OUTPUT_LIMIT {
        return Err("it has too many files and folders to list".into());
    }
    if bytes.is_empty() {
        return Ok(out);
    }
    let bad = "the list of its files is incomplete or unrecognized";
    let mut deep = false;
    // The root is not listed; the last name ends with a NUL too.
    for record in bytes.strip_suffix(b"\0").ok_or(bad)?.split(|b| *b == 0) {
        let record = String::from_utf8_lossy(record);
        let mut fields = record.splitn(3, ' ');
        let (Some(kind), Some(size), Some(path)) = (fields.next(), fields.next(), fields.next())
        else {
            return Err(bad.into());
        };
        let size = size.parse().map_err(|_| bad)?;
        let kind = match kind {
            _ if is_git(file_name(path)) => Kind::Git,
            "d" if limit(path).is_none() || can_be_folder(path) => {
                deep |= path.matches('/').count() >= MAX_LEVELS;
                continue;
            }
            "f" => Kind::File,
            "l" => Kind::Link,
            _ => Kind::Other,
        };
        out.entries.push(Entry {
            path: path.to_string(),
            kind,
            size,
        });
    }
    if deep {
        out.notes.push(LeftOut::new(".", TOO_DEEP));
    }
    Ok(out)
}

/// Takes apart what [`READ_SCRIPT`] printed for `files`. Refuses all of it when it does not add
/// up, since no file's content can be trusted then.
fn parse_frames(mut bytes: &[u8], files: &[&str]) -> Result<Vec<Result<Vec<u8>, String>>, String> {
    let bad = "what the distro sent for its files does not add up; try again";
    let mut out = Vec::new();
    for f in files {
        let end = bytes.iter().position(|b| *b == 0).ok_or(bad)?;
        let (size, rest) = (&bytes[..end], &bytes[end + 1..]);
        if size == b"-" {
            out.push(Err(CHANGED.to_string()));
            bytes = rest;
            continue;
        }
        let digits = !size.is_empty() && size.iter().all(u8::is_ascii_digit);
        let size: usize = std::str::from_utf8(size)
            .ok()
            .filter(|_| digits)
            .and_then(|s| s.parse().ok())
            .ok_or(bad)?;
        let content = rest.get(..size).ok_or(bad)?;
        bytes = &rest[size..];
        let limit = limit(f).unwrap_or(0);
        out.push(if size as u64 > limit {
            Err(larger_than(limit))
        } else {
            Ok(content.to_vec())
        });
    }
    if !bytes.is_empty() {
        return Err(bad.into());
    }
    Ok(out)
}

/// The projects in a repository's files (path below the repository, content), and what steward
/// could not use of them. Pure.
///
/// On a thread of its own for its stack: `toml` accepts 80 tables in each other with 80 names in
/// each key, so about 6,600 levels from a few hundred bytes, and reads and drops them recursively.
/// That overflows a usual stack, which ends the process.
pub fn parse(files: &[(String, Vec<u8>)]) -> Reading {
    parse_beside(files, Beside::default())
}

/// What there is besides the files that were read.
#[derive(Default, Clone, Copy)]
struct Beside {
    /// See [`Parsed`].
    manifest_hidden: bool,
    /// GitHub's lock file for actions.
    actions_locked: bool,
}

fn parse_beside(files: &[(String, Vec<u8>)], beside: Beside) -> Reading {
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .stack_size(STACK)
            .spawn_scoped(scope, || parse_here(files, beside))
            .ok()
            .and_then(|t| t.join().ok())
    })
    .unwrap_or_else(|| Reading {
        left_out: vec![LeftOut::new(".", "its files could not be parsed")],
        scopes_unknown: true,
        module_owners_unknown: true,
        ..Reading::default()
    })
}

fn parse_here(files: &[(String, Vec<u8>)], beside: Beside) -> Reading {
    let mut out = Parsed {
        manifest_hidden: beside.manifest_hidden,
        ..Parsed::default()
    };
    cargo::projects(files, &mut out);
    let mut covered = HashSet::new();
    npm::locks(files, &mut covered, &mut out);
    pnpm::locks(files, &mut covered, &mut out);
    let manifests = each(files, "package.json", &mut out, npm::manifest);
    let by_folder = manifests.iter().map(|(p, m)| (dir_of(p), m)).collect();
    yarn::locks(files, &by_folder, &mut covered, &mut out);
    npm::manifests(&manifests, &covered, &mut out);
    go::modules(files, &mut out);
    python::projects(files, &mut out);
    let images = actions::project(files, beside.actions_locked, &mut out);
    docker::project(files, images, &mut out);
    out.demands.extend(demands::version_files(files));
    demands::settle(&mut out.demands);
    out.complete();
    out.projects
        .sort_by(|a, b| (&a.dir, a.manager.as_str()).cmp(&(&b.dir, b.manager.as_str())));
    out.left_out.sort_by(|a, b| a.file.cmp(&b.file));
    let mut own_scopes: Vec<String> = out.scopes.into_iter().collect();
    own_scopes.sort();
    Reading {
        projects: out.projects,
        left_out: out.left_out,
        own_scopes,
        scopes_unknown: out.scopes_unknown,
        module_owners_unknown: out.module_owners_unknown,
        demands: Some(out.demands),
        ..Reading::default()
    }
}

#[derive(Default)]
struct Parsed {
    projects: Vec<Project>,
    left_out: Vec<LeftOut>,
    uses: Uses,
    /// The owners of the repository's own packages, in lower case: npm scopes and owners of Go modules.
    scopes: HashSet<String>,
    /// There can be more npm scopes.
    scopes_unknown: bool,
    /// There can be more owners of Go modules.
    module_owners_unknown: bool,
    /// There can be a `pyproject.toml` that is not among the files.
    manifest_hidden: bool,
    /// The manifests that were read, by their name and folder.
    manifests: HashSet<(&'static str, String)>,
    demands: Vec<Demand>,
}

/// How many declared dependencies the repository's files have so far. A file that is left out for
/// having too many does not count, so it takes no other file with it.
#[derive(Default, Clone, Copy)]
struct Uses(usize);

impl Uses {
    /// Counts `n` more, before they are looked up or stored.
    fn count(&mut self, n: usize) -> Result<(), String> {
        self.0 += n;
        if self.0 > MAX_USES {
            return Err(format!(
                "more than {MAX_USES} dependencies declared in one repository"
            ));
        }
        Ok(())
    }
}

/// What one file gave: the project, still without its packages, the packages, and how much was
/// left out.
type Found = (Project, Vec<Package>, usize);

impl Parsed {
    /// Adds the project `build` makes of `file`, or leaves the file out with its reason. Returns the
    /// project's members.
    fn attempt(
        &mut self,
        file: &str,
        build: impl FnOnce(&mut Uses) -> Result<Found, String>,
    ) -> Vec<String> {
        let mut uses = self.uses;
        match build(&mut uses) {
            Ok((project, found, bad)) => {
                self.uses = uses;
                let members = project.members.clone();
                self.add(file, project, found, bad);
                members
            }
            Err(why) => {
                self.left_out.push(LeftOut::new(file, why));
                Vec::new()
            }
        }
    }

    /// What can be told of the owners only when every file was parsed.
    fn complete(&mut self) {
        for p in &mut self.projects {
            let name = manifest(p.manager);
            p.unread
                .retain(|m| !self.manifests.contains(&(name, m.clone())));
            p.unread.sort();
            p.unread.dedup();
            // npm's and Yarn's lock files name the members.
            self.scopes_unknown |= p.manager == Manager::Pnpm && !p.unread.is_empty();
        }
        self.scopes.retain(|s| match s.starts_with('@') {
            true => valid_name(Manager::Npm, &format!("{s}/x")),
            false => valid_name(Manager::Go, s),
        });
        let unused = |l: &&LeftOut| !l.why.starts_with(ODD_ENTRIES) && l.why != go::LISTS_NOT_ALL;
        let left_out = || self.left_out.iter().filter(unused);
        self.scopes_unknown |= left_out().any(hides_scopes);
        self.module_owners_unknown |= left_out().any(hides_module_owners);
    }

    /// Adds the project `file` describes. `bad`: how much of it was already left out.
    fn add(&mut self, file: &str, mut project: Project, found: Vec<Package>, mut bad: usize) {
        project.members.sort();
        project.members.dedup();
        let scheme = project.manager.scheme();
        type Same = (String, Option<String>, Option<String>, Origin);
        let mut merged: BTreeMap<Same, (Vec<Use>, Option<Vec<Needed>>)> = BTreeMap::new();

        for mut p in found {
            let valid = |v: &String| v.len() <= 256 && compare(scheme, v, v).is_some();
            // Without a lock file no package has a version.
            let versioned = project.lock.is_some()
                && matches!(
                    p.origin,
                    Origin::Public | Origin::Unnamed | Origin::Registry
                );
            p.version = p.version.filter(valid);
            if !valid_name(project.manager, &p.name) || versioned && p.version.is_none() {
                bad += 1;
                continue;
            }
            let one = merged
                .entry((p.name, p.version, p.reference, p.origin))
                .or_insert_with(|| (Vec::new(), Some(Vec::new())));
            one.0.extend(p.used_by);
            one.1 = one.1.take().zip(p.needed_by).map(|(mut all, more)| {
                all.extend(more);
                all
            });
        }
        project.packages = merged
            .into_iter()
            .map(
                |((name, version, reference, origin), (mut used_by, mut needed_by))| {
                    used_by.sort();
                    used_by.dedup();
                    if let Some(all) = &mut needed_by {
                        all.sort();
                        all.dedup();
                    }
                    Package {
                        name,
                        version,
                        reference,
                        origin,
                        used_by,
                        needed_by,
                    }
                },
            )
            .collect();
        self.projects.push(project);
        if bad > 0 {
            let why = format!("{ODD_ENTRIES}: {bad}");
            self.left_out.push(LeftOut::new(file, why));
        }
    }
}

/// The files named `name`, each parsed with `parse`; the others are left out with their reason.
fn each<'a, T>(
    files: &'a [(String, Vec<u8>)],
    name: &str,
    out: &mut Parsed,
    parse: impl Fn(&'a str) -> Result<T, String>,
) -> Vec<(&'a str, T)> {
    let mut parsed = Vec::new();
    for (path, bytes) in files.iter().filter(|(p, _)| file_name(p) == name) {
        match text(bytes).and_then(&parse) {
            Ok(t) => parsed.push((path.as_str(), t)),
            Err(why) => out.left_out.push(LeftOut::new(path, why)),
        }
    }
    parsed
}

/// A file's content without a byte order mark.
fn text(bytes: &[u8]) -> Result<&str, String> {
    let text = std::str::from_utf8(bytes).map_err(|_| "not UTF-8 text".to_string())?;
    Ok(text.strip_prefix('\u{feff}').unwrap_or(text))
}

fn too_many_packages(n: usize) -> Result<(), String> {
    if n > MAX_PACKAGES {
        return Err(format!("more than {MAX_PACKAGES} packages"));
    }
    Ok(())
}

fn too_many_declared(n: usize) -> Result<(), String> {
    if n > MAX_DECLARED {
        return Err(format!("more than {MAX_DECLARED} dependencies declared"));
    }
    Ok(())
}

/// Why a lock file of another format version is left out. Its version is quoted only when it is a
/// number.
fn unknown_version(version: Option<&str>, reads: &str) -> String {
    let number = |v: &&str| {
        v.len() <= 10 && !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit() || b == b'.')
    };
    match version.filter(number) {
        Some(v) => format!("lock file version {v}, which steward does not read (it reads {reads})"),
        None => format!("a lock file without a version steward knows (it reads {reads})"),
    }
}

/// A declared version range, unless it has a character no plain range has: an address or a path
/// can hold a token.
fn requirement(declared: &str) -> Option<String> {
    let plain = |c: char| c.is_ascii_alphanumeric() || " .*^~<>=!|,+-".contains(c);
    (!declared.is_empty() && declared.len() <= 100 && declared.chars().all(plain))
        .then(|| declared.to_string())
}

/// The file that says a folder is a project of this manager.
fn manifest(manager: Manager) -> &'static str {
    match manager {
        Manager::Cargo => "Cargo.toml",
        Manager::Npm | Manager::Pnpm | Manager::Yarn | Manager::YarnClassic => "package.json",
        Manager::Go => "go.mod",
        Manager::Uv | Manager::Poetry | Manager::Python => "pyproject.toml",
        Manager::GithubActions => actions::ACTION[0],
        Manager::Docker => docker::DOCKERFILE,
    }
}

/// Whether a package that needs another one can be kept as such. Asked before its name is copied for each package it needs.
fn can_be_kept(manager: Manager, name: &str, version: &str) -> bool {
    let scheme = manager.scheme();
    valid_name(manager, name) && version.len() <= 256 && compare(scheme, version, version).is_some()
}

/// The names a manager's registry accepts, like `steward_online::parse::package_url`. For Go also those without a
/// host, which only a local folder can have.
fn valid_name(manager: Manager, name: &str) -> bool {
    let chars = |s: &str, extra: &str| {
        !s.is_empty()
            && !s.starts_with('.')
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || extra.contains(c))
    };
    name.len() <= 214
        && match (manager, name.strip_prefix('@')) {
            (Manager::Cargo, _) => chars(name, "-_"),
            // As the reader writes them (PEP 503).
            (Manager::Uv | Manager::Poetry | Manager::Python, _) => chars(name, "-"),
            (Manager::Go, _) => name.split('/').all(|e| chars(e, "-_.~")),
            (Manager::Docker, _) => {
                let lower = |e: &str| !e.contains(|c: char| c.is_ascii_uppercase());
                name.split('/').all(|e| chars(e, "-_.") && lower(e))
            }
            // An organization's own workflows are in its repository `.github`.
            (Manager::GithubActions, _) => {
                name.split_once('/').is_some_and(|(owner, repository)| {
                    chars(owner, "-_")
                        && !matches!(repository, "." | "..")
                        && chars(repository.trim_start_matches('.'), "-_.")
                })
            }
            (_, Some(scoped)) => scoped
                .split_once('/')
                .is_some_and(|(scope, n)| chars(scope, "-_.~") && chars(n, "-_.~")),
            (_, None) => chars(name, "-_.~"),
        }
}

#[cfg(test)]
mod names {
    use super::*;

    /// The names stand twice, and a file only one of the two knows would be read in one place and not in the other.
    #[test]
    fn a_distro_lists_the_files_that_may_be_opened() {
        let (_, files) = LIST_SCRIPT.rsplit_once("-type d ").unwrap();
        let mut listed: Vec<&str> = files
            .split("-iname ")
            .skip(1)
            .filter_map(|rest| rest.split_whitespace().next())
            .collect();
        listed.sort_unstable();
        let mut names = FILES.map(|(name, _)| name).to_vec();
        names.push(UV_TOML);
        names.sort_unstable();
        assert_eq!(listed, names);
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    /// Windows would go to the share, and start the distro whose share it is, before steward could refuse it.
    #[test]
    fn a_link_to_a_share_is_seen_before_it_is_followed() {
        let link = |path: &Path| -> Option<PathBuf> {
            let to = match path.to_str()? {
                r"C:\u\share.conf" => r"\\wsl.localhost\Ubuntu\home\x.conf",
                r"C:\u\long" => r"\\?\UNC\server\share",
                r"C:\u\next" => r"D:\files",
                r"D:\files\far" => r"..\u\share",
                r"D:\u\share" => r"\\wsl$\Ubuntu",
                r"C:\u\circle" => r"C:\u\circle",
                _ => return None,
            };
            Some(PathBuf::from(to))
        };
        for (path, leaves) in [
            (r"C:\u\share.conf", true),
            (r"C:\u\long\x.conf", true),
            (r"C:\u\next\far\x.conf", true),
            (r"\\server\share\x.conf", true),
            (r"C:\u\next\x.conf", false),
            (r"C:\u\circle\x.conf", false),
            (r"C:\u\x.conf", false),
            (r"\\?\C:\u\x.conf", false),
        ] {
            assert_eq!(leads_to_share(PathBuf::from(path), link), leaves, "{path}");
        }
    }
}
