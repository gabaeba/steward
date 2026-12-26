//! `pnpm-lock.yaml`, format version 9.

use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value};
use steward_core::repo::{Lock, Manager, Origin, Package, Project, Use, scope};
use steward_core::version::{Scheme, compare};

use super::{
    Found, Parsed, Uses, dir_of, each, join, npm, relative, requirement, too_many_packages,
    unknown_version, yaml,
};

/// The project's document is the last: pnpm can write one about itself before it.
fn lock_file(text: &str) -> Result<(String, Value), String> {
    let file = yaml::last_document(text)?;
    let version = file.get("lockfileVersion").and_then(Value::as_str);
    match version {
        Some(v) if v == "9" || v.strip_prefix("9.").is_some_and(all_digits) => {
            for section in ["packages", "importers"] {
                too_many_packages(
                    file.get(section)
                        .and_then(Value::as_object)
                        .map_or(0, Map::len),
                )?;
            }
            Ok((v.to_string(), file))
        }
        v => Err(unknown_version(v, "9")),
    }
}

fn all_digits(s: &str) -> bool {
    !s.is_empty() && s.len() <= 5 && s.bytes().all(|b| b.is_ascii_digit())
}

/// The name in a key `name@version`, and where its version starts.
fn split(key: &str) -> Option<(&str, &str)> {
    let at = key.char_indices().skip(1).find(|(_, c)| *c == '@')?.0;
    Some((&key[..at], &key[at + 1..]))
}

/// Without the peers pnpm puts after a version: `1.2.0(react@18.3.1)`.
fn without_peers(version: &str) -> &str {
    version.split('(').next().unwrap_or(version)
}

fn semver(v: &str) -> bool {
    compare(Scheme::Semver, v, v).is_some()
}

/// The registry of the settings that a key's version names, and the version: `work:1.0.0`.
/// `runtime:22.0.0` is a tool.
fn named_registry(version: &str) -> Option<(&str, &str)> {
    version
        .split_once(':')
        .filter(|(r, v)| *r != "runtime" && semver(v))
}

/// Where a package came from and its version, from its key's version part and its entry.
fn origin(name: &str, version: &str, entry: &Value) -> (Origin, Option<String>) {
    let none = Map::new();
    let resolution = entry.get("resolution").and_then(Value::as_object);
    let resolution = resolution.unwrap_or(&none);
    let is =
        |field: &str, value: &str| resolution.get(field).and_then(Value::as_str) == Some(value);
    let plain = semver(version);
    let registry = named_registry(version);
    let origin = if is("gitHosted", "true") || is("type", "git") {
        Origin::Git
    } else if is("type", "directory") || version.starts_with("file:") {
        Origin::Path
    } else if registry.is_some() {
        Origin::Registry
    } else if resolution.contains_key("type") {
        Origin::Url
    } else if let Some(tarball) = resolution.get("tarball") {
        match npm::origin(Some(tarball), name) {
            // A key that is an address was not asked of a registry.
            Origin::Public if !plain => Origin::Url,
            origin => origin,
        }
    } else if plain && resolution.len() == 1 && resolution.contains_key("integrity") {
        Origin::Unnamed
    } else {
        Origin::Url
    };
    let own = entry.get("version").and_then(Value::as_str);
    let version = match registry {
        Some((_, v)) => Some(v),
        None if plain => Some(version),
        None => own,
    };
    (origin, version.map(String::from))
}

pub fn locks(files: &[(String, Vec<u8>)], covered: &mut HashSet<String>, out: &mut Parsed) {
    for (path, (version, file)) in each(files, "pnpm-lock.yaml", out, lock_file) {
        let (scopes, unknown) = own_scopes(dir_of(path), &file);
        out.scopes.extend(scopes);
        if let Some(all) = file.get("overrides") {
            npm::local_scopes("", all, &Map::new(), &mut out.scopes);
        }
        out.scopes_unknown |= unknown;
        covered.extend(out.attempt(path, |uses| project(path, version, &file, uses)));
    }
}

/// The folder of an importer, when it is in the repository.
fn member(dir: &str, key: &str) -> Option<String> {
    (key == "." || relative(key)).then(|| join(dir, key))?
}

