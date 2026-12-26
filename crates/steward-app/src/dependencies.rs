//! What of a registered repository an online check may ask about (ADR-032). [`choose`] alone decides
//! it, from `repositories.json` as it is at that moment and the stored reading. It contacts nothing
//! and looks at no repository. What it returns remembers what it was made from, and a check sends
//! nothing when that is something else by then ([`Named::unchanged`]).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::Serialize;
use steward_core::evidence::{Release, Releases};
use steward_core::range::Range;
use steward_core::repo::{Manager, Origin, Package, Project, Reading, Use, short};
use steward_core::version::{Scheme, compare, is_prerelease};
use steward_core::{ecosystem, text};
use steward_online::{Source, github, parse};
use steward_store::Store;

use crate::check::{self, CheckOptions, NotAsked};
use crate::migration;
use crate::repos::{self, Repositories, Repository};
use crate::settings::Settings;

const PRE_RELEASE: &str = "the locked version is a pre-release, and steward keeps only releases";
const OTHER_SETTINGS: &str = "the settings changed since the list was made; run the check again";

/// A reading older than this is shown with the advice to read the repository again.
const OLD_READING_MS: i64 = 24 * 3600 * 1000;

/// Crates that need one, each in one version, asked about in one check (ADR-040). The next one asks about others.
pub const MAX_NEEDING: usize = 30;

/// The one package a check is about, and nothing else of the repositories it names: what its migration plan needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub package: String,
    /// `owner/name` on GitHub to ask for release notes, in the place of the one its registry names.
    pub notes_from: Option<String>,
}

impl Step {
    pub fn new(package: &str, notes_from: Option<&str>) -> Result<Self> {
        let named = |r: &str| {
            github::named(r).with_context(|| {
                format!("{r:?} is no repository on GitHub; write OWNER/REPOSITORY")
            })
        };
        Ok(Self {
            package: package.into(),
            notes_from: notes_from.map(named).transpose()?,
        })
    }
}

/// The repositories a check names. The default names none.
#[derive(Debug, Default)]
pub struct Named {
    made_from: Option<MadeFrom>,
    pub repositories: Vec<Chosen>,
    /// Set when it is about one package only.
    pub step: Option<Step>,
    /// Registered repositories whose own npm scopes and owners of Go modules steward does not know, or not all of
    /// them.
    pub scopes_unknown: Vec<String>,
}

/// What decided what is sent.
#[derive(Debug)]
struct MadeFrom {
    /// The settings file, with `repositories.json` beside it.
    config: PathBuf,
    repos: Repositories,
    opts: CheckOptions,
}

/// One named repository, and what of its last reading may be asked about.
#[derive(Debug, Clone, PartialEq)]
pub struct Chosen {
    pub entry: Repository,
    /// Why nothing about it is sent. Its reading is then not even looked at.
    pub refused: Option<String>,
    /// When it was read. `None` with `refused`.
    pub read_at_ms: Option<i64>,
    /// Packages that are not asked about and files that were not read, with why.
    pub not_sent: Vec<NotAsked>,
    pub(crate) packages: Vec<Locked>,
    /// Crates that need the one of [`Named::step`]: crates.io's index says in which versions.
    pub(crate) needing: Vec<Locked>,
    stays: Vec<Stays>,
}

/// A package in a lock file that may be asked about.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Locked {
    /// The folder of its lock file, below the repository.
    pub project: String,
    pub manager: Manager,
    pub name: String,
    /// For an action the reference its file names.
    pub version: String,
    /// A lock file steward did not read decides which commit a tag or a branch is.
    pub pinned_elsewhere: bool,
    /// Empty: only another package needs it.
    pub used_by: Vec<Use>,
}

/// How a repository uses a package a check asked about.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Dependency {
    pub repository: String,
    /// The folder of its lock file, below the repository.
    pub project: String,
    /// Whose lock file it is: a folder can have those of several managers.
    #[serde(skip)]
    pub manager: Option<Manager>,
    /// The members that ask for it themselves. Empty: only another package needs it, and then only
    /// its advisories are asked for.
    pub used_by: Vec<Use>,
    /// The newest version that all their requirements allow, which can be the locked one.
    pub allowed: Option<String>,
    /// Why that is not known, when its registry answered.
    pub allowed_unknown: Option<String>,
    /// What the files name an action by: a tag, a branch or a commit. `None` for a package with a version.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    /// The version that is, by GitHub's tags.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stands_for: Option<String>,
    /// The newest version of all.
    pub newest: Option<String>,
    /// The registry's answer names the locked version, so it is known whether it was withdrawn.
    pub locked_listed: bool,
}

