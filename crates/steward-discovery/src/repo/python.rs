//! `uv.lock`, `poetry.lock` and `pylock.toml`, and `pyproject.toml` for what a project asks for itself.
//!
//! Names are compared as PyPI does, `Typing_Extensions` as `typing-extensions`, and kept in that form.

use std::collections::{HashMap, HashSet};

use steward_core::repo::{LeftOut, Lock, Manager, Origin, Package, Project, Use, UseKind};
use steward_core::specifiers::Specifiers;
use toml::{Table, Value};

use super::cargo::from_toml;
use super::{
    Found, Parsed, Uses, dir_of, each, hides_index, join, relative, requirement, too_many_declared,
    too_many_packages, unknown_version,
};
use crate::langpkg::pep503;

/// What uv writes for PyPI, and nothing else.
const PYPI: &str = "https://pypi.org/simple";
/// Where PyPI keeps the files of its packages.
const PYPI_FILES: &str = "https://files.pythonhosted.org/";
/// Any version, for a requirement that names none.
const ANY: &str = "*";
const NO_MANIFEST: &str =
    "what the project asks for itself, since no pyproject.toml beside it was read";
const PROXY: &str = "its proxy-index of uv, which puts another index in the place of PyPI";
const NO_INDEX: &str = "which index its packages are from: another one can stand in for PyPI, since a pyproject.toml sets a \
                        proxy-index for uv, it or a uv.toml was not read or can be in what was left out, or no pyproject.toml is \
                        beside it";

type Manifests<'a> = HashMap<&'a str, Table>;

/// What a project asks for.
struct Declared {
    name: String,
    kind: UseKind,
    requirement: Option<String>,
    origin: Origin,
}

// ---------------------------------------------------------------- pyproject.toml

fn pyproject(text: &str) -> Result<Table, String> {
    let file: Table = from_toml(text)?;
    too_many_declared(declared(&file).len())?;
    Ok(file)
}

fn table<'a>(v: &'a Table, path: &[&str]) -> Option<&'a Table> {
    path.iter().try_fold(v, |t, key| t.get(*key)?.as_table())
}

fn strings(v: Option<&Value>) -> impl Iterator<Item = &str> {
    let list = v.and_then(Value::as_array).into_iter().flatten();
    list.filter_map(Value::as_str)
}

/// Everything a `pyproject.toml` asks for: the standard's own tables, uv's and Poetry's.
fn declared(file: &Table) -> Vec<Declared> {
    let mut out = Vec::new();
    let mut add = |texts: Option<&Value>, kind| {
        out.extend(strings(texts).filter_map(|text| pep508(text, kind)));
    };
    let project = table(file, &["project"]);
    add(project.and_then(|p| p.get("dependencies")), UseKind::Normal);
    for (_, extra) in table(file, &["project", "optional-dependencies"])
        .into_iter()
        .flatten()
    {
        add(Some(extra), UseKind::Optional);
    }
    for (_, group) in table(file, &["dependency-groups"]).into_iter().flatten() {
        add(Some(group), UseKind::Dev);
    }
    let uv = table(file, &["tool", "uv"]);
    add(uv.and_then(|t| t.get("dev-dependencies")), UseKind::Dev);

    let poetry = table(file, &["tool", "poetry"]);
    let mut tables = vec![
        (poetry.and_then(|t| t.get("dependencies")), UseKind::Normal),
        (poetry.and_then(|t| t.get("dev-dependencies")), UseKind::Dev),
    ];
    for (_, group) in table(file, &["tool", "poetry", "group"])
        .into_iter()
        .flatten()
    {
        tables.push((group.get("dependencies"), UseKind::Dev));
    }
    for (all, kind) in tables {
        for (name, value) in all.and_then(Value::as_table).into_iter().flatten() {
            // Not a package.
            if name.eq_ignore_ascii_case("python") {
                continue;
            }
            // One for each Python or system.
            let several = value
                .as_array()
                .map_or(std::slice::from_ref(value), Vec::as_slice);
            out.extend(several.iter().map(|v| constraint(name, v, kind)));
        }
    }
    out
}

