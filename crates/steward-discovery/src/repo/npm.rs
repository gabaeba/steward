//! `package-lock.json` (format versions 2 and 3) and `package.json`.

use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value};
use steward_core::repo::{Lock, Manager, Origin, Package, Project, Use, UseKind};

use super::{
    Found, Parsed, Uses, dir_of, each, file_name, join, relative, requirement, too_many_declared,
    too_many_packages, unknown_version,
};

type Object = Map<String, Value>;

/// The sections that make a package a direct one.
pub const SECTIONS: [(&str, UseKind); 3] = [
    ("dependencies", UseKind::Normal),
    ("devDependencies", UseKind::Dev),
    ("optionalDependencies", UseKind::Optional),
];

fn json(text: &str) -> Result<Object, String> {
    serde_json::from_str(text).map_err(|e| format!("not valid JSON (line {})", e.line()))
}

fn manifest(text: &str) -> Result<Object, String> {
    let file = json(text)?;
    let sections = SECTIONS
        .iter()
        .filter_map(|(s, _)| file.get(*s)?.as_object());
    too_many_declared(sections.map(Map::len).sum())?;
    Ok(file)
}

fn lock_file(text: &str) -> Result<(String, Object), String> {
    let mut file = json(text)?;
    let version = file.get("lockfileVersion").and_then(Value::as_u64);
    let version = version.map(|v| v.to_string());
    match (version.as_deref(), file.remove("packages")) {
        (Some("2" | "3"), Some(Value::Object(packages))) => {
            too_many_packages(packages.len())?;
            Ok((version.unwrap_or_default(), packages))
        }
        (Some("1"), _) => Err(unknown_version(
            Some("1"),
            "2 and 3; npm 7 or later writes a newer one",
        )),
        (v, _) => Err(unknown_version(
            v.filter(|v| !matches!(*v, "2" | "3")),
            "2 and 3",
        )),
    }
}

/// Where the address a lock file gives for the package `name` leads. Only an address on
/// registry.npmjs.org that names this very package is public.
pub fn origin(resolved: Option<&Value>, name: &str) -> Origin {
    let address = match resolved {
        None => return Origin::Unnamed,
        Some(v) => v.as_str().unwrap_or_default(),
    };
    if let Some(path) = address.strip_prefix("https://registry.npmjs.org/") {
        let named = path.split_once("/-/").map(|(n, _)| n);
        let named = named.map(|n| n.replace("%2f", "/").replace("%2F", "/"));
        return if named.as_deref() == Some(name) {
            Origin::Public
        } else {
            Origin::Url
        };
    }
    if address.starts_with("git") {
        Origin::Git
    } else if address.starts_with("file:") {
        Origin::Path
    } else if address.starts_with("http") && address.contains("/-/") {
        Origin::Registry
    } else {
        Origin::Url
    }
}

pub fn locks(files: &[(String, Vec<u8>)], covered: &mut HashSet<String>, out: &mut Parsed) {
    for (path, (version, entries)) in each(files, "package-lock.json", out, lock_file) {
        covered.extend(out.attempt(path, |uses| project(path, version, &entries, uses)));
    }
}

fn project(
    path: &str,
    version: String,
    entries: &Object,
    uses: &mut Uses,
) -> Result<Found, String> {
    let dir = dir_of(path);
    let (mut found, mut members, mut bad) = (Vec::new(), Vec::new(), 0);
    // Where each package is in `found`, by its key.
    let mut at: HashMap<&str, usize> = HashMap::new();
    for (key, entry) in entries {
        let below = key.trim_start_matches("../");
        if !matches!(key.as_str(), "" | "..") && !relative(below) {
            bad += 1;
            continue;
        }
        let field = |name: &str| entry.get(name).and_then(Value::as_str);
        // What a link leads to has an entry of its own.
        if entry.get("link").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        let installed = key
            .rsplit_once("node_modules/")
            .filter(|(before, _)| before.is_empty() || before.ends_with('/'));
        let outside = key == ".." || key.starts_with("../");
        if installed.is_none() && !outside {
            members.extend(join(dir, key).map(|d| (key.as_str(), d)));
            continue;
        }
        let folder = installed.map_or(file_name(key), |(_, folder)| folder);
        let name = field("name").unwrap_or(folder);
        let bundled = entry.get("inBundle").and_then(Value::as_bool) == Some(true);
        let origin = if installed.is_none() {
            Origin::Path
        } else if bundled {
            Origin::Unnamed
        } else {
            origin(entry.get("resolved"), name)
        };
        at.insert(key, found.len());
        found.push(Package {
            name: name.to_string(),
            version: field("version").map(String::from),
            origin,
            used_by: Vec::new(),
        });
    }
    for (key, member) in &members {
        for (section, kind) in SECTIONS {
            let declared = entries[*key].get(section).and_then(Value::as_object);
            for (name, range) in declared.into_iter().flatten() {
                uses.count(1)?;
                let Some(&i) = installed(entries, key, name).and_then(|k| at.get(k)) else {
                    continue;
                };
                found[i].used_by.push(Use {
                    member: member.clone(),
                    kind,
                    requirement: range.as_str().and_then(requirement),
                });
            }
        }
    }
    let project = Project {
        manager: Manager::Npm,
        dir: dir.to_string(),
        lock: Some(Lock {
            file: path.to_string(),
            version,
        }),
        members: members.into_iter().map(|(_, dir)| dir).collect(),
        packages: Vec::new(),
    };
    Ok((project, found, bad))
}

