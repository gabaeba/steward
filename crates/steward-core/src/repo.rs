//! What reading a registered repository finds (ADR-031): its projects, their packages and where
//! each came from, and the versions of tools it asks for (ADR-033). Holds no address, token, integrity
//! hash or path from a file.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::version::{Scheme, compare};

/// Which reader makes a [`Reading`] today. Counts up when one learns to see what the last one did not.
pub const READER: u32 = 5;
/// The first one that saw every owner of the repository's own packages.
const OWNERS: u32 = 4;
/// The first one that kept who needs a package and where a requirement stands.
const PLACES: u32 = 5;

/// The last reading of one repository, stored as JSON.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reading {
    /// The [`READER`] that made it. 0: one from before there was a number. An older one can lack facts without saying so.
    #[serde(default)]
    pub reader: u32,
    pub projects: Vec<Project>,
    pub left_out: Vec<LeftOut>,
    /// The owners ([`Manager::owner`]) of the repository's own packages, and of those from a local folder or
    /// another registry, in lower case: npm scopes, `@acme`, and owners of Go modules, `github.com/acme`. What
    /// they own can be private wherever it is used.
    pub own_scopes: Vec<String>,
    /// The npm scopes among them may not be all: a file that could name one was not read.
    pub scopes_unknown: bool,
    /// The same for the owners of Go modules.
    #[serde(default)]
    pub module_owners_unknown: bool,
    /// What its files ask for. `None`: read by a steward that did not look, so it is not known.
    pub demands: Option<Vec<Demand>>,
}

impl Default for Reading {
    fn default() -> Self {
        Self {
            reader: READER,
            projects: Vec::new(),
            left_out: Vec::new(),
            own_scopes: Vec::new(),
            scopes_unknown: false,
            module_owners_unknown: false,
            demands: None,
        }
    }
}

impl Reading {
    /// Whether there can be more owners of the kind this manager's packages have than it names.
    pub fn owners_unknown(&self, manager: Manager) -> bool {
        match manager {
            // An action has the owner a module on github.com has.
            Manager::Go | Manager::GithubActions => self.module_owners_unknown,
            Manager::Npm | Manager::Pnpm | Manager::Yarn | Manager::YarnClassic => {
                self.scopes_unknown
            }
            Manager::Cargo | Manager::Uv | Manager::Poetry | Manager::Python | Manager::Docker => {
                false
            }
        }
    }

    /// Whether a reader made it that did not look for every owner.
    pub fn outdated(&self) -> bool {
        self.reader < OWNERS
    }

    /// Whether it says who needs a package ([`Package::needed_by`]) and in which file a requirement stands ([`Use::file`]).
    pub fn has_places(&self) -> bool {
        self.reader >= PLACES
    }
}

/// The version of one tool that one file asks for.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Demand {
    /// Relative to the repository. `.`: files steward left out together.
    pub file: String,
    pub kind: DemandKind,
    /// `rust`, or the tool's name in a scan. Empty when the file was not read and can name any.
    pub tool: String,
    /// A version, a range or a name whose version changes (`stable`, `lts/*`), and nothing else.
    pub version: Option<String>,
    /// Why there is no version. Never quotes the file.
    pub why: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DemandKind {
    /// `rust-toolchain.toml` and the old `rust-toolchain`: a toolchain by rustup's name.
    Toolchain,
    /// `rust-version` in `Cargo.toml`: this version or a newer one.
    Minimum,
    /// `engines` in `package.json`: an npm range.
    Engines,
    /// `packageManager` in `package.json`.
    PackageManager,
    /// `.nvmrc`, `.node-version` and `.tool-versions`: a version, or the start of one.
    VersionFile,
}

impl Demand {
    /// The folder of its file, `.` at the top.
    pub fn dir(&self) -> &str {
        self.file.rsplit_once('/').map_or(".", |(dir, _)| dir)
    }

    /// Where it stands: `.nvmrc`, `engines in a/package.json`.
    pub fn place(&self) -> String {
        let field = match self.kind {
            DemandKind::Toolchain | DemandKind::VersionFile => return self.file.clone(),
            DemandKind::Minimum => "rust-version",
            DemandKind::Engines => "engines",
            DemandKind::PackageManager => "packageManager",
        };
        format!("{field} in {}", self.file)
    }

    /// What it asks for, `at least 1.100`.
    pub fn asks(&self) -> Option<String> {
        let version = self.version.as_ref()?;
        Some(match self.kind {
            DemandKind::Minimum => format!("at least {version}"),
            _ => version.clone(),
        })
    }
}