/// `name[extra] >=1,<2 ; marker` and `name @ address`:
/// <https://packaging.python.org/en/latest/specifications/dependency-specifiers/>
fn pep508(text: &str, kind: UseKind) -> Option<Declared> {
    let text = text.trim();
    let part = |c: char| c.is_ascii_alphanumeric() || "._-".contains(c);
    let end = text.find(|c| !part(c)).unwrap_or(text.len());
    let (name, mut rest) = text.split_at(end);
    rest = rest.trim_start();
    if let Some(extras) = rest.strip_prefix('[') {
        rest = extras.split_once(']')?.1.trim_start();
    }
    let (origin, requirement) = match rest.strip_prefix('@') {
        Some(address) => (address_origin(address.trim_start()), None),
        None => {
            let range = rest.split(';').next().unwrap_or_default().trim();
            let range = range
                .strip_prefix('(')
                .and_then(|r| r.strip_suffix(')'))
                .unwrap_or(range);
            (Origin::Unnamed, wanted(range))
        }
    };
    (!name.is_empty()).then(|| Declared {
        name: pep503(name),
        kind,
        requirement,
        origin,
    })
}

fn wanted(range: &str) -> Option<String> {
    match range.trim() {
        "" => Some(ANY.into()),
        range => requirement(range),
    }
}

fn address_origin(address: &str) -> Origin {
    if address.starts_with("git") {
        Origin::Git
    } else if address.starts_with("file:") || !address.contains("://") {
        Origin::Path
    } else {
        Origin::Url
    }
}

/// An entry of Poetry's: a constraint, or a table with one or with where the package is from.
fn constraint(name: &str, value: &Value, kind: UseKind) -> Declared {
    let has = |key: &str| value.get(key).is_some();
    let origin = if has("git") {
        Origin::Git
    } else if has("path") {
        Origin::Path
    } else if has("url") {
        Origin::Url
    } else {
        Origin::Unnamed
    };
    let range = value.as_str().or_else(|| value.get("version")?.as_str());
    Declared {
        name: pep503(name),
        kind: match value.get("optional").and_then(Value::as_bool) {
            Some(true) => UseKind::Optional,
            _ => kind,
        },
        requirement: match origin {
            Origin::Unnamed => wanted(range.unwrap_or_default()),
            _ => None,
        },
        origin,
    }
}

// ---------------------------------------------------------------- What the three lock files share

/// A folder named in a file of `dir`: where it is below the repository, `None` when it is elsewhere.
fn folder(dir: &str, to: &str) -> Option<String> {
    let to = to.replace('\\', "/");
    if to.starts_with('/') || to.contains(':') {
        return None;
    }
    join(dir, &to).filter(|d| d == "." || relative(d))
}

/// Whether a project has uv put another index in the place of PyPI. uv still writes PyPI's address then. The setting
/// also counts for the folders below, and uv can write a `pylock.toml` anywhere.
/// <https://docs.astral.sh/uv/concepts/indexes/>
fn sets_proxy(manifest: &Table) -> bool {
    table(manifest, &["tool", "uv"]).is_some_and(|t| t.contains_key("proxy-index"))
}

/// Whether every file of a package has an address of PyPI's. An index that says PyPI beside files from elsewhere
/// contradicts itself, and so does a file of a shape steward does not know.
fn files_of_pypi(package: &Table) -> bool {
    let one = |v: &Value| {
        let url = v.get("url").and_then(Value::as_str);
        url.is_some_and(|u| u.starts_with(PYPI_FILES)) && v.get("path").is_none()
    };
    let wheels = match package.get("wheels") {
        None => true,
        Some(Value::Array(all)) => all.iter().all(one),
        Some(_) => false,
    };
    wheels && package.get("sdist").is_none_or(one)
}

/// Whether an address is on another computer: `https://…`, or `git@host:path` as Git writes it. Not `file:`, a path,
/// or one with a drive's letter.
fn remote(address: &Value) -> bool {
    let scheme = address.as_str().and_then(|a| Some(a.split_once(':')?.0));
    scheme.is_some_and(|s| {
        s.len() > 1 && !s.contains(['/', '\\']) && !s.to_ascii_lowercase().ends_with("file")
    })
}

