//! `Cargo.lock` (format versions 1 to 4) and `Cargo.toml`.

use std::collections::{HashMap, HashSet};

use serde::Deserialize;
use steward_core::repo::{Lock, Manager, Needed, Origin, Package, Project, Use, UseKind};
use toml::{Table, Value};

use super::{
    Found, MAX_NEEDS, Parsed, Uses, can_be_kept, demands, dir_of, each, requirement,
    too_many_declared, too_many_packages, unknown_version,
};

/// The sources Cargo writes for crates.io, and nothing else proves it.
const CRATES_IO: [&str; 2] = [
    "registry+https://github.com/rust-lang/crates.io-index",
    "sparse+https://index.crates.io/",
];

#[derive(Deserialize)]
struct Version {
    version: Option<i64>,
}

#[derive(Deserialize)]
struct LockFile {
    /// Files of old Cargo versions keep the top package here.
    root: Option<Locked>,
    #[serde(default)]
    package: Vec<Locked>,
}

#[derive(Deserialize)]
struct Locked {
    name: String,
    version: String,
    source: Option<String>,
    #[serde(default)]
    dependencies: Vec<String>,
}

/// One declared dependency, `workspace = true` resolved.
struct Declared {
    requirement: Option<String>,
    origin: Origin,
    kind: UseKind,
    /// It is the workspace's.
    inherited: bool,
}

pub fn from_toml<T: serde::de::DeserializeOwned>(text: &str) -> Result<T, String> {
    toml::from_str(text).map_err(|e| {
        let line = e
            .span()
            .and_then(|s| text.get(..s.start))
            .map(|t| t.matches('\n').count() + 1);
        line.map_or("not valid TOML".into(), |n| {
            format!("not valid TOML (line {n})")
        })
    })
}

fn manifest(text: &str) -> Result<Table, String> {
    let manifest: Table = from_toml(text)?;
    too_many_declared(declarations(&manifest).count())?;
    Ok(manifest)
}

fn lock_file(text: &str) -> Result<(String, Vec<Locked>), String> {
    let version = from_toml::<Version>(text)?.version;
    if version.is_some_and(|v| !(1..=4).contains(&v)) {
        let version = version.map(|v| v.to_string());
        return Err(unknown_version(version.as_deref(), "1 to 4"));
    }
    let file: LockFile = from_toml(text)?;
    too_many_packages(file.package.len())?;
    let mut packages: Vec<Locked> = file.root.into_iter().chain(file.package).collect();
    // Cargo writes each once.
    let mut seen = HashSet::new();
    packages.retain(|p| seen.insert((p.name.clone(), p.version.clone(), p.source.clone())));
    // Cargo writes the version from 3 on.
    Ok((version.map_or("1 or 2".into(), |v| v.to_string()), packages))
}

fn origin(source: Option<&str>) -> Origin {
    match source {
        None => Origin::Path,
        Some(s) if CRATES_IO.contains(&s) => Origin::Public,
        Some(s) if s.starts_with("registry+") || s.starts_with("sparse+") => Origin::Registry,
        Some(s) if s.starts_with("git+") => Origin::Git,
        Some(_) => Origin::Url,
    }
}