impl Demand {
    /// `rust 1.100.1`, or why it is not known.
    pub fn text(&self) -> String {
        let tool = if self.tool.is_empty() {
            "tools"
        } else {
            &self.tool
        };
        match (self.asks(), &self.why) {
            (Some(asks), _) => format!("{tool} {asks}"),
            (None, why) => format!(
                "{tool}, not known: {}",
                why.as_deref().unwrap_or("not read")
            ),
        }
    }
}

/// A file or folder steward did not read, or read only in part, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeftOut {
    /// Relative to the repository, `.` for all of it.
    pub file: String,
    pub why: String,
}

impl LeftOut {
    pub fn new(file: impl Into<String>, why: impl Into<String>) -> Self {
        Self {
            file: file.into(),
            why: why.into(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Manager {
    Cargo,
    Npm,
    Pnpm,
    /// Yarn 2 and later.
    Yarn,
    /// Yarn 1, whose lock file has other contents: it says where each package is from.
    YarnClassic,
    Go,
    Uv,
    Poetry,
    /// The files every Python tool reads: `pylock.toml`, and `pyproject.toml` without a lock file.
    Python,
    /// The actions and reusable workflows that GitHub Actions' workflows, and a repository's own actions, use.
    GithubActions,
    /// The images that Dockerfiles, Compose files, workflows and a repository's own actions ask for.
    Docker,
}

impl Manager {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cargo => "cargo",
            Self::Npm => "npm",
            Self::Pnpm => "pnpm",
            Self::Yarn | Self::YarnClassic => "yarn",
            Self::Go => "go",
            Self::Uv => "uv",
            Self::Poetry => "poetry",
            Self::Python => "python",
            Self::GithubActions => "github-actions",
            Self::Docker => "docker",
        }
    }

    /// Whether single files name its packages, and no folder asks for them: a project's members are then files.
    pub fn by_file(self) -> bool {
        matches!(self, Self::GithubActions | Self::Docker)
    }

    /// How the versions of its packages compare.
    pub fn scheme(self) -> Scheme {
        match self {
            Self::Cargo | Self::Npm | Self::Pnpm | Self::Yarn | Self::YarnClassic => Scheme::Semver,
            Self::Go => Scheme::Go,
            Self::GithubActions | Self::Docker => Scheme::Tag,
            Self::Uv | Self::Poetry | Self::Python => Scheme::Pep440,
        }
    }

    /// What of a package's name says whose it is. `None` where names say nothing about that. The owner of an action
    /// is written as that of a Go module: `github.com/acme` for `acme/tool`.
    pub fn owner(self, name: &str) -> Option<Cow<'_, str>> {
        match self {
            Self::Npm | Self::Pnpm | Self::Yarn | Self::YarnClassic => scope(name).map(Cow::from),
            Self::Go => module_owner(name).map(Cow::from),
            Self::GithubActions => {
                let (owner, _) = name.split_once('/')?;
                Some(format!("github.com/{owner}").into())
            }
            Self::Cargo | Self::Uv | Self::Poetry | Self::Python | Self::Docker => None,
        }
    }
}

/// One lock file and the folders it covers, or one manifest that no lock file covers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Project {
    pub manager: Manager,
    /// `.` or `a/b`, relative to the repository.
    pub dir: String,
    /// `None`: only what the manifest declares, so no package has a version.
    pub lock: Option<Lock>,
    /// The project's own packages, by folder relative to the repository. Files where single ones name the packages
    /// ([`Manager::by_file`]).
    pub members: Vec<String>,
    pub packages: Vec<Package>,
    /// The lock file also covers a package from a local folder or a folder outside the repository. What
    /// no member asks for can be what that one needs.
    pub covers_others: bool,
    /// Folders of the repository that the lock file covers and whose manifest was not read: another
    /// repository inside this one, for example. What they ask for is theirs. For GitHub Actions the lock file that pins
    /// the tags of its workflows, when there is one: steward does not read it.
    pub unread: Vec<String>,
}

/// Which packages of a project a list shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Show {
    /// Those a member asks for itself.
    Direct,
    Indirect,
    All,
    /// Those the lock file has in more than one version.
    Several,
}

