//! `yarn.lock`: the format of Yarn 1, which only looks like YAML, and the YAML of Yarn 2 to 4.
//!
//! Yarn 1 writes the address of each package. The later ones write `name@npm:1.2.3`, which stands for
//! whatever registry `.yarnrc.yml` names. steward never opens that file, since it can hold a token.

use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value};
use steward_core::repo::{Lock, Manager, Origin, Package, Project, Use, UseKind, scope};
use steward_core::version::{Scheme, compare};

use super::npm::{self, Manifests};
use super::{
    Found, Parsed, Uses, dir_of, each, join, relative, requirement, too_many_packages,
    unknown_version, yaml,
};

const READS: &str = "1 and 4 to 10, which Yarn 1 to 4 write";
/// Yarn's own registry is another name of npm's.
/// <https://github.com/yarnpkg/berry/blob/master/packages/plugin-npm/sources/npmHttpUtils.ts>
const HOSTS: [&str; 2] = ["registry.yarnpkg.com", "registry.npmjs.org"];

enum LockFile<'a> {
    Classic(Vec<Entry<'a>>),
    /// The version of its format, and everything in it.
    Later(String, Map<String, Value>),
}

/// An entry of Yarn 1.
#[derive(Default)]
struct Entry<'a> {
    /// What it was asked for as, `name@range`.
    patterns: Vec<String>,
    version: Option<String>,
    resolved: Option<String>,
    /// `name@range` of what it needs.
    needs: Vec<String>,
    /// The block its lines are in.
    block: Option<&'a str>,
}

fn lock_file(text: &str) -> Result<LockFile<'_>, String> {
    let mut comments = text
        .lines()
        .map(str::trim)
        .take_while(|l| l.is_empty() || l.starts_with('#'));
    if let Some(version) = comments.find_map(|l| l.strip_prefix("# yarn lockfile v")) {
        return match version {
            "1" => Ok(LockFile::Classic(classic(text)?)),
            v => Err(unknown_version(Some(v), READS)),
        };
    }
    let Value::Object(file) = yaml::last_document(text)? else {
        return Err(unknown_version(None, READS));
    };
    let version = file.get("__metadata").and_then(|m| m.get("version"));
    match version.and_then(Value::as_str) {
        // Yarn 6 writes JSON, which is YAML too, with another shape and a higher number.
        Some(v) if matches!(v.parse(), Ok(4..=10)) => {
            too_many_packages(file.len())?;
            Ok(LockFile::Later(v.to_string(), file))
        }
        v => Err(unknown_version(v, READS)),
    }
}

// ---------------------------------------------------------------- Yarn 1

/// As `stringify` of Yarn 1 writes it: two spaces a level, and quotes as in JSON.
fn classic(text: &str) -> Result<Vec<Entry<'_>>, String> {
    let mut out: Vec<Entry> = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let bad = || format!("not a file Yarn 1 would write (line {})", n + 1);
        let content = line.trim_start_matches(' ');
        if content.is_empty() || content.starts_with('#') {
            continue;
        }
        let level = line.len() - content.len();
        let content = content.trim_end();
        if level == 0 {
            let patterns = patterns(content).ok_or_else(bad)?;
            out.push(Entry {
                patterns,
                ..Entry::default()
            });
            too_many_packages(out.len())?;
            continue;
        }
        let entry = out.last_mut().ok_or_else(bad)?;
        let field = |content: &str| {
            let (name, rest) = word(content)?;
            let (value, rest) = word(rest.strip_prefix(' ')?)?;
            rest.is_empty().then_some((name, value))
        };
        match level {
            2 => {
                entry.block = content.strip_suffix(':').filter(|b| !b.contains(' '));
                if entry.block.is_some() {
                    continue;
                }
                let (name, value) = field(content).ok_or_else(bad)?;
                match name.as_str() {
                    "version" => entry.version = Some(value),
                    "resolved" => entry.resolved = Some(value),
                    _ => {}
                }
            }
            4 => {
                let block = entry.block.ok_or_else(bad)?;
                let (name, range) = field(content).ok_or_else(bad)?;
                if matches!(block, "dependencies" | "optionalDependencies") {
                    entry.needs.push(format!("{name}@{range}"));
                }
            }
            _ => return Err(bad()),
        }
    }
    Ok(out)
}