impl Dependency {
    /// Whether it is this very package of this lock file.
    pub fn is_in(&self, project: &Project) -> bool {
        self.project == project.dir && self.manager == Some(project.manager)
    }

    pub fn is_direct(&self) -> bool {
        !self.used_by.is_empty()
    }

    /// What its members require, `^1.2 and 1.2.3`.
    pub fn requirement(&self) -> String {
        let all: BTreeSet<&str> = self
            .used_by
            .iter()
            .filter_map(|u| u.requirement.as_deref())
            .collect();
        all.into_iter().collect::<Vec<_>>().join(" and ")
    }
}

/// Works out what a check with `opts`, from the settings file at `config`, may ask about the repositories
/// `names` of the `repositories.json` beside it. An invalid file, an unknown name and a repository that was
/// not read yet are errors.
pub fn choose(
    config: &Path,
    store: &Store,
    names: &[String],
    opts: &CheckOptions,
) -> Result<Named> {
    choose_for(config, store, names, None, opts)
}

/// [`choose`], and with `step` only what the plan for that one package needs of it. It never adds to what `choose` allows.
pub fn choose_for(
    config: &Path,
    store: &Store,
    names: &[String],
    step: Option<Step>,
    opts: &CheckOptions,
) -> Result<Named> {
    let repos = Repositories::load(&repos::path(config))?;
    let owners = known_owners(&repos, store)?;
    let mut repositories: Vec<Chosen> = Vec::new();
    let mut needing: BTreeMap<(String, String), bool> = BTreeMap::new();
    for name in names {
        let entry = repos.find(name)?;
        if repositories.iter().any(|c| c.entry == *entry) {
            continue;
        }
        let mut chosen = Chosen {
            entry: entry.clone(),
            refused: repos.never_online(entry),
            read_at_ms: None,
            not_sent: Vec::new(),
            packages: Vec::new(),
            needing: Vec::new(),
            stays: Vec::new(),
        };
        if chosen.refused.is_none() {
            let stored = repos.last(Some(store), entry)?.with_context(|| {
                format!(
                    "{0} has not been read yet; run `steward repo scan {0}`",
                    entry.name
                )
            })?;
            chosen.read_at_ms = Some(stored.read_at_ms);
            (chosen.packages, chosen.stays) = sorted_out(entry, &stored.reading, &owners, opts);
            if let Some(step) = &step {
                needing.extend(chosen.narrow(step, &stored.reading, store)?);
            }
        }
        repositories.push(chosen);
    }
    // What was never answered first, so that each gets its turn.
    let mut needing: Vec<_> = needing.into_iter().map(|(of, a)| (a, of)).collect();
    needing.sort();
    needing.truncate(MAX_NEEDING);
    for c in &mut repositories {
        let asked = |l: &Locked| {
            needing
                .iter()
                .any(|(_, (n, v))| (n, v) == (&l.name, &l.version))
        };
        c.needing.retain(asked);
    }
    // A name can be sent for one lock file and stay for another. Its line then says which one stays.
    let packages = || repositories.iter().flat_map(|c| &c.packages);
    let of = |p: &Locked| (registry(p.manager).0, p.name.clone());
    let names: HashSet<_> = packages().map(of).collect();
    let versions: HashSet<_> = packages().map(|p| (of(p), p.version.clone())).collect();
    let line = |s: &Stays| match (&s.package, &s.version) {
        (package, _) if !names.contains(package) => package.1.clone(),
        (package, None) => format!("{} of {}", package.1, s.project),
        (package, Some(v)) if versions.contains(&(package.clone(), v.clone())) => {
            format!("{} {} (another use of it is sent)", package.1, short(v))
        }
        (package, Some(v)) => format!("{} {}", package.1, short(v)),
    };
    let not_sent = |left: &Vec<Stays>| -> Vec<NotAsked> {
        let mut by_reason: BTreeMap<&str, BTreeSet<String>> = BTreeMap::new();
        for s in left {
            by_reason.entry(&s.why).or_default().insert(line(s));
        }
        let one = |(reason, names): (&str, BTreeSet<String>)| NotAsked {
            reason: reason.to_string(),
            names: names.into_iter().collect(),
        };
        by_reason.into_iter().map(one).collect()
    };
    let not_sent: Vec<_> = repositories.iter().map(|c| not_sent(&c.stays)).collect();
    for (c, not_sent) in std::iter::zip(&mut repositories, not_sent) {
        c.not_sent = not_sent;
    }
    Ok(Named {
        made_from: Some(MadeFrom {
            config: config.to_path_buf(),
            repos,
            opts: opts.clone(),
        }),
        repositories,
        step,
        scopes_unknown: owners.not_all_known,
    })
}