/// Whether a package comes from a file or a folder on this computer, or from a place of a shape steward does not know.
/// What it needs is in the lock file too.
fn local(package: &Table) -> bool {
    let addresses = |t: &Table| -> Vec<bool> {
        let keys = ["url", "registry", "git"];
        keys.iter().filter_map(|k| t.get(*k)).map(remote).collect()
    };
    let here = |v: &Value| {
        let place = |t: &Table| t.contains_key("path") || addresses(t).contains(&false);
        v.as_table().is_none_or(place)
    };
    let unknown = |v: &Value| v.as_table().is_some_and(|t| addresses(t).is_empty());
    let one = |v| std::slice::from_ref(v);
    let wheels = package.get("wheels");
    let wheels = wheels.map_or(&[][..], |w| w.as_array().map_or(one(w), Vec::as_slice));
    let places = ["source", "sdist", "archive", "vcs"];
    let mut places = places.iter().filter_map(|p| package.get(*p)).chain(wheels);
    places.any(here)
        || package.get("source").is_some_and(unknown)
        || package.get("index").is_some_and(|i| !remote(i))
}

/// A version as long as one can be. A longer one is none, and comparing it would take long.
fn version_of(package: &Table) -> Option<String> {
    let version = text(package, "version").filter(|v| v.len() <= 256);
    version.map(String::from)
}

/// The locked packages by their name, for [`assign`].
fn by_name(found: &[Package]) -> HashMap<String, Vec<usize>> {
    let mut at: HashMap<String, Vec<usize>> = HashMap::new();
    for (i, p) in found.iter().enumerate() {
        at.entry(p.name.clone()).or_default().push(i);
    }
    at
}

/// Adds who asks for what to the locked packages. A package can be there in several versions, each for another
/// Python or system: a version gets the requirements that allow it.
fn assign(
    found: &mut [Package],
    at: &HashMap<String, Vec<usize>>,
    member: &str,
    declared: Vec<Declared>,
    uses: &mut Uses,
) -> Result<(), String> {
    let mut wanted: HashMap<String, Vec<(Declared, Option<Specifiers>)>> = HashMap::new();
    for d in declared {
        let range = d.requirement.as_deref().and_then(Specifiers::parse);
        wanted.entry(d.name.clone()).or_default().push((d, range));
    }
    for (name, all) in wanted {
        let Some(versions) = at.get(&name) else {
            continue;
        };
        uses.count(all.len().saturating_mul(versions.len()))?;
        for i in versions {
            let p = &mut found[*i];
            let version = p.version.as_deref();
            let allows = |range: &Option<Specifiers>| {
                let allows = range.as_ref().zip(version);
                allows.and_then(|(r, v)| r.allows(v)) != Some(false)
            };
            // None allows it when the lock file and the manifest are of different states.
            let outside = !all.iter().any(|(_, range)| allows(range));
            for (d, _) in all.iter().filter(|(_, range)| outside || allows(range)) {
                p.used_by.push(Use {
                    member: member.to_string(),
                    kind: d.kind,
                    file: None,
                    requirement: d.requirement.clone(),
                });
            }
        }
    }
    Ok(())
}

/// The folders a lock file covers besides its own packages.
#[derive(Default)]
struct Folders {
    /// In the repository. What such a folder needs is its own unless its `pyproject.toml` was read.
    inside: Vec<String>,
    outside: bool,
}

impl Folders {
    fn add(&mut self, dir: &str, to: &str) -> Option<String> {
        let folder = folder(dir, to);
        match &folder {
            Some(f) => self.inside.push(f.clone()),
            None => self.outside = true,
        }
        folder
    }
}

fn finished(
    manager: Manager,
    path: &str,
    version: String,
    members: Vec<String>,
    folders: Folders,
) -> Project {
    Project {
        manager,
        dir: dir_of(path).to_string(),
        lock: Some(Lock {
            file: path.to_string(),
            version,
        }),
        unread: [&members[..], &folders.inside[..]].concat(),
        members,
        packages: Vec::new(),
        covers_others: folders.outside,
    }
}