/// `a@^1, "b@^2 || 3":`
fn patterns(line: &str) -> Option<Vec<String>> {
    let mut out = Vec::new();
    let mut rest = line;
    loop {
        let (pattern, more) = word(rest)?;
        out.push(pattern);
        if more == ":" {
            return Some(out);
        }
        rest = more.strip_prefix(", ")?;
    }
}

/// The first word of a line, in quotes or not, and what follows.
fn word(line: &str) -> Option<(String, &str)> {
    if !line.starts_with('"') {
        let end = line.find([' ', ',', ':']).unwrap_or(line.len());
        return (end > 0).then(|| (line[..end].to_string(), &line[end..]));
    }
    let mut escaped = false;
    let end = line[1..].find(|c| {
        let ends = c == '"' && !escaped;
        escaped = c == '\\' && !escaped;
        ends
    })? + 2;
    Some((serde_json::from_str(&line[..end]).ok()?, &line[end..]))
}

/// The name in `name@range`, and the range. Without one the range is empty.
fn split(pattern: &str) -> (&str, &str) {
    let at = pattern.char_indices().skip(1).find(|(_, c)| *c == '@');
    at.map_or((pattern, ""), |(i, _)| (&pattern[..i], &pattern[i + 1..]))
}

/// The real name of an entry's package and where it is from. `None` when its patterns mean several packages.
fn classic_origin(entry: &Entry) -> Option<(String, Origin)> {
    let mut asked = entry.patterns.iter().map(|p| {
        let (name, range) = split(p);
        npm::declared_origin(name, range)
    });
    let (name, mut origin) = asked.next()?;
    for (other, from) in asked {
        if other != name {
            return None;
        }
        if origin == Origin::Unnamed {
            origin = from;
        }
    }
    // Only where the project asks a registry does the address say which one it was. An offline mirror
    // writes the name of a file.
    if origin == Origin::Unnamed
        && let Some(address) = entry.resolved.as_deref().filter(|a| a.contains("://"))
    {
        origin = npm::address_origin(address, name, &HOSTS);
    }
    Some((name.to_string(), origin))
}

/// The folders of the project's own packages: that of the lock file, and those of its workspaces.
fn classic_members(dir: &str, manifests: &Manifests) -> Vec<String> {
    let Some(top) = manifests.get(dir) else {
        return Vec::new();
    };
    let workspaces = top.get("workspaces");
    let globs = workspaces.and_then(|w| w.get("packages")).or(workspaces);
    let globs: Vec<&str> = globs
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let below = manifests.keys().filter(|d| {
        let path = match dir {
            "." => Some(**d),
            dir => d.strip_prefix(dir).and_then(|d| d.strip_prefix('/')),
        };
        path.is_some_and(|path| {
            let hit = |glob: &str| {
                let glob = glob.trim_start_matches("./").trim_end_matches('/');
                matches(&glob.split('/').collect::<Vec<_>>(), path)
            };
            let not = |glob: &&&str| glob.strip_prefix('!').is_some_and(hit);
            globs.iter().any(|g| hit(g)) && !globs.iter().any(|g| not(&g))
        })
    });
    let mut out: Vec<String> = below.map(|d| d.to_string()).collect();
    out.push(dir.to_string());
    out
}

/// Whether a workspace's pattern means the folder `path`: `*` for a part or some of its characters, `**` for any
/// number of parts.
fn matches(glob: &[&str], path: &str) -> bool {
    let parts: Vec<&str> = path.split('/').collect();
    // Which parts can come next, after each part of the pattern.
    let mut at: HashSet<usize> = HashSet::from([0]);
    for g in glob {
        at = match *g {
            "**" => {
                let first = at.iter().min();
                first.map_or(HashSet::new(), |i| (*i..=parts.len()).collect())
            }
            g => at
                .into_iter()
                .filter(|i| parts.get(*i).is_some_and(|p| part_matches(g, p)))
                .map(|i| i + 1)
                .collect(),
        };
    }
    at.contains(&parts.len())
}