/// A package that is not asked about, or a file that was not read.
#[derive(Debug, Clone, PartialEq)]
struct Stays {
    why: String,
    /// The lock file and where the package came from. `None` for a file.
    of: Option<(Manager, Origin)>,
    /// The ecosystem, empty for a file, and the name.
    package: (&'static str, String),
    /// Or the reference in its place ([`Package::named`]).
    version: Option<String>,
    project: String,
}

/// What of a reading may be asked about, and what stays.
fn sorted_out(
    entry: &Repository,
    reading: &Reading,
    owners: &Owners,
    opts: &CheckOptions,
) -> (Vec<Locked>, Vec<Stays>) {
    let (mut packages, mut stays) = (Vec::new(), Vec::new());
    for p in &reading.projects {
        let gate = Gate::new(entry, reading, p, owners, opts);
        for package in &p.packages {
            match gate.lets(package) {
                Ok(locked) => packages.push(locked),
                Err(why) => stays.push(Stays {
                    why,
                    of: Some((p.manager, package.origin)),
                    package: (registry(p.manager).0, package.name.clone()),
                    version: package.named().map(String::from),
                    project: p.dir.clone(),
                }),
            }
        }
    }
    stays.extend(reading.left_out.iter().map(|l| Stays {
        why: format!("not read: {}", l.why),
        of: None,
        package: ("", l.file.clone()),
        version: None,
        project: String::new(),
    }));
    (packages, stays)
}

/// [`sendable`] for the packages of one lock file: what a check may ask about, and so whose public answers count.
pub(crate) struct Gate<'a> {
    entry: &'a Repository,
    project: &'a Project,
    unread: HashSet<&'a String>,
    owners: &'a Owners,
    owners_unknown: bool,
    opts: &'a CheckOptions,
}

impl<'a> Gate<'a> {
    pub(crate) fn new(
        entry: &'a Repository,
        reading: &Reading,
        project: &'a Project,
        owners: &'a Owners,
        opts: &'a CheckOptions,
    ) -> Self {
        Self {
            entry,
            project,
            unread: project.unread.iter().collect(),
            owners,
            owners_unknown: reading.owners_unknown(project.manager),
            opts,
        }
    }

    pub(crate) fn lets(&self, package: &Package) -> Result<Locked, String> {
        let (unread, unknown) = (&self.unread, self.owners_unknown);
        sendable(
            self.entry,
            self.project,
            package,
            unread,
            self.owners,
            unknown,
            self.opts,
        )
    }
}

/// The package as it may be asked about, or why it may not. What is not proven to be public ends here.
fn sendable(
    entry: &Repository,
    project: &Project,
    package: &Package,
    unread: &HashSet<&String>,
    owners: &Owners,
    owners_unknown: bool,
    opts: &CheckOptions,
) -> Result<Locked, String> {
    let Some(source) = registry(project.manager).1 else {
        return Err(
            "an image: no file says whether one is public, and steward asks no source about them"
                .into(),
        );
    };
    match package.origin {
        Origin::Public | Origin::Unnamed => {}
        Origin::Registry | Origin::Git | Origin::Url | Origin::Path | Origin::Replaced => {
            return Err(format!("from {}", package.origin.text()));
        }
    }
    // The file that names an action is all there is about it.
    let has = project.lock.is_some() || project.manager.by_file();
    let Some(version) = package.named().filter(|_| has) else {
        return Err("without a lock file, which would say its version and where it is from".into());
    };
    match confirmation(entry, project.manager) {
        // Every name, also where an address in the lock file looks public.
        Some(Err(why)) => return Err(why.into()),
        None if package.origin == Origin::Unnamed => return Err(package.origin.text().into()),
        _ => {}
    }
    let owner = project.manager.owner(&package.name);
    if let Some(owner) = owner.filter(|o| !entry.frees(o)) {
        let (own, unknown) = match project.manager {
            Manager::Go | Manager::GithubActions => (
                "of the owner of a registered repository's own modules, which counts as private unless \
                 \"public_scopes\" in this repository's entry names it",
                "of an owner that can be the repository's own: not every file that names one was read, or a \
                 workspace uses a folder that was not; \"public_scopes\" in this repository's entry can name it",
            ),
            _ => (
                "in the npm scope of a registered repository's own packages, which counts as private \
                 unless \"public_scopes\" in this repository's entry names it",
                "in an npm scope that can be the repository's own: not every file that names one was read, a \
                 lock file names a folder whose package can have another name, or a registry stands in for \
                 npm's; \"public_scopes\" in this repository's entry can name it",
            ),
        };
        if owners.private.contains(&owner.to_lowercase()) {
            return Err(own.into());
        }
        if owners_unknown {
            return Err(unknown.into());
        }
        if !owners.outdated.is_empty() {
            return Err(format!(
                "can be of a registered repository's own scope or owner: an earlier steward read {0} and did not \
                 look for all of them; `steward repo scan {0}` reads again, and `steward repo remove` forgets one \
                 that is gone",
                owners.outdated.join(" ")
            ));
        }
    }
    // Such a folder can be a professional project, and the lock file does not say whose the packages are
    // that no member steward read asks for.
    // ponytail: all of them; follow the lock file's graph if projects with path dependencies need more.
    let read = |u: &Use| !unread.contains(&u.member);
    if (project.covers_others || !unread.is_empty()) && !package.used_by.iter().any(read) {
        return Err(
            "not required by a part of the repository that was read, and the lock file also covers another \
             folder, which can be what needs them"
                .into(),
        );
    }
    if opts.excludes(&package.name) {
        return Err("excluded in the settings".into());
    }
    if parse::package_url(source, &package.name).is_none() {
        return Err("not a name its registry could have".into());
    }
    // A reference is no version, and is never sent.
    if !project.manager.by_file() && compare(project.manager.scheme(), version, version).is_none() {
        return Err("the locked version cannot be read".into());
    }
    Ok(Locked {
        project: project.dir.clone(),
        manager: project.manager,
        name: package.name.clone(),
        version: version.to_string(),
        pinned_elsewhere: project.manager.by_file() && !project.unread.is_empty(),
        used_by: package.used_by.clone(),
    })
}