pub fn projects(files: &[(String, Vec<u8>)], out: &mut Parsed) {
    let manifests = each(files, "Cargo.toml", out, manifest);
    let locks = each(files, "Cargo.lock", out, lock_file);
    let mut covered: HashSet<String> = HashSet::new();
    for (path, (version, packages)) in &locks {
        let members = out.attempt(path, |uses| {
            project(path, version, packages, &manifests, uses)
        });
        covered.extend(members);
    }
    for (path, manifest) in &manifests {
        let dir = dir_of(path);
        let workspace = demands::workspace_of(path, &manifests);
        out.demands
            .extend(demands::cargo_toml(path, manifest, &manifests));
        // A workspace's own manifest without a package declares nothing by itself.
        if covered.contains(dir) || !manifest.contains_key("package") {
            continue;
        }
        out.attempt(path, |uses| {
            let mut found = Vec::new();
            for (name, declared) in declared(manifest, workspace.map(|(_, w)| w)) {
                uses.count(declared.len())?;
                found.extend(declared.into_iter().map(|d| Package {
                    name: name.clone(),
                    version: None,
                    reference: None,
                    origin: d.origin,
                    needed_by: None,
                    used_by: vec![Use {
                        member: dir.to_string(),
                        kind: d.kind,
                        requirement: d.requirement,
                        file: d
                            .inherited
                            .then(|| workspace.map(|(file, _)| file.to_string()))
                            .flatten(),
                    }],
                }));
            }
            let project = Project {
                manager: Manager::Cargo,
                dir: dir.to_string(),
                lock: None,
                members: vec![dir.to_string()],
                packages: Vec::new(),
                covers_others: false,
                unread: Vec::new(),
            };
            Ok((project, found, 0))
        });
    }
}

fn project(
    path: &str,
    version: &str,
    packages: &[Locked],
    manifests: &[(&str, Table)],
    uses: &mut Uses,
) -> Result<Found, String> {
    let dir = dir_of(path);
    let top = manifests.iter().find(|(m, _)| dir_of(m) == dir);
    let workspace = top.map(|(_, m)| m);
    // The manifests at or below the lock file's folder by what they name; the first one counts.
    let mut named: HashMap<(&str, Option<&str>), usize> = HashMap::new();
    for (i, (m, manifest)) in manifests.iter().enumerate() {
        if inside(dir, dir_of(m))
            && let Some(name) = package_name(manifest, workspace)
        {
            named.entry(name).or_insert(i);
        }
    }
    // The manifest of a local package, by its name and version, or by its name alone when its
    // version comes from a workspace steward did not read.
    let member = |p: &Locked| -> Option<usize> {
        let exact = named.get(&(p.name.as_str(), Some(p.version.as_str())));
        let found = exact.or_else(|| named.get(&(p.name.as_str(), None)));
        found.copied().filter(|_| p.source.is_none())
    };
    let members: Vec<Option<usize>> = packages.iter().map(member).collect();
    let index = Index::new(packages);
    let mut declarations: HashMap<usize, HashMap<String, Vec<Declared>>> = HashMap::new();
    let mut used: Vec<Vec<Use>> = packages.iter().map(|_| Vec::new()).collect();
    let mut undeclared = false;
    for (p, found) in packages.iter().zip(&members) {
        let Some(m) = *found else { continue };
        let (manifest_path, manifest) = &manifests[m];
        let declared = declarations
            .entry(m)
            .or_insert_with(|| declared(manifest, workspace));
        let direct: HashSet<&str> = p.dependencies.iter().map(String::as_str).collect();
        for i in direct.into_iter().filter_map(|entry| index.find(entry)) {
            let d = &packages[i];
            let all = declared.get(&d.name).map_or(&[][..], Vec::as_slice);
            uses.count(all.len())?;
            // One package in two versions, one of them renamed: each has its own declaration.
            let mut mine: Vec<&Declared> = all.iter().filter(|x| fits(x, &d.version)).collect();
            if mine.is_empty() {
                mine.extend(all);
            }
            // Without a declaration it is not this manifest's: the lock file is of another state, or
            // means a package of the same name and version in a folder that was left out.
            undeclared |= all.is_empty();
            used[i].extend(mine.iter().map(|x| {
                Use {
                    member: dir_of(manifest_path).to_string(),
                    kind: x.kind,
                    requirement: x.requirement.clone(),
                    file: top
                        .filter(|_| x.inherited)
                        .map(|(file, _)| file.to_string()),
                }
            }));
        }
    }
    let local = packages.iter().zip(&members);
    let outside = local
        .into_iter()
        .any(|(p, member)| p.source.is_none() && member.is_none());
    let found = packages
        .iter()
        .zip(&members)
        .zip(std::iter::zip(used, needed_by(packages, &members, &index)))
        .filter(|((_, member), _)| member.is_none())
        .map(|((p, _), (used_by, needed_by))| Package {
            name: p.name.clone(),
            version: Some(p.version.clone()),
            reference: None,
            origin: origin(p.source.as_deref()),
            needed_by,
            used_by,
        })
        .collect();
    let project = Project {
        manager: Manager::Cargo,
        dir: dir.to_string(),
        lock: Some(Lock {
            file: path.to_string(),
            version: version.to_string(),
        }),
        members: members
            .iter()
            .flatten()
            .map(|&m| dir_of(manifests[m].0).to_string())
            .collect(),
        packages: Vec::new(),
        covers_others: outside || undeclared,
        unread: Vec::new(),
    };
    Ok((project, found, 0))
}