/// The key of the package that Node finds as `name` from the folder `from`: in its `node_modules`,
/// then in those of each folder above it. A link gives what it leads to.
fn installed<'a>(entries: &'a Object, from: &str, name: &str) -> Option<&'a str> {
    let mut folder = Some(from);
    while let Some(f) = folder {
        let key = match f {
            "" => format!("node_modules/{name}"),
            f => format!("{f}/node_modules/{name}"),
        };
        if let Some((key, entry)) = entries.get_key_value(&key) {
            if entry.get("link").and_then(Value::as_bool) == Some(true) {
                let target = entry.get("resolved").and_then(Value::as_str)?;
                return entries.get_key_value(target).map(|(k, _)| k.as_str());
            }
            return Some(key);
        }
        folder = match f {
            "" => None,
            f => Some(f.rsplit_once('/').map_or("", |(above, _)| above)),
        };
    }
    None
}

/// The projects of the `package.json` files no lock file covers. Nothing here says which registry
/// a package comes from, so none is public.
pub fn manifests(files: &[(String, Vec<u8>)], covered: &HashSet<String>, out: &mut Parsed) {
    for (path, manifest) in each(files, "package.json", out, manifest) {
        let dir = dir_of(path);
        if covered.contains(dir) {
            continue;
        }
        let mut found = Vec::new();
        for (section, kind) in SECTIONS {
            let declared = manifest.get(section).and_then(Value::as_object);
            for (name, range) in declared.into_iter().flatten() {
                let range = range.as_str().unwrap_or_default();
                let (name, origin) = declared_origin(name, range);
                found.push(Package {
                    name: name.to_string(),
                    version: None,
                    origin,
                    used_by: vec![Use {
                        member: dir.to_string(),
                        kind,
                        requirement: requirement(range),
                    }],
                });
            }
        }
        if found.is_empty() {
            continue;
        }
        let project = Project {
            manager: Manager::Npm,
            dir: dir.to_string(),
            lock: None,
            members: vec![dir.to_string()],
            packages: Vec::new(),
        };
        out.attempt(path, |uses| {
            uses.count(found.len())?;
            Ok((project, found, 0))
        });
    }
}

/// The real name of a declared package and where its range says it comes from.
fn declared_origin<'a>(name: &'a str, range: &'a str) -> (&'a str, Origin) {
    if let Some(real) = range.strip_prefix("npm:") {
        let end = real.char_indices().skip(1).find(|(_, c)| *c == '@');
        return (end.map_or(real, |(i, _)| &real[..i]), Origin::Unnamed);
    }
    let starts = |prefixes: &[&str]| prefixes.iter().any(|p| range.starts_with(p));
    let origin = if starts(&["file:", "link:", "workspace:", "portal:", ".", "/", "~/"]) {
        Origin::Path
    } else if starts(&["git", "bitbucket:", "gist:", "ssh:"]) {
        Origin::Git
    } else if range.starts_with("catalog:") {
        Origin::Unnamed
    } else if range.contains([':', '\\']) {
        Origin::Url
    } else if range.contains('/') {
        Origin::Git
    } else {
        Origin::Unnamed
    };
    (name, origin)
}