/// For a manager whose lock file cannot say which registry a package is from: whether the entry confirms the
/// public one, or why nothing is sent without that. `None`: the lock file has to prove it, whatever the entry says.
fn confirmation(
    entry: &Repository,
    manager: Manager,
) -> Option<std::result::Result<(), &'static str>> {
    let (confirmed, why) = match manager {
        Manager::Cargo | Manager::Npm | Manager::YarnClassic | Manager::Uv | Manager::Python => {
            return None;
        }
        // Nothing would make one be sent: [`registry`] has no source for them.
        Manager::Docker => return None,
        Manager::GithubActions => (
            entry.public_github_actions,
            "not known to be public: no file says it, and \"public_github_actions\": true in the repository's \
             entry of repositories.json would confirm it",
        ),
        Manager::Pnpm => (
            entry.public_npm_registry,
            "registry not known: pnpm's lock file does not say it, and \"public_npm_registry\": true \
             in the repository's entry of repositories.json would confirm npm's public one",
        ),
        Manager::Yarn => (
            entry.public_npm_registry,
            "registry not known: the lock file of Yarn 2 and later does not say it, and \
             \"public_npm_registry\": true in the repository's entry of repositories.json would confirm npm's \
             public one",
        ),
        Manager::Poetry => (
            entry.public_pypi,
            "index not known: poetry.lock names one only when it is not PyPI, or what stands in for it, and \
             \"public_pypi\": true in the repository's entry of repositories.json would confirm PyPI",
        ),
        Manager::Go => (
            entry.public_go_modules,
            "not known to be public: Go's files do not say it, and \"public_go_modules\": true in the \
             repository's entry of repositories.json would confirm it",
        ),
    };
    Some(if confirmed { Ok(()) } else { Err(why) })
}

/// What the readings of all registered repositories say about whose packages are private.
pub(crate) struct Owners {
    /// The npm scopes and owners of Go modules, in lower case, that are the own ones of some registered repository
    /// and that its entry does not call public.
    private: HashSet<String>,
    /// The repositories without a reading, or with one that does not tell all of them.
    not_all_known: Vec<String>,
    /// Those of them whose reading does not say so: an earlier steward made it.
    outdated: Vec<String>,
}

/// Works out [`Owners`]. Every reading counts, named in the check or not and also of professional
/// repositories that may be read: a private package stays private where another repository uses it.
pub(crate) fn known_owners(repos: &Repositories, store: &Store) -> Result<Owners> {
    let mut out = Owners {
        private: HashSet::new(),
        not_all_known: Vec::new(),
        outdated: Vec::new(),
    };
    for r in &repos.list {
        let Some(s) = repos.last(Some(store), r)? else {
            out.not_all_known.push(r.name.clone());
            continue;
        };
        let reading = s.reading;
        if reading.scopes_unknown || reading.module_owners_unknown || reading.outdated() {
            out.not_all_known.push(r.name.clone());
        }
        if reading.outdated() {
            out.outdated.push(r.name.clone());
        }
        let own = reading.own_scopes.into_iter();
        out.private.extend(own.filter(|s| !r.frees(s)));
    }
    Ok(out)
}