/// Who needs each package besides the repository's own, which [`Package::used_by`] has. Cargo.lock does not say in which
/// versions. `None`: an entry steward cannot tell can mean it, or there are too many of them to keep.
fn needed_by(
    packages: &[Locked],
    members: &[Option<usize>],
    index: &Index,
) -> Vec<Option<Vec<Needed>>> {
    let all: usize = packages.iter().map(|p| p.dependencies.len()).sum();
    if all > MAX_NEEDS {
        return packages.iter().map(|_| None).collect();
    }
    let mut out: Vec<Vec<Needed>> = packages.iter().map(|_| Vec::new()).collect();
    let mut unclear: HashSet<&str> = HashSet::new();
    let others = packages.iter().zip(members).filter(|(_, m)| m.is_none());
    for (p, _) in others {
        // One that is left out for its name or version says that not all of them are known.
        let kept = can_be_kept(Manager::Cargo, &p.name, &p.version);
        for entry in &p.dependencies {
            match index.find(entry).filter(|_| kept) {
                Some(i) => out[i].push(Needed {
                    name: p.name.clone(),
                    version: Some(p.version.clone()),
                    requirement: None,
                    peer: false,
                }),
                None => unclear.extend(entry.split(' ').next()),
            }
        }
    }
    let known = |p: &Locked| !unclear.contains(p.name.as_str());
    std::iter::zip(packages, out)
        .map(|(p, n)| known(p).then_some(n))
        .collect()
}

/// Whether the folder `dir` is `top` or below it.
pub fn inside(top: &str, dir: &str) -> bool {
    top == "."
        || dir
            .strip_prefix(top)
            .is_some_and(|r| r.is_empty() || r.starts_with('/'))
}

/// The name and the version of a manifest's package. No version when it comes from a workspace
/// steward did not read.
fn package_name<'a>(
    manifest: &'a Table,
    workspace: Option<&'a Table>,
) -> Option<(&'a str, Option<&'a str>)> {
    let package = manifest.get("package")?;
    let inherited = || {
        let shared = workspace?.get("workspace")?.get("package")?;
        shared.get("version")?.as_str()
    };
    let version = match package.get("version") {
        None => Some("0.0.0"),
        Some(Value::String(v)) => Some(v.as_str()),
        Some(_) => inherited(),
    };
    Some((package.get("name")?.as_str()?, version))
}

/// Finds the locked package a dependency entry names: `name`, `name version` or
/// `name version (source)`.
struct Index<'a>(HashMap<(&'a str, &'a str, &'a str), Match>);

/// The packages one entry can name: how many, the last of them, and the same of the local ones.
#[derive(Default)]
struct Match {
    all: (usize, usize),
    local: (usize, usize),
}

impl<'a> Index<'a> {
    fn new(packages: &'a [Locked]) -> Self {
        let mut index: HashMap<_, Match> = HashMap::new();
        for (i, p) in packages.iter().enumerate() {
            let (name, version) = (p.name.as_str(), p.version.as_str());
            let source = p.source.as_deref().map(without_commit);
            let keys = [(name, "", ""), (name, version, "")];
            for key in keys.into_iter().chain(source.map(|s| (name, version, s))) {
                let m = index.entry(key).or_default();
                m.all = (m.all.0 + 1, i);
                if source.is_none() {
                    m.local = (m.local.0 + 1, i);
                }
            }
        }
        Self(index)
    }

