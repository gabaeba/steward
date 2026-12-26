//! `package-lock.json` (format versions 2 and 3) and `package.json`.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde_json::{Map, Value};
use steward_core::repo::{Lock, Manager, Needed, Origin, Package, Project, Use, UseKind, scope};

use super::{
    Found, MAX_NEEDS, Parsed, Uses, can_be_kept, demands, dir_of, each, file_name, join, relative,
    requirement, too_many_declared, too_many_packages, unknown_version,
};

type Object = Map<String, Value>;
/// Every `package.json` that was read, by its folder.
pub type Manifests<'a> = BTreeMap<&'a str, &'a Object>;

/// The sections that make a package a direct one.
pub const SECTIONS: [(&str, UseKind); 3] = [
    ("dependencies", UseKind::Normal),
    ("devDependencies", UseKind::Dev),
    ("optionalDependencies", UseKind::Optional),
];

fn json(text: &str) -> Result<Object, String> {
    serde_json::from_str(text).map_err(|e| format!("not valid JSON (line {})", e.line()))
}

pub fn manifest(text: &str) -> Result<Object, String> {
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
    match resolved {
        None => Origin::Unnamed,
        Some(v) => {
            let address = v.as_str().unwrap_or_default();
            address_origin(address, name, &["registry.npmjs.org"])
        }
    }
}

/// Where an address leads. `hosts`: the names npm's public registry has for this manager.
pub fn address_origin(address: &str, name: &str, hosts: &[&str]) -> Origin {
    let own = address.strip_prefix("https://");
    let own = own.and_then(|a| a.split_once('/'));
    if let Some((_, path)) = own.filter(|(host, _)| hosts.contains(host)) {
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
    } else if address.starts_with("http")
        && (address.contains("/-/")
            || name.starts_with('@') && address.contains(&format!("/{name}/")))
    {
        // GitHub's registry has the name in its addresses, but no `/-/`.
        Origin::Registry
    } else {
        Origin::Url
    }
}

pub fn locks(files: &[(String, Vec<u8>)], covered: &mut HashSet<String>, out: &mut Parsed) {
    for (path, (version, entries)) in each(files, "package-lock.json", out, lock_file) {
        let (scopes, unknown) = own_scopes(&entries);
        out.scopes.extend(scopes);
        out.scopes_unknown |= unknown;
        covered.extend(out.attempt(path, |uses| project(path, version, &entries, uses)));
    }
}

/// The scopes of the project's own packages: its top, its workspaces, what it links to, and packages from
/// a local folder or another registry. And whether there can be more.
fn own_scopes(entries: &Object) -> (Vec<String>, bool) {
    let (mut own, mut foreign, mut odd) = (Vec::new(), Vec::new(), false);
    for (key, entry) in entries {
        odd |= !accepted(key);
        let named = entry.get("name").and_then(Value::as_str);
        let link = entry.get("link").and_then(Value::as_bool) == Some(true);
        let Some(folder) = installed_as(key).filter(|_| !link) else {
            // npm leaves out a name that the folder gives (`node_modules/@acme/a`).
            let above = || key.rsplit('/').nth(1).filter(|f| f.starts_with('@'));
            own.extend(named.and_then(scope).or_else(above).map(str::to_lowercase));
            continue;
        };
        let name = named.unwrap_or(folder);
        let address = entry.get("resolved");
        match origin(address, name) {
            Origin::Path => own.extend(scope(name).map(str::to_lowercase)),
            Origin::Registry => {
                let address = address.and_then(Value::as_str).unwrap_or_default();
                foreign.push((name, registry_of(address, name)));
            }
            _ => {}
        }
    }
    let (more, unknown) = foreign_scopes(&foreign);
    own.extend(more);
    (own, odd || unknown)
}

/// Whether a key of npm's lock file is a folder steward accepts: below the lock file's, or beside it.
fn accepted(key: &str) -> bool {
    let below = key.trim_start_matches("../");
    matches!(below, "" | "..") || relative(below)
}

/// The folder of a package below the last `node_modules` in its key.
fn installed_as(key: &str) -> Option<&str> {
    let (before, folder) = key.rsplit_once("node_modules/")?;
    (before.is_empty() || before.ends_with('/')).then_some(folder)
}

/// The start of a package's address, up to its name: one registry gives all of its packages the same.
pub fn registry_of(address: &str, name: &str) -> String {
    let mut address = address.replace("%2f", "/").replace("%2F", "/");
    let end = address.rfind(&format!("/{name}/"));
    if let Some(end) = end.or_else(|| address.find("/-/")) {
        address.truncate(end);
    }
    address
}