impl Project {
    /// `Cargo.lock (format 4)`, `go.mod (go 1.26)`.
    pub fn lock_text(&self) -> String {
        match (&self.lock, self.manager) {
            (Some(l), Manager::Go) => format!("{} (go {})", l.file, l.version),
            (Some(l), _) => format!("{} (format {})", l.file, l.version),
            (None, Manager::GithubActions) => "what its workflows and own actions use".into(),
            (None, Manager::Docker) => {
                "what its Dockerfiles, Compose files and workflows use".into()
            }
            (None, _) => "no lock file read: only what the manifests declare".into(),
        }
    }

    /// `782 packages, 66 direct`, `5 actions in 3 files`, `1 image in 1 file`.
    pub fn counted(&self) -> String {
        let plural = |n: usize, one: &str| format!("{n} {one}{}", if n == 1 { "" } else { "s" });
        let n = self.packages.len();
        let what = match self.manager {
            Manager::GithubActions => "action",
            Manager::Docker => "image",
            _ => return format!("{}, {} direct", plural(n, "package"), self.direct()),
        };
        format!(
            "{} in {}",
            plural(n, what),
            plural(self.members.len(), "file")
        )
    }

    /// How many packages its members ask for themselves.
    pub fn direct(&self) -> usize {
        self.packages
            .iter()
            .filter(|p| !p.used_by.is_empty())
            .count()
    }

    /// The positions of the packages `show` lists whose name has `search` in it, in any case.
    pub fn listed(&self, show: Show, search: &str) -> Vec<usize> {
        let several: BTreeSet<&str> = match show {
            Show::Several => self
                .several_versions()
                .into_iter()
                .map(|(n, _)| n)
                .collect(),
            _ => BTreeSet::new(),
        };
        let search = search.to_lowercase();
        let listed = |p: &Package| {
            (match show {
                Show::Direct => !p.used_by.is_empty(),
                Show::Indirect => p.used_by.is_empty(),
                Show::All => true,
                Show::Several => several.contains(p.name.as_str()),
            }) && p.name.to_lowercase().contains(&search)
        };
        let all = self.packages.iter().enumerate();
        all.filter(|(_, p)| listed(p)).map(|(n, _)| n).collect()
    }