/// The ecosystem of a manager's packages, and the registry that serves it. Without one nothing is ever asked.
pub(crate) fn registry(manager: Manager) -> (&'static str, Option<Source>) {
    match manager {
        Manager::Cargo => (ecosystem::CRATES_IO, Some(Source::CratesIo)),
        Manager::Npm | Manager::Pnpm | Manager::Yarn | Manager::YarnClassic => {
            (ecosystem::NPM, Some(Source::Npm))
        }
        Manager::Go => (ecosystem::GO, Some(Source::GoProxy)),
        Manager::Uv | Manager::Poetry | Manager::Python => (ecosystem::PYPI, Some(Source::PyPi)),
        Manager::GithubActions => (ecosystem::GITHUB_ACTIONS, Some(Source::GitHub)),
        Manager::Docker => (ecosystem::DOCKER, None),
    }
}

impl Named {
    /// The crates asked about only for what they need.
    pub(crate) fn needing(&self) -> impl Iterator<Item = &Locked> {
        self.repositories.iter().flat_map(|c| &c.needing)
    }

    /// An error unless `opts` are the options this was made with: a list and its check have one answer to
    /// what is excluded.
    pub(crate) fn made_with(&self, opts: &CheckOptions) -> Result<()> {
        if self.made_from.as_ref().is_some_and(|m| m.opts != *opts) {
            bail!("nothing was sent: {OTHER_SETTINGS}");
        }
        Ok(())
    }

    /// An error when a file that decided what is sent is not what it was when the list was made, which can
    /// have waited for its answer for hours. A repository can have become professional since, or a
    /// folder in one, and the list itself tells to exclude names in the settings. `opts`: what the check
    /// is about to use.
    pub(crate) fn unchanged(&self, opts: &CheckOptions) -> Result<()> {
        self.made_with(opts)?;
        let Some(MadeFrom { config, repos, .. }) = &self.made_from else {
            return Ok(());
        };
        let file = repos::path(config);
        if Repositories::load(&file)? != *repos {
            bail!(
                "nothing was sent: {} changed since the list was made; run the check again",
                file.display()
            );
        }
        let now = CheckOptions::from_settings(&Settings::load(config)?, opts.refresh);
        self.made_with(&now)
    }
}

impl Chosen {
    /// Keeps the package of `step`, and the crates that need it for the one question what they accept. All of them are among
    /// what [`sendable`] let through. Returns the latter by name and version, and whether each was answered before.
    fn narrow(
        &mut self,
        step: &Step,
        reading: &Reading,
        store: &Store,
    ) -> Result<BTreeMap<(String, String), bool>> {
        let of = migration::of(reading, &step.package)
            .with_context(|| format!("nothing can be asked for a plan of {}", self.entry.name))?;
        let all = std::mem::take(&mut self.packages);
        let place = |l: &Locked| (l.project.clone(), l.manager.as_str());
        let sent: HashMap<_, &Locked> = all
            .iter()
            .map(|l| ((place(l), l.name.as_str(), l.version.as_str()), l))
            .collect();
        let find = |p: &Project, name: &str, version: Option<&String>| {
            let place = (p.dir.clone(), p.manager.as_str());
            sent.get(&(place, name, version?.as_str())).copied()
        };
        let mut needing: BTreeMap<(&str, &str), &Locked> = BTreeMap::new();
        for (p, x) in &of {
            let Some(own) = find(p, &x.name, x.version.as_ref()) else {
                continue;
            };
            if !self.packages.contains(own) {
                self.packages.push(own.clone());
            }
            let needed = x.needed_by.iter().flatten();
            for n in needed.filter(|_| p.manager == Manager::Cargo) {
                if let Some(l) = find(p, &n.name, n.version.as_ref()) {
                    needing.insert((&l.name, &l.version), l);
                }
            }
        }
        let mut answered = BTreeMap::new();
        for ((name, version), l) in needing {
            if let Some((url, subject)) = check::needs_question(name, version) {
                let stored = store.evidence(&url, &subject)?.is_some();
                answered.insert((name.to_string(), version.to_string()), stored);
                self.needing.push(l.clone());
            }
        }
        self.stays
            .retain(|s| s.package.1.eq_ignore_ascii_case(&step.package));
        Ok(answered)
    }