/// The scopes that packages from other registries have, given as name and registry, and whether some
/// could not be told. npm sets registries by scope, so a scope another one serves is private. Not when
/// that registry serves packages without a scope too: it stands in for npm's own, and `@types` from it is
/// as public as elsewhere.
pub fn foreign_scopes(packages: &[(&str, String)]) -> (Vec<String>, bool) {
    // npm's own, the way old lock files have them.
    let npms = |registry: &str| {
        let host = registry
            .split_once("://")
            .map_or(registry, |(_, host)| host);
        matches!(host, "registry.npmjs.org" | "registry.yarnpkg.com")
    };
    let other = packages.iter().filter(|(_, registry)| !npms(registry));
    let plain = other.clone().filter(|(name, _)| scope(name).is_none());
    let stand_ins: HashSet<&String> = plain.map(|(_, registry)| registry).collect();
    let (mut own, mut unknown) = (Vec::new(), false);
    for (name, registry) in other {
        match scope(name) {
            Some(_) if stand_ins.contains(registry) => unknown = true,
            s => own.extend(s.map(str::to_lowercase)),
        }
    }
    (own, unknown)
}

fn project(
    path: &str,
    version: String,
    entries: &Object,
    uses: &mut Uses,
) -> Result<Found, String> {
    let dir = dir_of(path);
    let (mut found, mut members, mut bad) = (Vec::new(), Vec::new(), 0);
    // Folders beside the lock file's that are in the repository, and whether there is anything else.
    let (mut beside, mut others) = (Vec::new(), false);
    // Where each package is in `found`, by its key.
    let mut at: HashMap<&str, usize> = HashMap::new();
    for (key, entry) in entries {
        if !accepted(key) {
            bad += 1;
            continue;
        }
        let field = |name: &str| entry.get(name).and_then(Value::as_str);
        // What a link leads to has an entry of its own.
        if entry.get("link").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        let installed = installed_as(key);
        let outside = key == ".." || key.starts_with("../");
        if installed.is_none() && !outside {
            members.extend(join(dir, key).map(|d| (key.as_str(), d)));
            continue;
        }
        if outside {
            let folder = key.split("/node_modules/").next().unwrap_or(key);
            match join(dir, folder) {
                Some(d) => beside.push(d),
                None => others = true,
            }
        }
        let folder = installed.unwrap_or(file_name(key));
        let name = field("name").unwrap_or(folder);
        let bundled = entry.get("inBundle").and_then(Value::as_bool) == Some(true);
        let origin = if installed.is_none() {
            Origin::Path
        } else if bundled || outside {
            // Installed in another folder, a package is that folder's.
            Origin::Unnamed
        } else {
            origin(entry.get("resolved"), name)
        };
        others |= installed.is_some() && origin == Origin::Path;
        at.insert(key, found.len());
        found.push(Package {
            name: name.to_string(),
            version: field("version").map(String::from),
            reference: None,
            origin,
            needed_by: None,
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
                    file: None,
                    requirement: range.as_str().and_then(requirement),
                });
            }
        }
    }
    if let Some(needed) = needed_by(entries, &members, &at, found.len()) {
        for (p, n) in found.iter_mut().zip(needed) {
            p.needed_by = n;
        }
    }
    let members: Vec<String> = members.into_iter().map(|(_, dir)| dir).collect();
    let project = Project {
        manager: Manager::Npm,
        dir: dir.to_string(),
        lock: Some(Lock {
            file: path.to_string(),
            version,
        }),
        unread: [&members[..], &beside[..]].concat(),
        members,
        packages: Vec::new(),
        // An entry steward cannot use can be such a folder, on another drive for example.
        covers_others: others || bad > 0,
    };
    Ok((project, found, bad))
}