fn part_matches(glob: &str, part: &str) -> bool {
    let Some((start, rest)) = glob.split_once('*') else {
        return glob == part;
    };
    let Some(mut left) = part.strip_prefix(start) else {
        return false;
    };
    let mut pieces: Vec<&str> = rest.split('*').collect();
    let end = pieces.pop().unwrap_or_default();
    for piece in pieces {
        let Some(i) = left.find(piece) else {
            return false;
        };
        left = &left[i + piece.len()..];
    }
    left.ends_with(end)
}

/// What a project's `resolutions` ask for in the place of something else: `a/**/b: 1.2.3` for `b@1.2.3`.
fn resolutions(manifest: &Map<String, Value>) -> impl Iterator<Item = String> {
    let all = manifest.get("resolutions").and_then(Value::as_object);
    all.into_iter().flatten().filter_map(|(path, range)| {
        let mut parts = path.rsplit('/');
        let name = parts.next()?;
        let name = match parts.next().filter(|p| p.starts_with('@')) {
            Some(scope) => format!("{scope}/{name}"),
            None => name.to_string(),
        };
        Some(format!("{name}@{}", range.as_str()?))
    })
}

/// Yarn 1's project, and whether someone steward did not read asks for something.
fn classic_project(
    path: &str,
    entries: &[Entry],
    manifests: &Manifests,
    uses: &mut Uses,
) -> Result<(Found, bool), String> {
    let dir = dir_of(path);
    let (mut found, mut bad) = (Vec::new(), 0);
    let mut at: HashMap<&str, usize> = HashMap::new();
    for entry in entries {
        let Some((name, origin)) = classic_origin(entry) else {
            bad += 1;
            continue;
        };
        at.extend(entry.patterns.iter().map(|p| (p.as_str(), found.len())));
        found.push(Package {
            name,
            version: entry.version.clone(),
            origin,
            used_by: Vec::new(),
        });
    }
    let members = classic_members(dir, manifests);
    let needs = entries.iter().flat_map(|e| &e.needs);
    let mut asked: HashSet<String> = needs.cloned().collect();
    for member in &members {
        let Some(manifest) = manifests.get(member.as_str()) else {
            continue;
        };
        asked.extend(resolutions(manifest));
        for (section, kind) in npm::SECTIONS {
            let declared = manifest.get(section).and_then(Value::as_object);
            for (name, range) in declared.into_iter().flatten() {
                uses.count(1)?;
                let range = range.as_str().unwrap_or_default();
                let pattern = format!("{name}@{range}");
                if let Some(&i) = at.get(pattern.as_str()) {
                    found[i].used_by.push(Use {
                        member: member.clone(),
                        kind,
                        requirement: requirement(range),
                    });
                }
                asked.insert(pattern);
            }
        }
    }
    // The file does not name its members. One that was not read shows by what only it asks for.
    let mut patterns = entries.iter().flat_map(|e| &e.patterns);
    let others = bad > 0 || patterns.any(|p| !asked.contains(p));
    let local = found.iter().any(|p| p.origin == Origin::Path);
    let project = Project {
        manager: Manager::YarnClassic,
        dir: dir.to_string(),
        lock: Some(Lock {
            file: path.to_string(),
            version: "1".into(),
        }),
        members,
        packages: Vec::new(),
        covers_others: others || local,
        unread: Vec::new(),
    };
    Ok(((project, found, bad), others))
}

// ---------------------------------------------------------------- Yarn 2 and later

/// What the `resolution` of an entry says.
struct Resolved {
    name: String,
    version: Option<String>,
    from: From,
}

enum From {
    /// A folder of the project, relative to the lock file's.
    Workspace(String),
    Package(Origin),
    /// Another registry, by the start of its addresses.
    Registry(String),
}