    /// Why no source is asked about this very package of this lock file. Another project, or another manager,
    /// can have one of the same name that is asked about.
    pub fn why_not_asked(&self, project: &Project, package: &Package) -> Option<&str> {
        if let Some(why) = &self.refused {
            return Some(why);
        }
        let this = |s: &&Stays| {
            s.of == Some((project.manager, package.origin))
                && s.project == project.dir
                && s.package.1 == package.name
                && s.version.as_deref() == package.named()
        };
        self.stays.iter().find(this).map(|s| s.why.as_str())
    }

    /// How many packages its members ask for themselves, and how many others may be asked about.
    pub fn counts(&self) -> (usize, usize) {
        let versions = |direct: bool| -> BTreeSet<(&str, &str, &str)> {
            let of = self.packages.iter();
            of.filter(|p| p.used_by.is_empty() != direct)
                .map(|p| (registry(p.manager).0, p.name.as_str(), p.version.as_str()))
                .collect()
        };
        let direct = versions(true);
        // One can be direct in one project and not in another.
        let others = versions(false).difference(&direct).count();
        (direct.len(), others)
    }

    /// `its reading of 2026-12-22 14:00 UTC (3 hours ago)`.
    pub fn reading_text(&self, now_ms: i64) -> String {
        self.read_at_ms.map_or_else(String::new, |ms| {
            let (at, age) = (text::format_utc(ms), text::ago(now_ms - ms));
            format!("its reading of {at} ({age} ago)")
        })
    }

    /// What to say about a reading that may not be what the lock files are now.
    pub fn old_text(&self, now_ms: i64) -> Option<String> {
        let old = self.read_at_ms.filter(|ms| now_ms - ms >= OLD_READING_MS)?;
        Some(format!(
            "That reading is {} old, and its lock files may have changed since: `steward repo scan {}` \
             reads them again.",
            text::ago(now_ms - old),
            self.entry.name
        ))
    }
}

/// The newest release that every requirement in `used_by` allows, or why that is not known. As the
/// package managers choose: the one the registry calls the latest when it is allowed and not older than
/// the locked one, else the highest. npm installs a deprecated one when there is no other; Cargo never
/// moves to a yanked one. The locked version when nothing newer is allowed.
pub(crate) fn newest_allowed(
    releases: &Releases,
    manager: Manager,
    locked: &str,
    used_by: &[Use],
) -> Result<String, String> {
    if let Some(why) = latest_can_be_excluded(releases, manager, locked, used_by) {
        return Err(why.into());
    }
    let read = range(manager).ok_or("a reference is no range")?;
    let mut ranges = Vec::new();
    for u in used_by {
        let Some(text) = &u.requirement else {
            return Err(format!(
                "what {} requires is not a plain version range",
                member(u)
            ));
        };
        let range = read(text).ok_or_else(|| format!("{text:?} is not a version range"))?;
        // Python's tools take a pre-release where a package has nothing else, also when no requirement names one.
        let python = manager.scheme() == Scheme::Pep440;
        let unnamed = python && is_prerelease(manager.scheme(), locked) == Some(true);
        // A lock file and a manifest of different states, or a version the manifest overrides.
        if range.allows(locked) != Some(true) && !unnamed {
            return Err(format!(
                "the locked version is outside {text}, which {} requires",
                member(u)
            ));
        }
        ranges.push(range);
    }
    let allowed = |r: &&Release| ranges.iter().all(|x| x.allows(&r.version) == Some(true));
    let good = |r: &&Release| r.withdrawn.is_none();
    let of = || releases.releases.iter().filter(allowed);
    let scheme = manager.scheme();
    let order = |r: &Release| compare(scheme, &r.version, locked);
    let latest = of().find(|r| Some(&r.version) == releases.latest.as_ref());
    let latest = latest.filter(|r| order(r).is_some_and(std::cmp::Ordering::is_ge));
    // Newest first.
    let best = latest.filter(good).or_else(|| of().find(good));
    // Go's proxy names only the latest. When that is older than the locked one, there is nothing to move to.
    if best.is_none() && releases.older_left_out && manager != Manager::Go {
        return Err("its releases are older than the ones steward keeps".into());
    }
    let newer = |r: &&Release| order(r).is_some_and(std::cmp::Ordering::is_gt);
    let deprecated = || {
        of().next()
            .filter(|_| registry(manager).1 == Some(Source::Npm))
    };
    match best.or_else(deprecated).filter(newer) {
        Some(r) => Ok(r.version.clone()),
        None if is_prerelease(scheme, locked) == Some(true) => Err(PRE_RELEASE.into()),
        None => Ok(locked.to_string()),
    }
}

