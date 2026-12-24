//! `go.mod` and `go.work`. Read as Go's own lexer does (`golang.org/x/mod/modfile`): one statement in a line,
//! and lines between brackets that share their first word.
//!
//! No file of Go's says whether a module is public, so none is ever [`Origin::Public`]. `go.sum` is not read:
//! it lists versions that are not used and says nothing about that either.

use std::collections::{BTreeSet, HashMap, HashSet};

use steward_core::repo::{
    LeftOut, Lock, Manager, Origin, Package, Project, Use, UseKind, module_owner,
};
use steward_core::version::{Scheme, compare};

use super::{
    Parsed, dir_of, each, join, plain_range, relative, too_many_declared, too_many_packages,
    valid_name,
};

/// As `valid_name` has it.
const LONGEST: usize = 214;
/// Of a requirement with the versions it rules out.
const LONGEST_RANGE: usize = 300;
/// From this version of Go on, `go.mod` lists everything that is needed, not only what the project asks for.
/// <https://go.dev/ref/mod#graph-pruning>
const LISTS_ALL: u32 = 17;
/// What Go assumes when `go.mod` names no version.
const UNNAMED_GO: &str = "1.16";
pub const LISTS_NOT_ALL: &str =
    "what only other modules need, which a go.mod for a Go before 1.17 does not list completely";

#[derive(Default)]
struct Statements {
    module: Option<String>,
    go: Option<String>,
    require: Vec<Require>,
    /// Versions the project never uses.
    exclude: Vec<(String, String)>,
    replace: Vec<Replace>,
    tool: Vec<String>,
    /// Only in `go.work`: the folders of its modules.
    uses: Vec<String>,
}

struct Require {
    module: String,
    version: String,
    /// Only other modules need it.
    indirect: bool,
}

struct Replace {
    module: String,
    /// `None`: whatever version is required.
    version: Option<String>,
    /// The folder that stands in for it. `None`: another module.
    folder: Option<String>,
}

/// The words a line of each file can start with. Go refuses a file with another one.
const GO_MOD: [&str; 10] = [
    "module",
    "go",
    "toolchain",
    "godebug",
    "require",
    "exclude",
    "replace",
    "retract",
    "tool",
    "ignore",
];
const GO_WORK: [&str; 5] = ["go", "toolchain", "godebug", "use", "replace"];

fn module(text: &str) -> Result<Statements, String> {
    let file = statements(text, &GO_MOD)?;
    too_many_packages(file.require.len())?;
    too_many_declared(file.exclude.len())?;
    too_many_declared(file.replace.len())?;
    match file.module {
        Some(_) => Ok(file),
        None => Err("no module is named".into()),
    }
}

fn workspace(text: &str) -> Result<Statements, String> {
    let file = statements(text, &GO_WORK)?;
    too_many_declared(file.replace.len())?;
    Ok(file)
}

fn statements(text: &str, first_words: &[&str]) -> Result<Statements, String> {
    let mut out = Statements::default();
    // The word the lines between two brackets share.
    let mut block: Option<String> = None;
    for (n, line) in text.lines().enumerate() {
        let bad = || format!("not a file Go would read (line {})", n + 1);
        let (mut words, comment) = words(line).ok_or_else(bad)?;
        match (&block, words.as_slice()) {
            (_, []) => continue,
            (None, [_, start, end]) if start == "(" && end == ")" => continue,
            (Some(_), [end]) if end == ")" => {
                block = None;
                continue;
            }
            (None, [_, start]) if start == "(" => {
                block = words.into_iter().next();
                continue;
            }
            (Some(first), _) => words.insert(0, first.clone()),
            (None, _) => {}
        }
        let words: Vec<&str> = words.iter().map(String::as_str).collect();
        if !first_words.contains(&words[0]) {
            return Err(bad());
        }
        match words[..] {
            // Two of them are what a merge leaves behind, and nobody can say which one counts.
            ["module", path] if out.module.is_none() => out.module = Some(path.into()),
            ["go", version] if out.go.is_none() => out.go = Some(version.into()),
            ["require", module, version] => out.require.push(Require {
                module: module.into(),
                version: version.into(),
                indirect: is_indirect(comment),
            }),
            ["replace", module, "=>", ref to @ ..] => out
                .replace
                .push(replacement(module, None, to).ok_or_else(bad)?),
            ["replace", module, version, "=>", ref to @ ..] => {
                let new = replacement(module, Some(version), to);
                out.replace.push(new.ok_or_else(bad)?);
            }
            ["tool", package] => out.tool.push(package.into()),
            ["use", folder] => out.uses.push(folder.into()),
            ["exclude", module, version] => out.exclude.push((module.into(), version.into())),
            // These decide nothing here.
            ["retract" | "toolchain" | "godebug" | "ignore", ..] => {}
            _ => return Err(bad()),
        }
    }
    match block {
        Some(_) => Err("not a file Go would read: a bracket stays open".into()),
        None => Ok(out),
    }
}

fn replacement(module: &str, version: Option<&str>, to: &[&str]) -> Option<Replace> {
    let folder = match to {
        [folder] => Some(folder.to_string()),
        [_, _] => None,
        _ => return None,
    };
    Some(Replace {
        module: module.into(),
        version: version.map(String::from),
        folder,
    })
}