/// The scopes of packages from a local folder or another registry, and whether there can be more. The
/// names of the project's own packages are only in their `package.json`.
fn own_scopes(dir: &str, file: &Value) -> (Vec<String>, bool) {
    let section = |name: &str| file.get(name).and_then(Value::as_object);
    let (mut own, mut foreign) = (Vec::new(), Vec::new());
    for (key, entry) in section("packages").into_iter().flatten() {
        let Some((name, version)) = split(key) else {
            continue;
        };
        match origin(name, without_peers(version), entry).0 {
            Origin::Path => own.extend(scope(name).map(str::to_lowercase)),
            Origin::Registry => {
                let tarball = entry.get("resolution").and_then(|r| r.get("tarball"));
                let address = tarball.and_then(Value::as_str).unwrap_or_default();
                // A name in the key counts, whatever the address says.
                let registry = match named_registry(without_peers(version)) {
                    Some((registry, _)) => registry.to_string(),
                    None => npm::registry_of(address, name),
                };
                foreign.push((name, registry));
            }
            _ => {}
        }
    }
    let mut outside = false;
    for (key, importer) in section("importers").into_iter().flatten() {
        outside |= member(dir, key).is_none();
        for (section, _) in npm::SECTIONS {
            let declared = importer.get(section).and_then(Value::as_object);
            for (name, d) in declared.into_iter().flatten() {
                let version = d.get("version").and_then(Value::as_str);
                if version.is_some_and(|v| v.starts_with("link:")) {
                    own.extend(scope(name).map(str::to_lowercase));
                }
            }
        }
    }
    let (more, unknown) = npm::foreign_scopes(&foreign);
    own.extend(more);
    (own, outside || unknown)
}

fn project(path: &str, version: String, file: &Value, uses: &mut Uses) -> Result<Found, String> {
    let dir = dir_of(path);
    let section = |name: &str| file.get(name).and_then(Value::as_object);
    let (mut found, mut bad) = (Vec::new(), 0);
    let mut at: HashMap<String, usize> = HashMap::new();
    for (key, entry) in section("packages").into_iter().flatten() {
        let Some((name, version)) = split(key) else {
            bad += 1;
            continue;
        };
        let version = without_peers(version);
        let (origin, own) = origin(name, version, entry);
        at.insert(format!("{name}@{version}"), found.len());
        found.push(Package {
            name: name.to_string(),
            version: own,
            reference: None,
            origin,
            needed_by: None,
            used_by: Vec::new(),
        });
    }
    // A linked folder, which comes from an importer below, brings nothing it needs into the lock file.
    let local = found.iter().any(|p| p.origin == Origin::Path);
    let importers = section("importers");
    let (mut members, mut outside) = (Vec::new(), false);
    for (key, importer) in importers.into_iter().flatten() {
        let Some(member) = member(dir, key) else {
            (bad, outside) = (bad + 1, true);
            continue;
        };
        for (section, kind) in npm::SECTIONS {
            let declared = importer.get(section).and_then(Value::as_object);
            for (name, d) in declared.into_iter().flatten() {
                uses.count(1)?;
                let field = |f: &str| d.get(f).and_then(Value::as_str);
                let Some(version) = field("version").map(without_peers) else {
                    continue;
                };
                let mine = Use {
                    member: member.clone(),
                    kind,
                    file: None,
                    requirement: field("specifier").and_then(requirement),
                };
                if let Some(to) = version.strip_prefix("link:") {
                    let member = join(key, to)
                        .is_some_and(|t| importers.is_some_and(|i| i.contains_key(&t)));
                    if !member {
                        found.push(Package {
                            name: name.clone(),
                            version: None,
                            reference: None,
                            origin: Origin::Path,
                            needed_by: None,
                            used_by: vec![mine],
                        });
                    }
                    continue;
                }
                // An alias names the package itself: `ms@2.0.0`.
                let i = at
                    .get(&format!("{name}@{version}"))
                    .or_else(|| at.get(version));
                if let Some(&i) = i {
                    found[i].used_by.push(mine);
                }
            }
        }
        members.push(member);
    }
    let project = Project {
        manager: Manager::Pnpm,
        dir: dir.to_string(),
        lock: Some(Lock {
            file: path.to_string(),
            version,
        }),
        unread: members.clone(),
        members,
        packages: Vec::new(),
        covers_others: outside || local,
    };
    Ok((project, found, bad))
}