    /// The packages its lock file has in more than one version, by name, each with its versions from the
    /// oldest on. Often necessary, so it says nothing about the project.
    pub fn several_versions(&self) -> Vec<(&str, Vec<&str>)> {
        let mut all: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
        for p in &self.packages {
            all.entry(&p.name).or_default().extend(p.version.as_deref());
        }
        let several = all.into_iter().filter(|(_, versions)| versions.len() > 1);
        several
            .map(|(name, versions)| {
                let mut versions: Vec<&str> = versions.into_iter().collect();
                versions.sort_by(|a, b| {
                    compare(self.manager.scheme(), a, b).unwrap_or(std::cmp::Ordering::Equal)
                });
                (name, versions)
            })
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lock {
    /// Relative to the repository.
    pub file: String,
    /// The version of the lock file's format. For `go.mod` the version of Go it names, which decides how it is
    /// read.
    pub version: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Package {
    pub name: String,
    pub version: Option<String>,
    /// What the file names in the place of a version: a tag, a branch, a commit or a digest. None of them is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    pub origin: Origin,
    /// The members that ask for it themselves. Empty: only another package needs it.
    pub used_by: Vec<Use>,
    /// Who else needs it. `None`: the lock file does not say it, or steward did not look.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub needed_by: Option<Vec<Needed>>,
}

/// Another package of the lock file that needs one, or a manifest of the repository that wants it beside its own package.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Needed {
    /// The package's name, or the manifest's path.
    pub name: String,
    /// `None`: a manifest of the repository, with a peer dependency.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// The version range it asks for. `None`: the lock file does not have it, or it is no plain range.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requirement: Option<String>,
    /// It has to be there beside it, in one version for all.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub peer: bool,
}

impl Needed {
    /// `gpui 0.3.0`.
    pub fn text(&self) -> String {
        match &self.version {
            Some(v) => format!("{} {v}", self.name),
            None => self.name.clone(),
        }
    }
}

impl Package {
    /// The version, or the reference in its place.
    pub fn named(&self) -> Option<&str> {
        self.version.as_deref().or(self.reference.as_deref())
    }

    /// [`Self::named`] for a line: `1.2.3`, `v4`, `commit 3d3c42e5aac5`.
    pub fn shown(&self) -> Option<String> {
        self.named().map(short)
    }

    /// How it is asked for and where it is from when that is not the public registry: `normal ^1.2`,
    /// `indirect`, `git`. `own_scopes`: [`Reading::own_scopes`].
    pub fn about(&self, manager: Manager, own_scopes: &[String]) -> Vec<String> {
        let mut about: Vec<String> = Vec::new();
        if manager.by_file() {
            const NAMED: usize = 3;
            let files: Vec<&str> = self.used_by.iter().map(|u| u.member.as_str()).collect();
            let more = files.len().saturating_sub(NAMED);
            let first = files[..files.len() - more].join(", ");
            about.push(match more {
                0 => format!("in {first}"),
                n => format!("in {first} and {n} more"),
            });
            if self.origin != Origin::Unnamed {
                about.push(self.origin.text().into());
            }
            about.extend(self.own(manager, own_scopes).map(String::from));
            return about;
        }
        for u in &self.used_by {
            let text = match &u.requirement {
                Some(req) => format!("{} {req}", u.kind.as_str()),
                None => u.kind.as_str().to_string(),
            };
            if !about.contains(&text) {
                about.push(text);
            }
        }
        if about.is_empty() {
            about.push("indirect".into());
        }
        if self.origin != Origin::Public {
            about.push(self.origin.text().into());
        }
        about.extend(self.own(manager, own_scopes).map(String::from));
        about
    }

    /// What to say when it has the owner of the repository's own packages.
    pub fn own(&self, manager: Manager, own_scopes: &[String]) -> Option<&'static str> {
        let owner = manager.owner(&self.name)?;
        own_scopes
            .iter()
            .any(|o| o.eq_ignore_ascii_case(&owner))
            .then_some(match manager {
                Manager::Go | Manager::GithubActions => {
                    "of the owner of the repository's own modules"
                }
                _ => "in a scope of the repository's own",
            })
    }
}

/// A commit or a digest cut to what people compare: `commit 3d3c42e5aac5`, `16@sha256:6ff07edce877`. Anything else as it is.
pub fn short(named: &str) -> String {
    if is_commit(named) {
        return format!("commit {}", &named[..12]);
    }
    let is_hash = |h: &str| h.len() >= 32 && h.bytes().all(|b| b.is_ascii_hexdigit());
    match named.rsplit_once(':').filter(|(_, hash)| is_hash(hash)) {
        Some((before, hash)) => format!("{before}:{}", &hash[..12]),
        None => named.to_string(),
    }
}

/// Whether a reference is a whole commit, by SHA-1 or SHA-256. GitHub Actions takes no shorter one.
pub fn is_commit(reference: &str) -> bool {
    matches!(reference.len(), 40 | 64) && reference.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The scope of an npm package's name, `@acme`.
pub fn scope(name: &str) -> Option<&str> {
    let (scope, _) = name.split_once('/')?;
    scope.starts_with('@').then_some(scope)
}

/// The owner of a Go module: `github.com/acme` on a host many share, elsewhere the whole host, since whoever
/// has it has all of it. `None` for a name without a host, which only a local folder can have.
pub fn module_owner(module: &str) -> Option<&str> {
    const SHARED: [&str; 3] = ["github.com", "gitlab.com", "bitbucket.org"];
    let host = module.split('/').next().filter(|h| h.contains('.'))?;
    if !SHARED.iter().any(|s| s.eq_ignore_ascii_case(host)) {
        return Some(host);
    }
    let second = module[host.len()..].match_indices('/').nth(1);
    Some(second.map_or(module, |(i, _)| &module[..host.len() + i]))
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Use {
    /// The member's folder, as in [`Project::members`].
    pub member: String,
    pub kind: UseKind,
    /// The declared version range. `None` when there is none, or it is not a plain range.
    pub requirement: Option<String>,
    /// The manifest that has the range, when it is not the member's own: `workspace = true` takes it from the workspace's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
}

impl Use {
    /// `^1.2.0 (normal)`.
    pub fn text(&self) -> String {
        if self.kind == UseKind::Named {
            return self.kind.as_str().into();
        }
        let requirement = self.requirement.as_deref();
        let requirement = requirement.unwrap_or("not a plain version range");
        format!("{requirement} ({})", self.kind.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UseKind {
    Normal,
    Dev,
    Build,
    Optional,
    /// A file names it, and says nothing else about it.
    Named,
}

impl UseKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Dev => "dev",
            Self::Build => "build",
            Self::Optional => "optional",
            Self::Named => "named there",
        }
    }
}

/// Where a package came from. Only [`Origin::Public`] was proven to be the ecosystem's public
/// registry; whatever is unclear is something else.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    Public,
    Unnamed,
    Registry,
    Git,
    Url,
    Path,
    /// Another module is used in its place, whichever version it asks for.
    Replaced,
}

impl Origin {
    pub fn text(self) -> &'static str {
        match self {
            Self::Public => "public registry",
            Self::Unnamed => "registry not known",
            Self::Registry => "another registry",
            Self::Git => "git",
            Self::Url => "a download address",
            Self::Path => "a local folder",
            Self::Replaced => "a module that replaces it",
        }
    }
}

/// The demands that ask for the same, together, in the order of the first of each.
pub fn alike<'a>(demands: impl IntoIterator<Item = &'a Demand>) -> Vec<Vec<&'a Demand>> {
    let what = |d: &'a Demand| (d.kind, &d.tool, &d.version, &d.why);
    let mut out: Vec<Vec<&Demand>> = Vec::new();
    for d in demands {
        match out.iter_mut().find(|g| what(g[0]) == what(d)) {
            Some(g) => g.push(d),
            None => out.push(vec![d]),
        }
    }
    out
}