/// How the requirements of a manager's packages are read. `None`: what its files name is one version
/// ([`crate::workflows::stands_for`]).
pub(crate) fn range(manager: Manager) -> Option<fn(&str) -> Option<Range>> {
    Some(match manager {
        Manager::Cargo => Range::cargo,
        Manager::Npm | Manager::Pnpm | Manager::Yarn | Manager::YarnClassic => Range::npm,
        Manager::Go => Range::go,
        Manager::Uv | Manager::Poetry | Manager::Python => Range::python,
        Manager::GithubActions | Manager::Docker => return None,
    })
}

/// Why nothing newer is known although Go's proxy names a newer version: a `go.mod` rules out versions of the module,
/// or what it asks for was not kept, and the one the proxy names can be ruled out. It names no other.
pub(crate) fn latest_can_be_excluded(
    releases: &Releases,
    manager: Manager,
    locked: &str,
    used_by: &[Use],
) -> Option<&'static str> {
    let newer = compare(Scheme::Go, releases.latest.as_ref()?, locked)?.is_gt();
    let plain = |u: &Use| {
        let range = u.requirement.as_deref().and_then(Range::go);
        matches!(range, Some(Range::Go { gaps: false, .. }))
    };
    (manager == Manager::Go && newer && !used_by.iter().all(plain)).then_some(
        "a go.mod of the project can exclude some versions of it, and steward does not know which",
    )
}