    /// `None` when no package or several could be meant. Without a source Cargo means the local one
    /// of several.
    fn find(&self, entry: &str) -> Option<usize> {
        let mut fields = entry.splitn(3, ' ');
        let (name, version) = (fields.next()?, fields.next().unwrap_or_default());
        let source = match fields.next() {
            Some(s) => without_commit(s.strip_prefix('(')?.strip_suffix(')')?),
            None => "",
        };
        let m = self.0.get(&(name, version, source))?;
        match (m.all, m.local) {
            ((1, i), _) => Some(i),
            (_, (1, i)) => Some(i),
            _ => None,
        }
    }
}

/// Cargo writes a git source in a dependency entry without the commit it locked, which follows a
/// `#`.
fn without_commit(source: &str) -> &str {
    source.split('#').next().unwrap_or(source)
}

/// Whether a declaration can be the one of `version`: the numbers it gives agree up to the first
/// that is not zero, as Cargo's default requirement asks.
fn fits(d: &Declared, version: &str) -> bool {
    let Some(r) = &d.requirement else { return true };
    let numbers = r.trim_start_matches([' ', '^', '=', '~', '>', '<']);
    for (r, v) in numbers.split(['.', ',', ' ', '-']).zip(version.split('.')) {
        if r != v {
            return r == "*";
        }
        if r != "0" {
            return true;
        }
    }
    true
}

/// Each entry of a manifest's dependency tables.
fn declarations(manifest: &Table) -> impl Iterator<Item = (&String, &Value, UseKind)> {
    let targets = manifest.get("target").and_then(Value::as_table);
    let targets = targets
        .into_iter()
        .flatten()
        .filter_map(|(_, t)| t.as_table());
    std::iter::once(manifest).chain(targets).flat_map(|table| {
        let sections = [
            ("dependencies", UseKind::Normal),
            ("dev-dependencies", UseKind::Dev),
            ("dev_dependencies", UseKind::Dev),
            ("build-dependencies", UseKind::Build),
            ("build_dependencies", UseKind::Build),
        ];
        sections.into_iter().flat_map(|(section, kind)| {
            let entries = table.get(section).and_then(Value::as_table);
            entries
                .into_iter()
                .flatten()
                .map(move |(k, v)| (k, v, kind))
        })
    })
}

/// Everything a manifest declares, by the package's name. `workspace`: the manifest whose
/// `[workspace.dependencies]` the entries with `workspace = true` take.
fn declared(manifest: &Table, workspace: Option<&Table>) -> HashMap<String, Vec<Declared>> {
    let shared = workspace
        .and_then(|w| w.get("workspace"))
        .and_then(|w| w.get("dependencies"));
    let mut out: HashMap<String, Vec<Declared>> = HashMap::new();
    for (key, value, kind) in declarations(manifest) {
        let from_workspace = value.get("workspace").and_then(Value::as_bool) == Some(true);
        let value = if from_workspace {
            shared.and_then(|s| s.get(key))
        } else {
            Some(value)
        };
        let field = |name: &str| value.and_then(|v| v.get(name)).and_then(Value::as_str);
        let has = |name: &str| value.is_some_and(|v| v.get(name).is_some());
        let package = field("package").unwrap_or(key);
        out.entry(package.to_string()).or_default().push(Declared {
            requirement: value
                .and_then(Value::as_str)
                .or(field("version"))
                .and_then(requirement),
            origin: if has("git") {
                Origin::Git
            } else if has("path") {
                Origin::Path
            } else if has("registry") || has("registry-index") {
                Origin::Registry
            } else {
                // A patch elsewhere can put a private package in the place of a public one.
                Origin::Unnamed
            },
            kind,
            inherited: from_workspace,
        });
    }
    out
}