/// The packages of a lock file, and the version of its format as `version` reads it.
fn lock_file(
    text: &str,
    list: &str,
    version: impl Fn(&Table) -> Result<String, String>,
) -> Result<(String, Vec<Table>, Table), String> {
    let mut file: Table = from_toml(text)?;
    let version = version(&file)?;
    let packages = match file.remove(list) {
        None => Vec::new(),
        Some(Value::Array(all)) => {
            too_many_packages(all.len())?;
            let tables = all.into_iter().map(|p| match p {
                Value::Table(t) => Ok(t),
                _ => Err(format!("{list} is not a list of tables")),
            });
            tables.collect::<Result<_, _>>()?
        }
        Some(_) => return Err(format!("{list} is not a list of tables")),
    };
    Ok((version, packages, file))
}

fn text<'a>(t: &'a Table, key: &str) -> Option<&'a str> {
    t.get(key)?.as_str()
}

/// `2.1` as the first number and the whole, when it is one.
fn numbered(version: Option<&str>) -> Option<(&str, &str)> {
    let version = version?;
    let known = version.len() <= 10 && version.bytes().all(|b| b.is_ascii_digit() || b == b'.');
    known.then(|| (version.split('.').next().unwrap_or(version), version))
}

// ---------------------------------------------------------------- uv

fn uv_file(file: &str) -> Result<(String, Vec<Table>, Table), String> {
    lock_file(file, "package", |file| {
        match file.get("version").and_then(Value::as_integer) {
            Some(1) => Ok("1".into()),
            v => Err(unknown_version(v.map(|v| v.to_string()).as_deref(), "1")),
        }
    })
}

/// `proxied`: another index can have answered in the place of PyPI.
fn uv_origin(package: &Table, proxied: bool) -> Origin {
    let source = package.get("source").and_then(Value::as_table);
    // uv writes one word for where a package is from.
    let Some(source) = source.filter(|s| s.len() == 1 || !s.contains_key("registry")) else {
        return Origin::Unnamed;
    };
    match source.get("registry") {
        Some(Value::String(r)) if r == PYPI => {
            if proxied {
                Origin::Unnamed
            } else if files_of_pypi(package) {
                Origin::Public
            } else {
                Origin::Url
            }
        }
        Some(_) => Origin::Registry,
        None if source.contains_key("git") => Origin::Git,
        None if source.contains_key("url") => Origin::Url,
        None if source.contains_key("path") => Origin::Path,
        // A form this steward does not know.
        None => Origin::Unnamed,
    }
}

/// What a member asks for, as uv writes it down for itself.
fn uv_requirement(r: &Value, kind: UseKind) -> Option<Declared> {
    let r = r.as_table()?;
    let elsewhere = ["git", "url", "path", "directory", "editable", "virtual"];
    let elsewhere = elsewhere.iter().any(|k| r.contains_key(*k));
    let extra = text(r, "marker").is_some_and(|m| m.contains("extra =="));
    Some(Declared {
        name: pep503(text(r, "name")?),
        kind: if extra { UseKind::Optional } else { kind },
        requirement: match elsewhere {
            true => None,
            false => wanted(text(r, "specifier").unwrap_or_default()),
        },
        origin: Origin::Unnamed,
    })
}

fn uv_project(
    path: &str,
    (version, packages, file): &(String, Vec<Table>, Table),
    proxied: bool,
    uses: &mut Uses,
) -> Result<Found, String> {
    let dir = dir_of(path);
    let (mut found, mut bad, mut folders) = (Vec::new(), 0, Folders::default());
    let mut members: Vec<(String, Vec<Declared>)> = Vec::new();
    for p in packages {
        let Some(name) = text(p, "name") else {
            (bad, folders.outside) = (bad + 1, true);
            continue;
        };
        let source = p.get("source").and_then(Value::as_table);
        let own = ["editable", "virtual", "directory"];
        let own = source.and_then(|s| own.iter().find_map(|k| text(s, k)));
        if let Some(to) = own {
            // A folder of the repository is a part of it, whether it is in the workspace or not.
            if let Some(member) = folder(dir, to) {
                members.push((member, uv_declared(p)));
                continue;
            }
            folders.outside = true;
        }
        let origin = match own {
            Some(_) => Origin::Path,
            None => uv_origin(p, proxied),
        };
        folders.outside |= source.is_none() || local(p);
        found.push(Package {
            name: pep503(name),
            version: version_of(p),
            reference: None,
            origin,
            needed_by: None,
            used_by: Vec::new(),
        });
    }
    // Groups of a workspace whose top is no package.
    let groups = table(file, &["manifest", "dependency-groups"]);
    let groups = groups.into_iter().flatten().flat_map(|(_, g)| g.as_array());
    let top: Vec<Declared> = groups
        .flatten()
        .filter_map(|r| uv_requirement(r, UseKind::Dev))
        .collect();
    if !top.is_empty() {
        members.push((dir.to_string(), top));
    }
    let at = by_name(&found);
    let mut dirs = Vec::new();
    for (member, declared) in members {
        assign(&mut found, &at, &member, declared, uses)?;
        dirs.push(member);
    }
    let project = finished(Manager::Uv, path, version.clone(), dirs, folders);
    Ok((project, found, bad))
}