/// Reads `name@reference`. Only `npm:` with a version and nothing behind it is a package of the registry
/// that is set. `None`: not a form Yarn writes.
fn resolved(resolution: &str) -> Option<Resolved> {
    let (name, reference) = split(resolution);
    let (kind, rest) = reference.split_once(':').unwrap_or(("", reference));
    let of = |from: From, version: Option<&str>| {
        Some(Resolved {
            name: name.to_string(),
            version: version.map(String::from),
            from,
        })
    };
    match kind {
        "workspace" => of(From::Workspace(rest.to_string()), None),
        // The package it patches, which can have an entry of its own.
        "patch" => {
            let inner = decoded(rest.split('#').next()?);
            // Yarn patches a patched one by naming it once more.
            (!inner.contains("@patch:")).then(|| resolved(&inner))?
        }
        "npm" => {
            let (version, bound) = rest.split_once("::").unwrap_or((rest, ""));
            compare(Scheme::Semver, version, version)?;
            if bound.is_empty() && !rest.contains("::") {
                return of(From::Package(Origin::Unnamed), Some(version));
            }
            let address = bound
                .split('&')
                .find_map(|b| b.strip_prefix("__archiveUrl="))
                .map(decoded)
                .unwrap_or_default();
            match npm::address_origin(&address, name, &HOSTS) {
                Origin::Registry => of(
                    From::Registry(npm::registry_of(&address, name)),
                    Some(version),
                ),
                // An address steward cannot place says nothing for the package.
                _ => of(From::Package(Origin::Url), Some(version)),
            }
        }
        "link" | "portal" | "file" | "exec" => of(From::Package(Origin::Path), None),
        _ if kind.starts_with("git") || reference.contains("#commit=") => {
            of(From::Package(Origin::Git), None)
        }
        _ => of(From::Package(Origin::Url), None),
    }
}