/// The words of a line and the comment behind them. `None` when Go could not read it.
fn words(line: &str) -> Option<(Vec<String>, &str)> {
    let mut out = Vec::new();
    let mut rest = line;
    loop {
        rest = rest.trim_start_matches([' ', '\t', '\r']);
        let first = match rest.chars().next() {
            None => return Some((out, "")),
            Some(c) => c,
        };
        if let Some(comment) = rest.strip_prefix("//") {
            return Some((out, comment));
        }
        let end = match first {
            '(' | ')' | '[' | ']' | '{' | '}' | ',' => 1,
            '"' => {
                let mut escaped = false;
                let end = rest[1..].find(|c| {
                    let ends = c == '"' && !escaped;
                    escaped = c == '\\' && !escaped;
                    ends
                })? + 2;
                // Its escapes are those of JSON as far as a path or a version can need one.
                out.push(serde_json::from_str(&rest[..end]).ok()?);
                rest = &rest[end..];
                continue;
            }
            _ => {
                let ends = |c: char| c.is_whitespace() || "()[]{},".contains(c);
                let word = &rest[..rest.find(ends).unwrap_or(rest.len())];
                word.find("//").unwrap_or(word.len())
            }
        };
        let word = &rest[..end];
        // Go's reference has names in backticks, and its parser refuses them.
        let odd = |c: char| c.is_control() || c == '`' || c == '"';
        if word.is_empty() || word.contains("/*") || word.contains(odd) {
            return None;
        }
        out.push(word.to_string());
        rest = &rest[end..];
    }
}

/// `// indirect`, alone or before `;` and more, as Go reads it.
fn is_indirect(comment: &str) -> bool {
    let mut words = comment.split_whitespace();
    match (words.next(), words.next()) {
        (Some("indirect"), None) => true,
        (Some("indirect;"), more) => more.is_some(),
        _ => false,
    }
}

/// A folder named in a file of `dir`: where it is below the repository, `None` when it is elsewhere.
fn folder(dir: &str, to: &str) -> Option<String> {
    let to = to.replace('\\', "/");
    if to.starts_with('/') || to.contains(':') {
        return None;
    }
    join(dir, &to).filter(|d| d == "." || relative(d))
}

pub fn modules(files: &[(String, Vec<u8>)], out: &mut Parsed) {
    let modules = each(files, "go.mod", out, module);
    let works = each(files, "go.work", out, workspace);
    for (path, file) in &modules {
        out.manifests.insert(("go.mod", dir_of(path).to_string()));
        let name = file.module.as_deref().unwrap_or_default();
        out.own_module(name);
    }
    // A workspace's modules are built together, so what one of them replaces is replaced in all. Which
    // version that is about can be another one there, so none is looked at.
    let mut together: HashSet<String> = HashSet::new();
    for (path, file) in &works {
        for to in &file.uses {
            match folder(dir_of(path), to) {
                Some(dir) if out.manifests.contains(&("go.mod", dir.clone())) => {
                    together.insert(dir);
                }
                // Any required module can be the one in that folder.
                _ => out.module_owners_unknown = true,
            }
        }
    }
    let mut shared = Shared::default();
    let of_workspaces = modules
        .iter()
        .filter(|(path, _)| together.contains(dir_of(path)));
    for (path, file) in of_workspaces.chain(&works) {
        let replaced = file.replace.iter();
        let replaced = replaced.map(|r| (r.module.as_str(), r.folder.is_some()));
        shared.replaced.extend(replaced);
        for (module, version) in &file.exclude {
            shared.excluded.entry(module).or_default().push(version);
        }
        shared.folders.add(path, file, &out.manifests);
    }
    for (path, file) in &modules {
        for r in file.replace.iter().filter(|r| r.folder.is_some()) {
            out.own_module(&r.module);
        }
        let shared = together.contains(dir_of(path)).then_some(&shared);
        if !file.require.is_empty() && !lists_all(file.go.as_deref()) {
            out.left_out.push(LeftOut::new(*path, LISTS_NOT_ALL));
        }
        let mut folders = Folders::default();
        folders.add(path, file, &out.manifests);
        out.attempt(path, |uses| {
            uses.count(file.require.len())?;
            uses.count(shared.map_or(0, |s| s.folders.unread.len()))?;
            Ok(project(path, file, folders, shared))
        });
    }
    for (_, file) in &works {
        for r in file.replace.iter().filter(|r| r.folder.is_some()) {
            out.own_module(&r.module);
        }
    }
}

/// What the modules of workspaces have in common.
#[derive(Default)]
struct Shared<'a> {
    /// The modules that are replaced, and whether by a folder.
    replaced: HashMap<&'a str, bool>,
    excluded: HashMap<&'a str, Vec<&'a str>>,
    folders: Folders,
}

/// The folders that stand in the place of modules and whose own needs steward does not know.
#[derive(Default)]
struct Folders {
    /// Those in the repository whose `go.mod` was not read.
    unread: BTreeSet<String>,
    outside: bool,
}