fn uv_declared(package: &Table) -> Vec<Declared> {
    let Some(metadata) = package.get("metadata").and_then(Value::as_table) else {
        return Vec::new();
    };
    let list = |v: Option<&Value>, kind| -> Vec<Declared> {
        let all = v.and_then(Value::as_array).into_iter().flatten();
        all.filter_map(|r| uv_requirement(r, kind)).collect()
    };
    let mut out = list(metadata.get("requires-dist"), UseKind::Normal);
    for (_, group) in table(metadata, &["requires-dev"]).into_iter().flatten() {
        out.extend(list(Some(group), UseKind::Dev));
    }
    out
}

// ---------------------------------------------------------------- Poetry

fn poetry_file(file: &str) -> Result<(String, Vec<Table>, Table), String> {
    lock_file(file, "package", |file| {
        let version = table(file, &["metadata"]).and_then(|m| text(m, "lock-version"));
        match numbered(version) {
            Some(("1" | "2", version)) => Ok(version.to_string()),
            _ => Err(unknown_version(version, "1 and 2")),
        }
    })
}

/// A package without a source is from PyPI, or from what stands in for it. The file cannot say which.
fn poetry_origin(package: &Table) -> Origin {
    let Some(source) = package.get("source") else {
        return Origin::Unnamed;
    };
    match source.get("type").and_then(Value::as_str) {
        Some("legacy") => Origin::Registry,
        Some("git") => Origin::Git,
        Some("directory" | "file") => Origin::Path,
        _ => Origin::Url,
    }
}

// ---------------------------------------------------------------- pylock.toml

fn pylock_file(file: &str) -> Result<(String, Vec<Table>, Table), String> {
    lock_file(file, "packages", |file| {
        let version = text(file, "lock-version");
        match numbered(version) {
            Some(("1", version)) => Ok(version.to_string()),
            _ => Err(unknown_version(version, "1")),
        }
    })
}

fn pylock_origin(package: &Table, proxied: bool) -> Origin {
    if package.contains_key("vcs") {
        return Origin::Git;
    }
    if package.contains_key("directory") {
        return Origin::Path;
    }
    if let Some(archive) = package.get("archive") {
        return match archive.get("url") {
            Some(_) => Origin::Url,
            None => Origin::Path,
        };
    }
    match package.get("index") {
        None => Origin::Unnamed,
        Some(Value::String(i)) if i.strip_suffix('/').unwrap_or(i) == PYPI => {
            match files_of_pypi(package) {
                _ if proxied => Origin::Unnamed,
                true => Origin::Public,
                false => Origin::Url,
            }
        }
        Some(_) => Origin::Registry,
    }
}