/// Who needs each package besides the repository's own, which [`Package::used_by`] has, and of those the peer dependencies,
/// which make no package a direct one (ADR-032). `at`: where a key's package is among the `all` found. `None`: too many to
/// keep.
fn needed_by(
    entries: &Object,
    members: &[(&str, String)],
    at: &HashMap<&str, usize>,
    all: usize,
) -> Option<Vec<Option<Vec<Needed>>>> {
    const PEERS: &str = "peerDependencies";
    // What stands in a folder steward does not accept can need any of them.
    if entries.keys().any(|key| !accepted(key)) {
        return None;
    }
    let own: HashMap<&str, &String> = members.iter().map(|(k, dir)| (*k, dir)).collect();
    let mut out: Vec<Option<Vec<Needed>>> = (0..all).map(|_| Some(Vec::new())).collect();
    let mut count = 0;
    for (key, entry) in entries {
        let field = |name: &str| entry.get(name).and_then(Value::as_str);
        let (name, version, sections) = match own.get(key.as_str()) {
            Some(dir) => (join(dir, "package.json")?, None, &[PEERS][..]),
            None if at.contains_key(key.as_str()) => {
                let folder = installed_as(key).unwrap_or(file_name(key));
                (
                    field("name").unwrap_or(folder).to_string(),
                    Some(field("version").unwrap_or_default().to_string()),
                    &["dependencies", "optionalDependencies", PEERS][..],
                )
            }
            None => continue,
        };
        // One that is left out for its name or version says that not all of them are known.
        let kept = version
            .as_ref()
            .is_none_or(|v| can_be_kept(Manager::Npm, &name, v));
        for section in sections {
            let asked = entry.get(*section).and_then(Value::as_object);
            for (wanted, range) in asked.into_iter().flatten() {
                count += 1;
                if count > MAX_NEEDS {
                    return None;
                }
                let Some(&i) = installed(entries, key, wanted).and_then(|k| at.get(k)) else {
                    continue;
                };
                if !kept {
                    out[i] = None;
                }
                if let Some(all) = &mut out[i] {
                    all.push(Needed {
                        name: name.clone(),
                        version: version.clone(),
                        requirement: range.as_str().and_then(requirement),
                        peer: *section == PEERS,
                    });
                }
            }
        }
    }
    Some(out)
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
pub fn manifests(read: &[(&str, Object)], covered: &HashSet<String>, out: &mut Parsed) {
    for (path, manifest) in read {
        let dir = dir_of(path);
        out.manifests.insert(("package.json", dir.to_string()));
        out.demands.extend(demands::package_json(path, manifest));
        let name = manifest.get("name").and_then(Value::as_str);
        out.scopes
            .extend(name.and_then(scope).map(str::to_lowercase));
        // A local folder is named here also when another manager's lock file covers the project.
        let sections = SECTIONS
            .iter()
            .filter_map(|(s, _)| manifest.get(*s)?.as_object());
        for (name, range) in sections.flatten() {
            let (name, origin) = declared_origin(name, range.as_str().unwrap_or_default());
            let local = scope(name).filter(|_| origin == Origin::Path);
            out.scopes.extend(local.map(str::to_lowercase));
        }
        let pnpm = manifest.get("pnpm").and_then(|p| p.get("overrides"));
        let exchanged = [manifest.get("resolutions"), manifest.get("overrides"), pnpm];
        for all in exchanged.into_iter().flatten() {
            local_scopes("", all, manifest, &mut out.scopes);
        }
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
                    reference: None,
                    origin,
                    needed_by: None,
                    used_by: vec![Use {
                        member: dir.to_string(),
                        kind,
                        file: None,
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
            covers_others: false,
            unread: Vec::new(),
        };
        out.attempt(path, |uses| {
            uses.count(found.len())?;
            Ok((project, found, 0))
        });
    }
}

/// The scopes of the packages that Yarn's `resolutions`, npm's `overrides` or pnpm's put a local folder in the place
/// of. npm's stand in each other, and `.` there is the package itself. A key can name more than that package
/// (`a/**/@acme/b`, `a>@acme/b@>=1`), and every scope in it counts. `manifest`: what `$name` stands for.
pub fn local_scopes(key: &str, to: &Value, manifest: &Object, out: &mut HashSet<String>) {
    match to {
        Value::String(range) => {
            let own = |name: &str| {
                let sections = SECTIONS.iter().filter_map(|(s, _)| manifest.get(*s));
                let mut own = sections.filter_map(|s| s.get(name)?.as_str());
                own.any(is_local)
            };
            if range.strip_prefix('$').map_or(is_local(range), own) {
                // Each part once, or a key of nothing but `@` would take all memory.
                let parts = key
                    .rsplit_once('/')
                    .map_or("", |(above, _)| above)
                    .split('/');
                let scopes = parts.filter_map(|p| p.rfind('@').map(|i| p[i..].to_lowercase()));
                out.extend(scopes);
            }
        }
        Value::Object(all) => {
            for (k, to) in all {
                local_scopes(if k == "." { key } else { k }, to, manifest, out);
            }
        }
        _ => {}
    }
}

/// Whether a range is a folder or a file of this computer. Looks only at its start.
fn is_local(range: &str) -> bool {
    const STARTS: [&str; 9] = [
        "file:",
        "link:",
        "workspace:",
        "portal:",
        "exec:",
        ".",
        "/",
        "\\",
        "~/",
    ];
    let drive = matches!(range.as_bytes(), [d, b':', ..] if d.is_ascii_alphabetic());
    drive || STARTS.iter().any(|s| range.starts_with(s))
}

/// The real name of a declared package and where its range says it comes from.
pub fn declared_origin<'a>(name: &'a str, range: &'a str) -> (&'a str, Origin) {
    if let Some(real) = range.strip_prefix("npm:") {
        let end = real.char_indices().skip(1).find(|(_, c)| *c == '@');
        return (end.map_or(real, |(i, _)| &real[..i]), Origin::Unnamed);
    }
    let starts = |prefixes: &[&str]| prefixes.iter().any(|p| range.starts_with(p));
    let origin = if is_local(range) {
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