impl Folders {
    fn add(&mut self, path: &str, file: &Statements, read: &HashSet<(&'static str, String)>) {
        for to in file.replace.iter().filter_map(|r| r.folder.as_deref()) {
            match folder(dir_of(path), to) {
                Some(dir) if read.contains(&("go.mod", dir.clone())) => {}
                Some(dir) => {
                    self.unread.insert(dir);
                }
                None => self.outside = true,
            }
        }
    }
}

/// `shared`: of the workspace it is in.
fn project(
    path: &str,
    file: &Statements,
    mut folders: Folders,
    shared: Option<&Shared>,
) -> (Project, Vec<Package>, usize) {
    let dir = dir_of(path);
    // By module and version. An empty version is any.
    let mut replaced: HashMap<(&str, &str), bool> = HashMap::new();
    for r in &file.replace {
        let version = r.version.as_deref().unwrap_or_default();
        replaced.insert((&r.module, version), r.folder.is_some());
    }
    let at: HashMap<&str, usize> = file
        .require
        .iter()
        .enumerate()
        .map(|(i, r)| (r.module.as_str(), i))
        .collect();
    // The module a tool is in has the longest path the tool's begins with.
    let tools: HashSet<usize> = file
        .tool
        .iter()
        .filter_map(|tool| {
            let ends = tool.match_indices('/').map(|(i, _)| i);
            // No module has a longer name, and trying them all would take a hostile file minutes.
            let ends = ends.chain([tool.len()]).take_while(|end| *end <= LONGEST);
            let found = ends.filter_map(|end| at.get(&tool[..end]).copied());
            found.last()
        })
        .collect();
    let mut excluded: HashMap<&str, Vec<&str>> = HashMap::new();
    for (module, version) in &file.exclude {
        excluded.entry(module).or_default().push(version);
    }
    let excluded = shared.map_or(&excluded, |s| &s.excluded);
    let mut found = Vec::new();
    for (i, r) in file.require.iter().enumerate() {
        let name = r.module.as_str();
        let exactly = replaced.get(&(name, r.version.as_str()));
        let by_folder = exactly
            .or_else(|| replaced.get(&(name, "")))
            .copied()
            .or_else(|| shared?.replaced.get(name).copied());
        let origin = match by_folder {
            None => Origin::Unnamed,
            Some(true) => Origin::Path,
            Some(false) => Origin::Replaced,
        };
        let kind = match r.indirect {
            false => Some(UseKind::Normal),
            true => tools.contains(&i).then_some(UseKind::Dev),
        };
        // Older ones are not enough anyway.
        let ruled_out = excluded.get(name).into_iter().flatten();
        let ruled_out = ruled_out
            .filter(|v| compare(Scheme::Go, v, &r.version).is_none_or(std::cmp::Ordering::is_gt));
        let mut wants = format!(">={}", r.version);
        for version in ruled_out {
            wants.push_str(&format!(", !={version}"));
            if wants.len() > LONGEST_RANGE {
                break;
            }
        }
        found.push(Package {
            name: name.to_string(),
            // What is built of a replaced one is another version.
            version: by_folder.is_none().then(|| r.version.clone()),
            origin,
            used_by: kind
                .map(|kind| Use {
                    member: dir.to_string(),
                    kind,
                    requirement: by_folder
                        .is_none()
                        .then(|| plain_range(&wants, LONGEST_RANGE))
                        .flatten(),
                })
                .into_iter()
                .collect(),
        });
    }
    if let Some(shared) = shared {
        folders.unread.extend(shared.folders.unread.iter().cloned());
        folders.outside |= shared.folders.outside;
    }
    let project = Project {
        manager: Manager::Go,
        dir: dir.to_string(),
        lock: Some(Lock {
            file: path.to_string(),
            version: file
                .go
                .clone()
                .filter(|v| go_version(v).is_some())
                .unwrap_or_else(|| UNNAMED_GO.into()),
        }),
        members: vec![dir.to_string()],
        packages: Vec::new(),
        covers_others: folders.outside,
        unread: folders.unread.into_iter().collect(),
    };
    (project, found, 0)
}

/// The second number of a version of Go, `26` of `1.26.5` or `1.26rc1`.
fn go_version(version: &str) -> Option<u32> {
    let known = |c: char| c.is_ascii_alphanumeric() || c == '.' || c == '-';
    let rest = version
        .strip_prefix("1.")
        .filter(|r| r.len() <= 20 && r.chars().all(known))?;
    let end = rest
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(rest.len());
    rest[..end].parse().ok()
}

fn lists_all(go: Option<&str>) -> bool {
    go_version(go.unwrap_or(UNNAMED_GO)).is_some_and(|n| n >= LISTS_ALL)
}

impl Parsed {
    /// Keeps the owner of a module that is the repository's own, or in a folder beside it.
    fn own_module(&mut self, module: &str) {
        match module_owner(module) {
            Some(owner) if valid_name(Manager::Go, module) => {
                self.scopes.insert(owner.to_lowercase());
            }
            // It has one, and steward cannot tell which.
            Some(_) => self.module_owners_unknown = true,
            None => {}
        }
    }
}