/// `the top project` or the member's folder.
fn member(u: &Use) -> &str {
    match u.member.as_str() {
        "." => "the project",
        m => m,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use steward_core::repo::UseKind;

    fn uses(requirements: &[&str]) -> Vec<Use> {
        let one = |r: &&str| Use {
            member: ".".into(),
            kind: UseKind::Normal,
            requirement: (!r.is_empty()).then(|| r.to_string()),
            file: None,
        };
        requirements.iter().map(one).collect()
    }

    /// Newest first, as they are stored. `!` marks a withdrawn one.
    fn releases(latest: &str, versions: &[&str]) -> Releases {
        let one = |v: &&str| Release {
            version: v.trim_end_matches('!').into(),
            published_ms: None,
            withdrawn: v.ends_with('!').then(|| "yanked".into()),
            runtime: None,
        };
        Releases {
            latest: Some(latest.into()),
            releases: versions.iter().map(one).collect(),
            ..Releases::default()
        }
    }

    #[test]
    fn the_newest_version_the_requirements_allow() {
        use Manager::{Cargo, Npm};
        let all = releases(
            "3.0.0",
            &["3.0.0", "2.4.0!", "2.3.0", "2.0.0", "1.9.0", "1.2.0"],
        );
        for (manager, locked, requirements, want) in [
            (Cargo, "2.0.0", &["2"][..], "2.3.0"),
            (Cargo, "2.3.0", &["2"], "2.3.0"),
            (Cargo, "1.2.0", &["1.2.0"], "1.9.0"),
            // npm means this very version.
            (Npm, "1.2.0", &["1.2.0"], "1.2.0"),
            (Npm, "1.2.0", &["^1.2.0"], "1.9.0"),
            (Npm, "1.2.0", &[">=1.2.0"], "3.0.0"),
            // Each of them has to allow it.
            (Cargo, "2.0.0", &["2", ">=2, <2.3"], "2.0.0"),
        ] {
            let got = newest_allowed(&all, manager, locked, &uses(requirements));
            assert_eq!(got.as_deref(), Ok(want), "{locked} {requirements:?}");
        }

        // npm installs the version tagged as the latest, when it is allowed.
        let tagged = releases("2.1.0", &["2.9.0", "2.1.0", "1.0.0"]);
        for (locked, requirement, want) in [
            ("2.1.0", "^2.0.0", "2.1.0"),
            ("1.0.0", ">=1", "2.1.0"),
            ("2.9.0", "^2.0.0", "2.9.0"),
            // Not back to the tagged one, and not stuck at the locked one either.
            ("2.5.0", "^2.0.0", "2.9.0"),
            ("2.1.0", ">=2.1.0 <2.1.1 || 2.9.0", "2.1.0"),
        ] {
            let got = newest_allowed(&tagged, Npm, locked, &uses(&[requirement]));
            assert_eq!(got.as_deref(), Ok(want), "{locked} {requirement}");
        }

        // Go's proxy names the latest version alone, and any newer one of a module fits.
        let latest = |v: &str| Releases {
            older_left_out: true,
            ..releases(v, &[v])
        };
        for (latest, locked, want) in [
            (latest("v1.9.0"), "v1.2.0", "v1.9.0"),
            (latest("v1.9.0"), "v1.9.0", "v1.9.0"),
            // Its author withdrew the newer one.
            (latest("v1.9.0"), "v1.9.1", "v1.9.1"),
            (
                latest("v0.1.0"),
                "v0.0.0-20240102030405-abcdefabcdef",
                "v0.1.0",
            ),
        ] {
            let got = newest_allowed(
                &latest,
                Manager::Go,
                locked,
                &uses(&[&format!(">={locked}")]),
            );
            assert_eq!(got.as_deref(), Ok(want), "{locked}");
        }
        // Which versions a project excludes is not kept. Nor is it known where the requirement was not kept, or was
        // written by an earlier steward.
        for requirement in [">=v1.2.0, some excluded", "", ">=v1.2.0, !=v1.9.0"] {
            let excluded = uses(&[">=v1.2.0", requirement]);
            let got = newest_allowed(&latest("v1.9.0"), Manager::Go, "v1.2.0", &excluded);
            assert!(
                got.is_err_and(|e| e.contains("can exclude some versions")),
                "{requirement}"
            );
        }
        let excluded = uses(&[">=v1.9.0, some excluded"]);
        let got = newest_allowed(&latest("v1.9.0"), Manager::Go, "v1.9.0", &excluded);
        assert_eq!(got.as_deref(), Ok("v1.9.0"), "nothing newer is offered");

        // Python's versions and requirements are its own. uv and Poetry do not move to a yanked one.
        let python = releases("2.4.0", &["2.4.0!", "2.3.post1", "2.3", "2.0", "1.9"]);
        for (locked, requirement, want) in [
            ("2.0", ">=2", "2.3.post1"),
            ("2.0", "^2.0", "2.3.post1"),
            ("2.0", "==2.*, !=2.3.post1", "2.3"),
            ("1.9", "~=1.9", "1.9"),
            ("1.9", "*", "2.3.post1"),
            // The pre-release was all there was, and now there is a release.
            ("2.0b1", "*", "2.3.post1"),
        ] {
            for manager in [Manager::Uv, Manager::Poetry, Manager::Python] {
                let got = newest_allowed(&python, manager, locked, &uses(&[requirement]));
                assert_eq!(got.as_deref(), Ok(want), "{locked} {requirement}");
            }
        }

        let got = newest_allowed(&python, Manager::Uv, "2.5b1", &uses(&["*"]));
        assert_eq!(got, Err(PRE_RELEASE.into()));

        // With nothing else to install, one its source advises against.
        let given_up = releases("1.5.0", &["1.5.0!", "1.2.0!"]);
        let got = newest_allowed(&given_up, Npm, "1.2.0", &uses(&["^1.0.0"]));
        assert_eq!(got.as_deref(), Ok("1.5.0"));
        // Cargo does not move to a yanked one.
        let got = newest_allowed(&given_up, Cargo, "1.2.0", &uses(&["1"]));
        assert_eq!(got.as_deref(), Ok("1.2.0"));
    }

    #[test]
    fn what_cannot_be_told_is_not_known() {
        let cut = |older_left_out: bool| Releases {
            older_left_out,
            ..releases("9.0.0", &["9.0.0", "8.0.0"])
        };
        for (releases, locked, requirements, says) in [
            (cut(false), "8.0.0", &["latest"][..], "not a version range"),
            (
                cut(false),
                "8.0.0",
                &["^8.0.0", ""],
                "not a plain version range",
            ),
            (cut(false), "8.0.0", &["^7.0.0"], "outside ^7.0.0"),
            (cut(true), "1.0.0", &["^1.0.0"], "older than the ones"),
            (cut(false), "9.1.0-rc.1", &["^9.1.0-rc.1"], "pre-release"),
        ] {
            let e = newest_allowed(&releases, Manager::Npm, locked, &uses(requirements));
            assert!(e.as_ref().is_err_and(|e| e.contains(says)), "{says}: {e:?}");
        }
        // The kept ones are the highest: an allowed one among them is the answer all the same.
        let got = newest_allowed(&cut(true), Manager::Npm, "8.0.0", &uses(&[">=8"]));
        assert_eq!(got.as_deref(), Ok("9.0.0"));
        // Complete, and nothing newer in the line.
        let got = newest_allowed(&cut(false), Manager::Npm, "1.0.0", &uses(&["^1.0.0"]));
        assert_eq!(got.as_deref(), Ok("1.0.0"));
    }
}