/// Where demands of one kind stand: `engines in a/package.json, b/package.json and 3 more`.
pub fn places(alike: &[&Demand]) -> String {
    const NAMED: usize = 3;
    let mut out = alike.first().map(|d| d.place()).unwrap_or_default();
    for d in alike.iter().take(NAMED).skip(1) {
        out.push_str(&format!(", {}", d.file));
    }
    if alike.len() > NAMED {
        out.push_str(&format!(" and {} more", alike.len() - NAMED));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packages_in_several_versions_from_the_oldest() {
        let package = |name: &str, version: Option<&str>, origin| Package {
            name: name.into(),
            version: version.map(String::from),
            reference: None,
            origin,
            used_by: Vec::new(),
            needed_by: None,
        };
        let project = Project {
            manager: Manager::Cargo,
            dir: ".".into(),
            lock: None,
            members: Vec::new(),
            packages: vec![
                package("syn", Some("2.0.100"), Origin::Public),
                package("syn", Some("10.0.0"), Origin::Public),
                package("syn", Some("1.0.109"), Origin::Public),
                package("once", Some("1.0.0"), Origin::Public),
                package("twice", Some("1.0.0"), Origin::Public),
                package("twice", Some("1.0.0"), Origin::Git),
                package("declared", None, Origin::Unnamed),
            ],
            covers_others: false,
            unread: Vec::new(),
        };
        assert_eq!(
            project.several_versions(),
            [("syn", vec!["1.0.109", "2.0.100", "10.0.0"])]
        );
    }

    #[test]
    fn whose_a_package_is() {
        for (manager, name, owner) in [
            (Manager::Npm, "@acme/x", Some("@acme")),
            (Manager::Npm, "lodash.merge", None),
            (Manager::Cargo, "serde", None),
            (Manager::Go, "github.com/acme/x", Some("github.com/acme")),
            (
                Manager::Go,
                "github.com/acme/x/v2/y",
                Some("github.com/acme"),
            ),
            (
                Manager::Go,
                "gitlab.com/acme/team/x",
                Some("gitlab.com/acme"),
            ),
            (Manager::Go, "GitHub.com/acme/x", Some("GitHub.com/acme")),
            (Manager::Go, "github.com/acme", Some("github.com/acme")),
            (Manager::Go, "github.com", Some("github.com")),
            (Manager::Go, "go.acme.example/x", Some("go.acme.example")),
            (Manager::Go, "go.acme.example", Some("go.acme.example")),
            (Manager::Go, "mytool/x", None),
            (Manager::GithubActions, "acme/tool", Some("github.com/acme")),
        ] {
            assert_eq!(manager.owner(name).as_deref(), owner, "{name}");
        }
    }

    #[test]
    fn demands_that_ask_for_the_same_are_told_once() {
        let engines = |file: &str, version: &str| Demand {
            file: file.into(),
            kind: DemandKind::Engines,
            tool: "node".into(),
            version: Some(version.into()),
            why: None,
        };
        let files = [
            "package.json",
            "a/package.json",
            "b/package.json",
            "c/package.json",
        ];
        let mut all: Vec<Demand> = files.iter().map(|f| engines(f, ">=20")).collect();
        all.insert(1, engines("d/package.json", ">=22"));
        let told: Vec<String> = alike(&all).iter().map(|g| places(g)).collect();
        assert_eq!(
            told,
            [
                "engines in package.json, a/package.json, b/package.json and 1 more",
                "engines in d/package.json"
            ]
        );
    }
}