/// The project of a lock file that does not say who asks for what: `pyproject.toml` beside it does.
fn flat_project(
    manager: Manager,
    path: &str,
    (version, packages, _): &(String, Vec<Table>, Table),
    manifest: Option<&Table>,
    proxied: bool,
    uses: &mut Uses,
) -> Result<Found, String> {
    let dir = dir_of(path);
    let (mut found, mut bad, mut folders) = (Vec::new(), 0, Folders::default());
    for p in packages {
        let Some(name) = text(p, "name") else {
            (bad, folders.outside) = (bad + 1, true);
            continue;
        };
        let (origin, to) = match manager {
            Manager::Poetry => (
                poetry_origin(p),
                p.get("source")
                    .filter(|s| s.get("type").and_then(Value::as_str) == Some("directory"))
                    .and_then(|s| s.get("url")),
            ),
            _ => (
                pylock_origin(p, proxied),
                p.get("directory").and_then(|d| d.get("path")),
            ),
        };
        if origin != Origin::Path {
            folders.outside |= local(p);
        } else {
            match to.and_then(Value::as_str) {
                None => folders.outside = true,
                // The project itself.
                Some(to) if folder(dir, to).as_deref() == Some(dir) => continue,
                Some(to) => {
                    folders.add(dir, to);
                }
            }
        }
        found.push(Package {
            name: pep503(name),
            version: version_of(p),
            reference: None,
            origin,
            needed_by: None,
            used_by: Vec::new(),
        });
    }
    if let Some(manifest) = manifest {
        let at = by_name(&found);
        assign(&mut found, &at, dir, declared(manifest), uses)?;
    }
    let members = vec![dir.to_string()];
    let project = finished(manager, path, version.clone(), members, folders);
    Ok((project, found, bad))
}

pub fn projects(files: &[(String, Vec<u8>)], out: &mut Parsed) {
    let read = each(files, "pyproject.toml", out, pyproject);
    for (path, _) in read.iter().filter(|(_, m)| sets_proxy(m)) {
        out.left_out.push(LeftOut::new(*path, PROXY));
    }
    // One that was not read could set it too.
    let proxied = out.manifest_hidden || out.left_out.iter().any(hides_index);
    let manifests: Manifests = read.into_iter().map(|(p, m)| (dir_of(p), m)).collect();
    for dir in manifests.keys() {
        out.manifests.insert(("pyproject.toml", dir.to_string()));
    }
    let mut covered: HashSet<String> = HashSet::new();
    for (path, file) in each(files, "uv.lock", out, uv_file) {
        let proxied = proxied || !manifests.contains_key(dir_of(path));
        if proxied {
            out.left_out.push(LeftOut::new(path, NO_INDEX));
        }
        covered.extend(out.attempt(path, |uses| uv_project(path, &file, proxied, uses)));
    }
    for (name, manager, parse) in [
        ("poetry.lock", Manager::Poetry, poetry_file as fn(&str) -> _),
        ("pylock.toml", Manager::Python, pylock_file),
    ] {
        for (path, file) in each(files, name, out, parse) {
            let manifest = manifests.get(dir_of(path));
            if manifest.is_none() {
                out.left_out.push(LeftOut::new(path, NO_MANIFEST));
            }
            let proxied = proxied || manifest.is_none();
            if proxied && manager == Manager::Python {
                out.left_out.push(LeftOut::new(path, NO_INDEX));
            }
            covered.extend(out.attempt(path, |uses| {
                flat_project(manager, path, &file, manifest, proxied, uses)
            }));
        }
    }
    let mut alone: Vec<(&str, Table)> = manifests
        .into_iter()
        .filter(|(dir, _)| !covered.contains(*dir))
        .collect();
    alone.sort_by_key(|(dir, _)| *dir);
    for (dir, manifest) in alone {
        let found: Vec<Package> = declared(&manifest)
            .into_iter()
            .map(|d| Package {
                name: d.name,
                version: None,
                reference: None,
                origin: d.origin,
                needed_by: None,
                used_by: vec![Use {
                    member: dir.to_string(),
                    kind: d.kind,
                    file: None,
                    requirement: d.requirement,
                }],
            })
            .collect();
        if found.is_empty() {
            continue;
        }
        let project = Project {
            manager: Manager::Python,
            dir: dir.to_string(),
            lock: None,
            members: vec![dir.to_string()],
            packages: Vec::new(),
            covers_others: false,
            unread: Vec::new(),
        };
        let file = match dir {
            "." => "pyproject.toml".to_string(),
            dir => format!("{dir}/pyproject.toml"),
        };
        out.attempt(&file, |uses| {
            uses.count(found.len())?;
            Ok((project, found, 0))
        });
    }
}