/// Without the percent signs an address is written with inside another.
fn decoded(text: &str) -> String {
    let (mut out, bytes, mut i) = (Vec::new(), text.as_bytes(), 0);
    while i < bytes.len() {
        let hex = bytes.get(i + 1..i + 3).filter(|_| bytes[i] == b'%');
        let hex = hex.and_then(|h| std::str::from_utf8(h).ok());
        let byte = hex.and_then(|h| u8::from_str_radix(h, 16).ok());
        out.push(byte.unwrap_or(bytes[i]));
        i += if byte.is_some() { 3 } else { 1 };
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// What the key of an entry in the file of Yarn 2 and later leads to.
enum Target {
    Package(usize),
    Member,
}

fn later_project(
    path: &str,
    version: &str,
    file: &Map<String, Value>,
    manifests: &Manifests,
    uses: &mut Uses,
) -> Result<Found, String> {
    let dir = dir_of(path);
    let (mut found, mut members, mut bad, mut outside) = (Vec::new(), Vec::new(), 0, false);
    let mut at: HashMap<&str, Target> = HashMap::new();
    for (key, entry) in file.iter().filter(|(key, _)| *key != "__metadata") {
        let Some(what) = entry_resolution(entry) else {
            bad += 1;
            continue;
        };
        let descriptors = key.split(',').map(str::trim);
        let origin = match what.from {
            From::Workspace(to) => {
                match folder(dir, &to) {
                    Some(member) => members.push((member, entry)),
                    None => outside = true,
                }
                at.extend(descriptors.map(|d| (d, Target::Member)));
                continue;
            }
            From::Registry(_) => Origin::Registry,
            From::Package(origin) => origin,
        };
        at.extend(descriptors.map(|d| (d, Target::Package(found.len()))));
        let own = entry.get("version").and_then(Value::as_str);
        found.push(Package {
            name: what.name,
            version: what.version.or(own.map(String::from)),
            origin,
            used_by: Vec::new(),
        });
    }
    for (member, entry) in &members {
        let needs = entry.get("dependencies").and_then(Value::as_object);
        for (name, range) in needs.into_iter().flatten() {
            uses.count(1)?;
            let range = range.as_str().unwrap_or_default();
            // Up to format 6 the keys have `npm:` and what a package needs has not.
            let target = at.get(format!("{name}@{range}").as_str());
            let target = target.or_else(|| at.get(format!("{name}@npm:{range}").as_str()));
            let Some(Target::Package(i)) = target else {
                continue;
            };
            found[*i].used_by.push(Use {
                member: member.clone(),
                kind: kind(manifests, member, name),
                requirement: requirement(range.strip_prefix("npm:").unwrap_or(range)),
            });
        }
    }
    let members: Vec<String> = members.into_iter().map(|(member, _)| member).collect();
    let local = found.iter().any(|p| p.origin == Origin::Path);
    let project = Project {
        manager: Manager::Yarn,
        dir: dir.to_string(),
        lock: Some(Lock {
            file: path.to_string(),
            version: version.to_string(),
        }),
        unread: members.clone(),
        members,
        packages: Vec::new(),
        covers_others: outside || local || bad > 0,
    };
    Ok((project, found, bad))
}

fn entry_resolution(entry: &Value) -> Option<Resolved> {
    resolved(entry.get("resolution")?.as_str()?)
}

/// A folder of a workspace below the lock file's, when it is one steward accepts.
fn folder(dir: &str, to: &str) -> Option<String> {
    (to == "." || relative(to)).then(|| join(dir, to))?
}

/// The lock file puts what a member needs together. Its `package.json` says for what.
fn kind(manifests: &Manifests, member: &str, name: &str) -> UseKind {
    let manifest = manifests.get(member);
    let has = |section: &str| {
        let declared = manifest.and_then(|m| m.get(section));
        declared.is_some_and(|d| d.get(name).is_some())
    };
    let sections = npm::SECTIONS.into_iter();
    sections
        .rev()
        .find(|(section, _)| has(section))
        .map_or(UseKind::Normal, |(_, kind)| kind)
}

pub fn locks(
    files: &[(String, Vec<u8>)],
    manifests: &Manifests,
    covered: &mut HashSet<String>,
    out: &mut Parsed,
) {
    for (path, file) in each(files, "yarn.lock", out, lock_file) {
        match file {
            LockFile::Classic(entries) => {
                let packages = entries.iter().filter_map(|entry| {
                    let (name, origin) = classic_origin(entry)?;
                    let address = entry.resolved.clone().unwrap_or_default();
                    let registry = npm::registry_of(&address, &name);
                    Some((name, origin, registry))
                });
                keep_scopes(packages.collect(), out);
                let mut unread = false;
                covered.extend(out.attempt(path, |uses| {
                    let (found, others) = classic_project(path, &entries, manifests, uses)?;
                    unread = others;
                    Ok(found)
                }));
                out.scopes_unknown |= unread;
            }
            LockFile::Later(version, file) => {
                let mut packages = Vec::new();
                for entry in file.values() {
                    let Some(what) = entry_resolution(entry) else {
                        continue;
                    };
                    match what.from {
                        // As good as a local folder: its name is one of the repository's own.
                        From::Workspace(_) => {
                            packages.push((what.name, Origin::Path, String::new()))
                        }
                        From::Registry(r) => packages.push((what.name, Origin::Registry, r)),
                        From::Package(o) => packages.push((what.name, o, String::new())),
                    }
                }
                keep_scopes(packages, out);
                covered.extend(out.attempt(path, |uses| {
                    later_project(path, &version, &file, manifests, uses)
                }));
            }
        }
    }
}

/// The scopes of packages from local folders and other registries, given with their origin and registry.
fn keep_scopes(packages: Vec<(String, Origin, String)>, out: &mut Parsed) {
    let mut foreign = Vec::new();
    for (name, origin, registry) in &packages {
        match origin {
            Origin::Path => out.scopes.extend(scope(name).map(str::to_lowercase)),
            Origin::Registry => foreign.push((name.as_str(), registry.clone())),
            _ => {}
        }
    }
    let (own, unknown) = npm::foreign_scopes(&foreign);
    out.scopes.extend(own);
    out.scopes_unknown |= unknown;
}
