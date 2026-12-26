//! What it means to move one dependency of a registered repository to a newer version (ADR-040): the versions between,
//! which manifests would have to change, who else needs the package, what the version asks of Rust or Node.js, which
//! advisories there are, whether it is marked as given up, and where the release notes are. Made from the last reading, the
//! stored answers and the last scan. It contacts nothing, looks at no repository and writes nothing, and its type is none
//! that [`crate::actions::plan`] takes.
//!
//! Every line names what it rests on. What a source wrote in words is only quoted ([`Line::quote`]): no rule reads it.

use std::cell::Cell;
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap};

use anyhow::{Context, Result, bail};
use serde::Serialize;
use steward_core::evidence::{Advisory, Evidence, Facts, Releases, Subject};
use steward_core::project::{self, Said};
use steward_core::repo::{Demand, DemandKind, LeftOut, Manager, Needed, Package, Project, Reading};
use steward_core::text::{ago, format_day};
use steward_core::version::{Scheme, compare, is_major};
use steward_discovery::repo;
use steward_online::{Source as Asked, github};
use steward_store::{FailedAttempt, Store, StoredScan};

use crate::check::{self, CheckOptions, DAY_MS, Question, same_release};
use crate::dependencies::{self, Gate, newest_allowed, range};
use crate::repos::{PROFESSIONAL, Repositories, Repository};
use crate::updates::{MAX_ANSWER_AGE_DAYS, word};

/// The newest version of all as the target, as `--to` writes it.
pub const LATEST: &str = "latest";

const CARGO_RESOLVER: &str = "https://doc.rust-lang.org/cargo/reference/resolver.html";
const NPM_FOLDERS: &str = "https://docs.npmjs.com/cli/v11/configuring-npm/folders";
const NPM_PEERS: &str = "https://docs.npmjs.com/cli/v11/configuring-npm/package-json";

/// Entries of a list that a first screen has.
const LISTED: usize = 5;
/// Plans for one package of a repository: lock files, and versions in each. Far above real projects.
const MAX_PLANS: usize = 50;

/// What a line rests on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Cite {
    /// A number of [`Migration::sources`].
    Answer(usize),
    /// The last reading of the repository.
    Reading,
    /// The last scan of its environment.
    Scan,
    /// The documentation of a package manager.
    Documentation(&'static str),
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Line {
    pub text: String,
    pub cites: Vec<Cite>,
    /// What a source wrote, word for word.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quote: Option<String>,
}

impl Line {
    fn new(text: impl Into<String>, cites: &[Cite]) -> Self {
        Self {
            text: text.into(),
            cites: cites.to_vec(),
            quote: None,
        }
    }
}

/// The answer to one question about the step.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Section {
    pub title: &'static str,
    pub lines: Vec<Line>,
}

/// A version after the locked one, up to the target.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Version {
    pub version: String,
    pub published_ms: Option<i64>,
    /// Why its registry advises against it.
    pub withdrawn: Option<String>,
    /// What it asks of Rust or Node.js, as its registry has it.
    pub runtime: Option<String>,
    /// The first number that is not zero is another one than in the version before.
    pub other_major: bool,
    /// The advisories OSV.dev lists for it. `None`: not known.
    pub advisories: Option<Vec<String>>,
    pub notes: Option<Notes>,
    /// Why there are none.
    pub notes_missing: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Notes {
    pub tag: String,
    pub title: Option<String>,
    pub url: String,
    /// `owner/name` on GitHub.
    pub repository: String,
    pub text: Option<String>,
}

/// Stored answers a plan rests on: one, or several of the same kind.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Source {
    pub number: usize,
    pub title: String,
    pub about: String,
    /// Fact, vendor claim or community report, in words.
    pub kind: String,
    /// When the oldest of them was retrieved.
    pub retrieved_at_ms: i64,
    pub urls: Vec<String>,
}

/// The step of one package in one lock file.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Migration {
    pub repository: String,
    pub environment: String,
    /// The folder of its lock file, below the repository.
    pub project: String,
    pub ecosystem: String,
    pub package: String,
    pub locked: String,
    /// `None`: nothing newer is known.
    pub target: Option<String>,
    pub sections: Vec<Section>,
    /// Newest first.
    pub versions: Vec<Version>,
    pub sources: Vec<Source>,
    /// The command that asks for what is not known yet. Never for a repository nothing is asked about.
    pub ask: Option<String>,
    pub read_at_ms: i64,
    pub scanned_at_ms: Option<i64>,
}

/// Whether steward makes a plan for the packages of this manager.
pub fn plans(manager: Manager) -> bool {
    use Manager::{Cargo, Npm, Pnpm, Yarn, YarnClassic};
    matches!(manager, Cargo | Npm | Pnpm | Yarn | YarnClassic)
}

/// The packages called `package` a plan is about: those the repository asks for itself, or, when it asks for none, those
/// other packages need. With the lock file each is in.
pub(crate) fn of<'a>(
    reading: &'a Reading,
    package: &str,
) -> Result<Vec<(&'a Project, &'a Package)>> {
    let mut of: Vec<(&Project, &Package)> = reading
        .projects
        .iter()
        .flat_map(|p| p.packages.iter().map(move |x| (p, x)))
        .filter(|(_, x)| x.name.eq_ignore_ascii_case(package))
        .collect();
    if of.is_empty() {
        bail!("no lock file of the repository has {package:?}; see `steward repo show NAME --all`");
    }
    of.retain(|(p, x)| plans(p.manager) && x.version.is_some());
    if of.is_empty() {
        bail!(
            "steward plans steps only for packages that a lock file of Cargo, npm, pnpm or Yarn has, not yet for those of \
             other package managers"
        );
    }
    if of.iter().any(|(_, x)| !x.used_by.is_empty()) {
        of.retain(|(_, x)| !x.used_by.is_empty());
    }
    if of.len() > MAX_PLANS {
        bail!(
            "the repository has it {} times, in several lock files or versions, and steward plans at most {MAX_PLANS}",
            of.len()
        );
    }
    Ok(of)
}

/// The plan for `package` of the repository `name`, one for each lock file and version of it that the repository asks for
/// itself, or, when it asks for none, that other packages need. `to`: a version, or [`LATEST`]. `all`: name everything,
/// where a first screen says "and 12 more". `opts`: what the settings keep here says also whose answers count.
#[allow(clippy::too_many_arguments)] // Each is one part of the question.
pub fn plan(
    repos: &Repositories,
    store: &Store,
    name: &str,
    package: &str,
    to: &str,
    all: bool,
    opts: &CheckOptions,
    now_ms: i64,
) -> Result<Vec<Migration>> {
    let entry = repos.find(name)?;
    if !entry.readable() {
        bail!("{} is not read: {PROFESSIONAL}", entry.name);
    }
    let read = repos.last(Some(store), entry)?.with_context(|| {
        format!(
            "{0} has not been read yet; run `steward repo scan {0}`",
            entry.name
        )
    })?;
    let of = of(&read.reading, package)
        .with_context(|| format!("there is no plan for {}", entry.name))?;
    let scan = match store.find_environment(&entry.environment)? {
        Some(env) => store.recent_scans(&env, 1)?.into_iter().next(),
        None => None,
    };
    let evidence = store.all_evidence()?;
    let failed = store.all_failed_attempts()?;
    let answers = Answers {
        by_question: evidence
            .iter()
            .map(|e| ((e.url.as_str(), &e.subject), e))
            .collect(),
        notes: {
            let mut notes: HashMap<&Subject, Vec<&Evidence>> = HashMap::new();
            for e in evidence.iter().filter(|e| e.source == Asked::GitHub.id()) {
                notes.entry(&e.subject).or_default().push(e);
            }
            notes
        },
        failed: &failed,
    };
    let owners = dependencies::known_owners(repos, store)?;
    let never = repos.never_online(entry);
    let made: Vec<(Migration, Option<String>)> = of
        .into_iter()
        .map(|(project, package)| {
            let locked = package.version.as_deref().unwrap_or_default();
            let gate = Gate::new(entry, &read.reading, project, &owners, opts);
            let public = gate.lets(package).map(|_| ());
            let maker = Maker {
                entry,
                never: never.clone(),
                // Its entry cannot confirm anything, so the reasons for a personal one say nothing here.
                public: public.map_err(|why| match never {
                    Some(_) => "nothing proves that it is the public package of that name".into(),
                    None => why,
                }),
                gate,
                opts,
                reading: &read.reading,
                project,
                package,
                locked,
                answers: &answers,
                scan: scan.as_ref(),
                now_ms,
                all,
                sources: Vec::new(),
                open: Cell::new(false),
            };
            maker.make(to, read.read_at_ms)
        })
        .collect();
    // Another package of that name can have the version: npm's and Cargo's, for example.
    if let Some(why) = made
        .iter()
        .map(|(_, no)| no.as_ref())
        .collect::<Option<Vec<_>>>()
    {
        bail!("{}", why.first().map_or("", |w| w.as_str()));
    }
    Ok(made.into_iter().map(|(m, _)| m).collect())
}

struct Answers<'a> {
    by_question: HashMap<(&'a str, &'a Subject), &'a Evidence>,
    /// Those of GitHub, whichever repository was asked.
    notes: HashMap<&'a Subject, Vec<&'a Evidence>>,
    failed: &'a [FailedAttempt],
}

struct Maker<'a> {
    entry: &'a Repository,
    /// Why nothing about the repository is ever asked online.
    never: Option<String>,
    /// Whether the package is the one the public registry has under this name, as a check decides it.
    public: Result<(), String>,
    gate: Gate<'a>,
    opts: &'a CheckOptions,
    reading: &'a Reading,
    project: &'a Project,
    package: &'a Package,
    locked: &'a str,
    answers: &'a Answers<'a>,
    scan: Option<&'a StoredScan>,
    now_ms: i64,
    all: bool,
    sources: Vec<Source>,
    /// A check would know more.
    open: Cell<bool>,
}

/// What the stored answers say, or why that is not known.
type Known<T> = std::result::Result<T, String>;

impl<'a> Maker<'a> {
    /// The plan, and what to say when its registry does not have the version `to`.
    fn make(mut self, to: &str, read_at_ms: i64) -> (Migration, Option<String>) {
        let (ecosystem, _) = dependencies::registry(self.project.manager);
        let registry = self.registry();
        let mut sections = Vec::new();
        let (mut versions, mut target, mut gone) = (Vec::new(), None, None);
        let mut step = Vec::new();
        match &registry {
            Err(why) => step.push(Line::new(
                format!("not known which versions there are: {why}"),
                &[],
            )),
            Ok((r, e)) => {
                let cite = self.cite(e, "its versions");
                match self.target(r, e, to) {
                    Ok(t) => target = Some(t),
                    Err((text, unknown)) => {
                        gone = unknown.then(|| text.clone());
                        step.push(Line::new(text, &[Cite::Reading, cite]));
                    }
                }
                if let Some(t) = &target {
                    versions = self.versions(r, t);
                    step.extend(self.step(r, t, &versions, cite));
                }
                let missing = "what was released or withdrawn since is missing";
                step.extend(self.old(e.retrieved_at_ms, "that answer", missing, &[cite]));
            }
        }
        sections.push(Section {
            title: "Step",
            lines: step,
        });
        match (&target, &registry) {
            (Some(t), Ok((r, e))) => {
                let cite = self.cite(e, "its versions");
                sections.push(self.manifests(Some((r, t, cite))));
                sections.push(self.others(Some(t)));
                sections.push(self.runtime(r, &versions, cite));
            }
            // Without a version there is still what the reading says.
            (_, Err(_)) => {
                sections.push(self.manifests(None));
                sections.push(self.others(None));
                let title = match self.project.manager {
                    Manager::Cargo => "Rust",
                    _ => "Node.js",
                };
                let text = "not known what the version asks for, without one to look at";
                sections.push(Section {
                    title,
                    lines: vec![Line::new(text, &[])],
                });
            }
            // Nothing newer: there is no step.
            (None, Ok(_)) => {}
        }
        sections.push(self.advisories(&versions));
        sections.push(self.given_up(&registry, &versions));
        if target.is_some() {
            sections.push(self.notes(&versions));
        } else if registry.is_err() {
            let text = "not known for which versions, without an answer about them";
            sections.push(Section {
                title: "Release notes",
                lines: vec![Line::new(text, &[])],
            });
        }
        let ask = self.open.get().then(|| self.command());
        let plan = Migration {
            ask,
            repository: self.entry.name.clone(),
            environment: self.entry.environment.clone(),
            project: self.project.dir.clone(),
            ecosystem: ecosystem.into(),
            package: self.package.name.clone(),
            locked: self.locked.into(),
            target,
            sections,
            versions,
            sources: self.sources,
            read_at_ms,
            scanned_at_ms: self.scan.map(|s| s.report.started_at_ms),
        };
        (plan, gone)
    }

    // ------------------------------------------------------------ Answers

    /// The stored answer to a question, or why there is none. An old one counts, and its age is shown.
    fn answer(&self, source: Asked, question: Option<Question>) -> Known<&'a Evidence> {
        if let Err(why) = &self.public {
            return Err(format!("no source is asked about it: {why}"));
        }
        let Some((url, subject)) = question else {
            return Err("not a name or a version its registry could have".into());
        };
        if let Some(e) = self.answers.by_question.get(&(url.as_str(), &subject)) {
            return Ok(e);
        }
        if let Some(why) = &self.never {
            return Err(format!("nothing is asked about this repository, {why}"));
        }
        if !self.opts.on(source) {
            return Err(format!("{} is turned off in the settings", source.title()));
        }
        let mut failed = self.answers.failed.iter();
        let failed = failed.find(|f| f.url == url && f.subject == subject);
        Err(failed.map_or_else(|| self.not_asked(), attempt))
    }

    /// A line about an answer that is too old to know the newest.
    fn old(&self, retrieved_at_ms: i64, what: &str, missing: &str, cites: &[Cite]) -> Option<Line> {
        let age = self.now_ms - retrieved_at_ms;
        let old = age > MAX_ANSWER_AGE_DAYS * DAY_MS;
        old.then(|| Line::new(format!("{what} is {} old: {missing}", ago(age)), cites))
    }

    /// Whether a check would ask this source again about a package that has an answer. Only then the plan tells to run one.
    fn may_ask(&self, source: Asked) -> bool {
        self.never.is_none() && self.opts.on(source)
    }

    fn command(&self) -> String {
        let (name, package) = (&self.entry.name, &self.package.name);
        format!("steward check --repo {name} --package {package}")
    }

    fn not_asked(&self) -> String {
        self.open.set(true);
        "not asked yet".into()
    }

    fn registry(&self) -> Known<(&'a Releases, &'a Evidence)> {
        let (ecosystem, source) = dependencies::registry(self.project.manager);
        let source = source.ok_or("no source steward asks has it")?;
        let question = check::registry_question(source, ecosystem, &self.package.name);
        let e = self.answer(source, question)?;
        match &e.facts {
            Facts::Releases(r) => Ok((r, e)),
            _ => Err(format!("{} does not have it", source.title())),
        }
    }

    /// The number of a stored answer among the sources. Answers of one source about the same are one.
    fn cite(&mut self, e: &Evidence, about: &str) -> Cite {
        let title = Asked::parse(&e.source).map_or("a stored answer", Asked::title);
        let same = |s: &&mut Source| s.title == title && s.about == about;
        if let Some(s) = self.sources.iter_mut().find(same) {
            s.retrieved_at_ms = s.retrieved_at_ms.min(e.retrieved_at_ms);
            if !s.urls.contains(&e.url) {
                s.urls.push(e.url.clone());
            }
            return Cite::Answer(s.number);
        }
        let number = self.sources.len() + 1;
        self.sources.push(Source {
            number,
            title: title.into(),
            about: about.into(),
            kind: word(e.kind),
            retrieved_at_ms: e.retrieved_at_ms,
            urls: vec![e.url.clone()],
        });
        Cite::Answer(number)
    }

    // ------------------------------------------------------------ The step

    fn order(&self, a: &str, b: &str) -> Option<Ordering> {
        compare(self.project.manager.scheme(), a, b)
    }

    /// The version the step leads to. Or why there is none, and whether that is because its registry does not have it.
    fn target(
        &self,
        r: &Releases,
        e: &Evidence,
        to: &str,
    ) -> std::result::Result<String, (String, bool)> {
        let mut kept = r.releases.iter().map(|x| x.version.as_str());
        let mut find = |v: &str| kept.find(|x| self.order(x, v) == Some(Ordering::Equal));
        let target = match (to, r.latest.as_deref()) {
            (LATEST, None) => return Err(("its registry names no latest version".into(), false)),
            (LATEST, Some(v)) => find(v).ok_or_else(|| {
                let text = format!(
                    "its registry names {v} as the latest version, which is not among those steward keeps"
                );
                (text, false)
            })?,
            (v, _) => find(v).ok_or_else(|| {
                let title = Asked::parse(&e.source).map_or("its registry", Asked::title);
                let day = format_day(e.retrieved_at_ms);
                let name = &self.package.name;
                let text = format!(
                    "the answer of {title} of {day} has no {v} of {name} among the stable versions steward keeps"
                );
                (text, true)
            })?,
        };
        if self.order(target, self.locked) == Some(Ordering::Greater) {
            return Ok(target.into());
        }
        let text = match to {
            LATEST => format!(
                "nothing newer than {}: its registry names {target} as the latest version",
                self.locked
            ),
            _ => format!("{target} is not newer than the locked {}", self.locked),
        };
        Err((text, false))
    }

    /// The versions after the locked one up to `target`, newest first, with what is known about each.
    fn versions(&mut self, r: &Releases, target: &str) -> Vec<Version> {
        let scheme = self.project.manager.scheme();
        let after = |v: &str| self.order(v, self.locked) == Some(Ordering::Greater);
        let within = |v: &str| self.order(v, target).is_some_and(Ordering::is_le);
        let of: Vec<_> = r
            .releases
            .iter()
            .filter(|x| after(&x.version) && within(&x.version))
            .collect();
        let before = |n: usize| of.get(n + 1).map_or(self.locked, |x| x.version.as_str());
        let mut out: Vec<Version> = of
            .iter()
            .enumerate()
            .map(|(n, x)| Version {
                version: x.version.clone(),
                published_ms: x.published_ms,
                withdrawn: x.withdrawn.clone(),
                runtime: x.runtime.clone().filter(|asks| self.plain(asks)),
                other_major: is_major(scheme, before(n), &x.version) == Some(true),
                advisories: None,
                notes: None,
                notes_missing: None,
            })
            .collect();
        for v in &mut out {
            v.advisories = self.listed(&v.version).ok().map(|(ids, _)| ids);
            match self.notes_of(&v.version, v.published_ms) {
                Ok((n, _)) => v.notes = Some(n),
                Err(why) => v.notes_missing = Some(why),
            }
        }
        out
    }

    fn step(&self, r: &Releases, target: &str, versions: &[Version], cite: Cite) -> Vec<Line> {
        let locked = r.releases.iter().find(|x| x.version == self.locked);
        let day = |ms: Option<i64>| ms.map_or("on a day that is not known".into(), format_day);
        let newest = versions.first().and_then(|v| v.published_ms);
        let age = newest.map_or(String::new(), |ms| {
            format!(" ({} ago)", ago(self.now_ms - ms))
        });
        // The latest one is kept wherever it stands, so it does not say how far back the others go.
        let mut kept = r.releases.iter().rev().map(|x| x.version.as_str());
        let lowest = kept.find(|v| Some(*v) != r.latest.as_deref());
        let below = lowest.is_some_and(|l| self.order(self.locked, l) == Some(Ordering::Less));
        let gap = r.older_left_out && below;
        let count = match versions.len().saturating_sub(1) {
            0 => "no version".to_string(),
            1 => "one version".to_string(),
            n => format!("{n} versions"),
        };
        let between = match gap {
            true => format!("steward keeps {count} between them"),
            false if versions.len() > 2 => format!("{count} are between them"),
            false => format!("{count} is between them"),
        };
        let mut lines = vec![Line::new(
            format!(
                "{} was published {}, {target} {}{age}; {between}, pre-releases not counted",
                self.locked,
                day(locked.and_then(|x| x.published_ms)),
                day(newest)
            ),
            &[cite],
        )];
        if gap {
            lines.push(Line::new(
                "its registry has more versions than steward keeps, so older ones of this step can be missing",
                &[cite],
            ));
        }
        let first: Vec<&str> = versions
            .iter()
            .rev()
            .filter(|v| v.other_major)
            .map(|v| v.version.as_str())
            .collect();
        if !first.is_empty() {
            lines.push(Line::new(
                format!(
                    "the first number that is not 0 changes with {}{}: by convention a sign that code can have to \
                     change, and no proof of it",
                    self.named(&first),
                    if gap { " or one that steward does not keep" } else { "" }
                ),
                &[cite],
            ));
        }
        // The target first, then the locked one, then the newest: what a source wrote decides no place in the list.
        let mut withdrawn: Vec<(&str, Vec<&str>)> = Vec::new();
        let own = locked.and_then(|x| Some((x.withdrawn.as_deref()?, x.version.as_str())));
        let mut others = versions
            .iter()
            .map(|v| Some((v.withdrawn.as_deref()?, v.version.as_str())));
        let first = others.next().flatten();
        for (why, version) in first.into_iter().chain(own).chain(others.flatten()) {
            match withdrawn.iter_mut().find(|(w, _)| *w == why) {
                Some((_, of)) => of.push(version),
                None => withdrawn.push((why, vec![version])),
            }
        }
        let cargo = self.project.manager == Manager::Cargo;
        let withdrawn_word = if cargo { "yanked" } else { "deprecated" };
        if withdrawn.is_empty() {
            let text = format!(
                "of the versions from {} up to {target} none that steward keeps is {withdrawn_word}",
                self.locked
            );
            lines.push(Line::new(text, &[cite]));
        }
        if locked.is_none() {
            lines.push(Line::new(
                format!(
                    "not known whether {} is {withdrawn_word}: it is not among the stable versions steward keeps",
                    self.locked
                ),
                &[cite],
            ));
        }
        let shown = if self.all { usize::MAX } else { 3 };
        for (why, of) in withdrawn.iter().take(shown) {
            let mut line = Line::new(format!("{withdrawn_word}: {}", self.named(of)), &[cite]);
            // The index has no words for it.
            line.quote = (!cargo).then(|| why.to_string());
            lines.push(line);
        }
        if let Some(more) = withdrawn.len().checked_sub(shown).filter(|n| *n > 0) {
            lines.push(Line::new(
                format!("{withdrawn_word} for {more} more reasons: other versions"),
                &[cite],
            ));
        }
        lines
    }

    // ------------------------------------------------------------ Manifests

    /// `step`: what the registry answered, and the version the step leads to.
    fn manifests(&self, step: Option<(&Releases, &str, Cite)>) -> Section {
        let manager = self.project.manager;
        let read = range(manager);
        // Where a requirement stands, the requirement, and for whom.
        let mut asked: BTreeMap<(String, Option<&str>), Vec<String>> = BTreeMap::new();
        for u in &self.package.used_by {
            let own = manifest(manager, &u.member);
            let (file, whom) = match &u.file {
                Some(f) if *f != own => (f.clone(), format!("{} for {own}", u.kind.as_str())),
                _ => (own, u.kind.as_str().to_string()),
            };
            let of = asked.entry((file, u.requirement.as_deref())).or_default();
            of.push(whom);
        }
        let needed = self.package.needed_by.iter().flatten();
        for n in needed.filter(|n| n.version.is_none()) {
            let of = asked.entry((n.name.clone(), n.requirement.as_deref()));
            of.or_default().push("peer".into());
        }
        let mut lines = Vec::new();
        let asks = |file: &str, t: &str, whom: &[String]| {
            format!("{file} asks for {t} ({})", self.named(whom))
        };
        // An earlier steward did not keep where an inherited requirement stands.
        let inherited = manager == Manager::Cargo && !self.reading.has_places();
        let section = |mut lines: Vec<Line>| {
            if inherited && !asked.is_empty() {
                lines.push(Line::new(
                    format!(
                        "an earlier steward read the repository: with `workspace = true` the requirement stands in the \
                         workspace's Cargo.toml instead; `steward repo scan {}` reads it again",
                        self.entry.name
                    ),
                    &[Cite::Reading],
                ));
            }
            Section {
                title: "Manifests",
                lines,
            }
        };
        if asked.is_empty() {
            lines.push(Line::new(
                "no manifest of the repository asks for it, only other packages do",
                &[Cite::Reading],
            ));
            return section(lines);
        }
        let Some((r, target, cite)) = step else {
            lines.push(Line::new(
                "not known whether one would have to change, without a version to compare",
                &[],
            ));
            let odd = "what is no plain version range";
            let each = asked.iter();
            let each = each.map(|((file, t), whom)| asks(file, t.unwrap_or(odd), whom));
            self.list(&mut lines, each.collect(), &[Cite::Reading]);
            return section(lines);
        };
        let (mut change, mut fine, mut unknown) = (Vec::new(), 0, Vec::new());
        for ((file, requirement), whom) in &asked {
            let allows = requirement.and_then(|t| read?(t)?.allows(target));
            match (allows, requirement) {
                (Some(true), _) => fine += 1,
                (Some(false), Some(t)) => change.push(asks(file, t, whom)),
                _ => unknown.push(file.as_str()),
            }
        }
        if change.is_empty() && fine > 0 {
            let text = match unknown.len() {
                0 => format!(
                    "none has to change: what they ask for allows {target}, so only the lock file would"
                ),
                more => format!(
                    "{fine} of {} do not have to change, since they allow {target}",
                    fine + more
                ),
            };
            lines.push(Line::new(text, &[Cite::Reading]));
        }
        if !change.is_empty() {
            let n = change.len();
            lines.push(Line::new(
                format!(
                    "{n} requirement{} would have to change, since {} not allow {target}{}",
                    if n == 1 { "" } else { "s" },
                    if n == 1 { "it does" } else { "they do" },
                    if fine > 0 {
                        format!("; {fine} more would not")
                    } else {
                        String::new()
                    }
                ),
                &[Cite::Reading],
            ));
            self.list(&mut lines, change, &[Cite::Reading]);
        }
        if !unknown.is_empty() {
            lines.push(Line::new(
                format!(
                    "not known for {}: what stands there is no plain version range",
                    self.named(&unknown)
                ),
                &[Cite::Reading],
            ));
        }
        if !self.package.used_by.is_empty() {
            let used_by = &self.package.used_by;
            lines.push(match newest_allowed(r, manager, self.locked, used_by) {
                Ok(v) if v == self.locked => Line::new(
                    "without a change nothing newer than the locked version is allowed",
                    &[Cite::Reading, cite],
                ),
                Ok(v) => Line::new(
                    format!("the newest version that is allowed without a change: {v}"),
                    &[Cite::Reading, cite],
                ),
                Err(why) => Line::new(
                    format!(
                        "the newest version that is allowed without a change is not known: {why}"
                    ),
                    &[Cite::Reading, cite],
                ),
            });
        }
        section(lines)
    }

    // ------------------------------------------------------------ Who else needs it

    fn others(&mut self, target: Option<&str>) -> Section {
        let mut lines = Vec::new();
        let file = self.lock_file();
        match &self.package.needed_by {
            None => lines.push(Line::new(
                format!("not known who else needs it: {}", self.no_graph()),
                &[Cite::Reading],
            )),
            Some(all) => {
                let all: Vec<&Needed> = all.iter().filter(|n| n.version.is_some()).collect();
                if all.is_empty() {
                    lines.push(Line::new(
                        format!("no other package of {file} needs it"),
                        &[Cite::Reading],
                    ));
                } else if let Some(target) = target {
                    self.compared(&all, target, &file, &mut lines);
                } else {
                    let names: Vec<String> = all.iter().map(|n| n.text()).collect();
                    let text = format!("needed by {}", self.named(&names));
                    lines.push(Line::new(text, &[Cite::Reading]));
                }
            }
        }
        let also: Vec<&str> = self
            .project
            .packages
            .iter()
            .filter(|p| p.name == self.package.name && p.version != self.package.version)
            .filter_map(|p| p.version.as_deref())
            .collect();
        if !also.is_empty() {
            lines.push(Line::new(
                format!("{file} also has it as {}", self.named(&also)),
                &[Cite::Reading],
            ));
        }
        Section {
            title: "Other packages",
            lines,
        }
    }

    fn compared(&mut self, all: &[&Needed], target: &str, file: &str, lines: &mut Vec<Line>) {
        let (mut against, mut peers) = (Vec::new(), Vec::new());
        // By name and version: npm's lock file can have one package under two kinds of dependencies.
        let (mut fine, mut held) = (BTreeSet::new(), BTreeSet::new());
        let mut unknown: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut cites = vec![Cite::Reading];
        let mut packages: HashMap<(&str, &str), Vec<&Package>> = HashMap::new();
        for p in &self.project.packages {
            let version = p.version.as_deref().unwrap_or_default();
            packages.entry((&p.name, version)).or_default().push(p);
        }
        for n in all {
            let name = n.text();
            let of = (n.name.as_str(), n.version.as_deref().unwrap_or_default());
            let of = packages.get(&of).map_or(&[][..], Vec::as_slice);
            match self.asks(n, of, all.len()) {
                Err(why) => unknown.entry(why).or_default().push(name),
                Ok((asked, allows, cite)) => {
                    if !cites.contains(&cite) {
                        cites.push(cite);
                    }
                    let says = format!("{name} asks for {asked}");
                    match (allows(target), n.peer) {
                        (None, _) => {
                            let why = "what they ask for cannot be compared with this version";
                            unknown.entry(why.into()).or_default().push(name);
                        }
                        (Some(true), _) => {
                            fine.insert(name);
                        }
                        (Some(false), peer) => {
                            held.insert(name);
                            match peer {
                                true => peers.push(format!("{says} as a peer dependency")),
                                false => against.push(says),
                            }
                        }
                    }
                }
            }
        }
        let unsure: BTreeSet<&String> = unknown.values().flatten().collect();
        fine.retain(|name| !unsure.contains(name));
        let n = all.iter().map(|n| n.text()).collect::<BTreeSet<_>>().len();
        let mut text = format!(
            "{n} other package{} of {file} need{} {}",
            if n == 1 { "" } else { "s" },
            if n == 1 { "s" } else { "" },
            self.locked
        );
        text.push_str(&match (held.len(), fine.len()) {
            (0, 0) => String::new(),
            (0, 1) if n == 1 => format!(", and what it asks for allows {target}"),
            (1, _) if n == 1 => format!(", and what it asks for does not allow {target}"),
            (0, f) if f == n => format!(", and what they ask for allows {target}"),
            (0, f) => format!("; what {f} of them ask for allows {target}"),
            (h, _) => format!("; what {h} of them ask for does not allow {target}"),
        });
        lines.push(Line::new(text, &cites));
        let incompatible = {
            let scheme = self.project.manager.scheme();
            is_major(scheme, self.locked, target) == Some(true)
        };
        let conclusion = (!against.is_empty()).then(|| match self.project.manager {
            Manager::Cargo if incompatible => (
                format!(
                    "Cargo then keeps {} beside {target} and builds both, but takes only one if both link the same \
                     native library, which steward does not look at",
                    self.locked
                ),
                CARGO_RESOLVER,
            ),
            Manager::Cargo => (
                format!(
                    "Cargo takes one version among compatible ones, so {target} has to wait until it is allowed there"
                ),
                CARGO_RESOLVER,
            ),
            _ => (
                format!("npm then installs another copy beside {target}, in a version that is allowed there"),
                NPM_FOLDERS,
            ),
        });
        let peer = (!peers.is_empty()).then_some(
            "a peer dependency gets no copy of its own: npm can refuse to install while they disagree",
        );
        self.list(lines, against, &cites);
        if let Some((text, page)) = conclusion {
            lines.push(Line::new(text, &[Cite::Documentation(page)]));
        }
        self.list(lines, peers, &cites);
        if let Some(text) = peer {
            lines.push(Line::new(text, &[Cite::Documentation(NPM_PEERS)]));
        }
        for (why, names) in unknown {
            lines.push(Line::new(
                format!("not known what {} asks for: {why}", self.named(&names)),
                &[Cite::Reading],
            ));
        }
    }

    /// What a package asks for of this one, whether that allows a version, and who says it.
    #[allow(clippy::type_complexity)] // A name for it would say no more.
    fn asks(
        &mut self,
        n: &Needed,
        of: &[&Package],
        all: usize,
    ) -> Known<(String, impl Fn(&str) -> Option<bool> + use<>, Cite)> {
        let read = range(self.project.manager).ok_or("its requirements cannot be read")?;
        let odd = "what stands there is no plain version range";
        let (texts, cite) = match &n.requirement {
            Some(t) => (vec![t.clone()], Cite::Reading),
            None if self.project.manager != Manager::Cargo => return Err(odd.into()),
            None => self.asked_in_index(n, of, all)?,
        };
        let ranges: Option<Vec<_>> = texts.iter().map(|t| read(t)).collect();
        let ranges = ranges.ok_or(odd)?;
        let allows = move |v: &str| {
            let each: Option<Vec<bool>> = ranges.iter().map(|r| r.allows(v)).collect();
            Some(each?.into_iter().all(|x| x))
        };
        Ok((texts.join(" and "), allows, cite))
    }

    /// Cargo.lock says who needs a crate and not in which version. crates.io's index does, for each version of the crate
    /// that needs it. `of`: the packages of the lock file with its name and version.
    fn asked_in_index(
        &mut self,
        n: &Needed,
        of: &[&Package],
        all: usize,
    ) -> Known<(Vec<String>, Cite)> {
        let version = n.version.as_deref().unwrap_or_default();
        let public = match of {
            [one] => self.gate.lets(one).map(|_| ()),
            _ => Err("the lock file has it from several places".into()),
        };
        public
            .map_err(|why| format!("Cargo.lock does not say it, and no source is asked: {why}"))?;
        let e = self
            .answer(Asked::CratesIo, check::needs_question(&n.name, version))
            .map_err(|why| match (&self.never, all > dependencies::MAX_NEEDING) {
                (None, true) => format!(
                    "Cargo.lock does not say it, and a check asks crates.io about {} of them at a time ({why})",
                    dependencies::MAX_NEEDING
                ),
                _ => format!("Cargo.lock does not say it, and of crates.io's index: {why}"),
            })?;
        let Facts::Needs { needs } = &e.facts else {
            return Err("crates.io's index does not have it in that version".into());
        };
        // One crate in two versions, one of them renamed: the one that allows the locked version is meant.
        let read = range(self.project.manager).ok_or("its requirements cannot be read")?;
        let meant = |r: &str| read(r).and_then(|r| r.allows(self.locked)) == Some(true);
        let mut texts: Vec<String> = needs
            .iter()
            .filter(|x| x.name == self.package.name && meant(&x.requirement))
            .map(|x| x.requirement.clone())
            .collect();
        texts.sort();
        texts.dedup();
        if texts.is_empty() {
            return Err("crates.io's index and Cargo.lock do not agree about it".into());
        }
        Ok((texts, self.cite(e, "what packages that need it ask for")))
    }

    fn no_graph(&self) -> String {
        let withheld = |l: &LeftOut| l.why == repo::PROFESSIONAL;
        match self.project.manager {
            Manager::Cargo | Manager::Npm if self.reading.left_out.iter().any(withheld) => {
                "a professional folder is inside, so steward keeps nothing about packages that need others".into()
            }
            Manager::Cargo | Manager::Npm if self.reading.has_places() => {
                "the lock file has entries that can mean several packages, one steward leaves out, or too many of them".into()
            }
            Manager::Cargo | Manager::Npm => format!(
                "an earlier steward read the repository and did not look; `steward repo scan {}` reads it again",
                self.entry.name
            ),
            _ => "steward reads that only from Cargo.lock and package-lock.json".into(),
        }
    }

    // ------------------------------------------------------------ Rust or Node.js

    /// Whether what a release asks for is a version of Rust or a range of Node.js. Any other text is not shown, nor one with
    /// a word in it: the name of a pre-release can be any.
    fn plain(&self, asks: &str) -> bool {
        let word = |c: char| !(c.is_ascii_digit() || " .xXv*|^~<>=-".contains(c));
        match self.project.manager {
            Manager::Cargo => compare(Scheme::Dotted, asks, asks).is_some(),
            _ if asks.contains(word) => false,
            m => range(m).and_then(|read| read(asks)).is_some(),
        }
    }

    fn runtime(&self, r: &Releases, versions: &[Version], cite: Cite) -> Section {
        let cargo = self.project.manager == Manager::Cargo;
        let (title, tool, kind) = if cargo {
            ("Rust", "rust", DemandKind::Minimum)
        } else {
            ("Node.js", "node", DemandKind::Engines)
        };
        let section = |lines| Section { title, lines };
        let Some(v) = versions.first() else {
            return section(Vec::new());
        };
        if !r.runtime_read {
            let (_, source) = dependencies::registry(self.project.manager);
            if source.is_some_and(|s| self.may_ask(s)) {
                self.open.set(true);
            }
            return section(vec![Line::new(
                format!(
                    "not known what {} asks for: an earlier steward read that answer and did not look for it",
                    v.version
                ),
                &[cite],
            )]);
        }
        let raw = r.releases.iter().find(|x| x.version == v.version);
        let Some(asks) = raw.and_then(|x| x.runtime.as_ref()) else {
            return section(vec![Line::new(
                format!(
                    "its registry does not say which {title} {} needs",
                    v.version
                ),
                &[cite],
            )]);
        };

        if !self.plain(asks) {
            return section(vec![Line::new(
                format!(
                    "its registry names a {title} for {} in a way steward cannot read",
                    v.version
                ),
                &[cite],
            )]);
        }
        let demand = |member: &str| Demand {
            file: manifest(self.project.manager, member),
            kind,
            tool: tool.into(),
            version: Some(asks.clone()),
            why: None,
        };
        let mut members: Vec<&str> = self
            .package
            .used_by
            .iter()
            .map(|u| u.member.as_str())
            .collect();
        members.sort_unstable();
        members.dedup();
        if members.is_empty() {
            members.push(&self.project.dir);
        }
        let least = if cargo { "at least " } else { "" };
        let locked = r.releases.iter().find(|x| x.version == self.locked);
        let before = locked.and_then(|x| x.runtime.as_ref());
        let before = match before.filter(|b| *b != asks && self.plain(b)) {
            Some(b) => format!(", and {} for {b}", self.locked),
            None => String::new(),
        };
        let mut lines = vec![Line::new(
            format!("{} asks for {title} {least}{asks}{before}", v.version),
            &[cite],
        )];
        let own = self.reading.demands.as_deref().unwrap_or_default();
        let mut said: Vec<(String, Vec<&str>)> = Vec::new();
        for m in &members {
            let text = match self.scan {
                None => format!(
                    "not known whether that fits here: {} has not been scanned",
                    self.entry.environment
                ),
                Some(s) => match project::says(&demand(m), own, &s.report) {
                    Said::Fits(found) => format!("that fits here: {found}"),
                    Said::InPart(why) => format!("not clear whether that fits here: {why}"),
                    Said::Not(why) => format!("that does not fit here: {why}"),
                    Said::NotKnown(why) => format!("not known whether that fits here: {why}"),
                },
            };
            match said.iter_mut().find(|(t, _)| *t == text) {
                Some((_, of)) => of.push(m),
                None => said.push((text, vec![m])),
            }
        }
        let several = said.len() > 1;
        for (text, of) in said {
            let of = if several {
                format!("{}: ", self.named(&of))
            } else {
                String::new()
            };
            lines.push(Line::new(
                format!("{of}{text}"),
                match self.scan {
                    Some(_) => &[Cite::Reading, Cite::Scan],
                    None => &[],
                },
            ));
        }
        let mut asked: Vec<&Demand> = members
            .iter()
            .filter_map(|m| project::nearest(own, m, |d| d.kind == kind && d.tool == tool))
            .filter(|d| d.version.is_some())
            .collect();
        asked.sort();
        asked.dedup();
        for d in asked {
            let mine = d.version.as_deref().unwrap_or_default();
            let text = if !cargo {
                format!("the project itself asks for Node.js {mine} ({})", d.place())
            } else if project::at_least(mine, asks) == Some(false) {
                format!("{} is {mine}, older than that", d.place())
            } else {
                continue;
            };
            lines.push(Line::new(text, &[Cite::Reading]));
        }
        section(lines)
    }

    // ------------------------------------------------------------ Advisories

    /// The advisories OSV.dev lists for a version.
    fn listed(&self, version: &str) -> Known<(Vec<String>, &'a Evidence)> {
        let (ecosystem, _) = dependencies::registry(self.project.manager);
        let name = &self.package.name;
        let osv = steward_online::parse::osv_ecosystem(ecosystem, None);
        let question = osv.map(|o| check::osv_question(&o, name, version));
        let e = self.answer(Asked::Osv, question)?;
        match &e.facts {
            Facts::Advisories { ids } => Ok((ids.iter().map(|a| a.id.clone()).collect(), e)),
            _ => Err("unexpected stored answer".into()),
        }
    }

    fn record(&self, id: &str) -> Option<(&'a Advisory, &'a Evidence)> {
        let url = steward_online::parse::advisory_url(id)?;
        let none = Subject::default();
        let e = self.answers.by_question.get(&(url.as_str(), &none))?;
        match &e.facts {
            Facts::Advisory(a) => Some((a, e)),
            _ => None,
        }
    }

    /// Whether an advisory says that the package is given up.
    fn is_mark(&self, id: &str) -> bool {
        let marks = |a: &Advisory| {
            a.unmaintained
                .iter()
                .flatten()
                .any(|p| *p == self.package.name)
        };
        self.record(id).is_some_and(|(a, _)| marks(a))
    }

    fn advisories(&mut self, versions: &[Version]) -> Section {
        let mut lines = Vec::new();
        let mut unknown: BTreeMap<String, Vec<String>> = BTreeMap::new();
        // Each advisory with the versions it is listed for, from the locked one up.
        let mut by_id: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let (mut known, mut oldest) = (0, i64::MAX);
        let mut cite = None;
        let locked = self.locked.to_string();
        let all: Vec<String> = [locked]
            .into_iter()
            .chain(versions.iter().rev().map(|v| v.version.clone()))
            .collect();
        for v in &all {
            match self.listed(v) {
                Err(why) => unknown.entry(why).or_default().push(v.clone()),
                Ok((ids, e)) => {
                    known += 1;
                    oldest = oldest.min(e.retrieved_at_ms);
                    cite = Some(self.cite(e, "advisories by version"));
                    for id in ids {
                        by_id.entry(id).or_default().push(v.clone());
                    }
                }
            }
        }
        let cites: Vec<Cite> = cite.into_iter().collect();
        if known > 0 && by_id.is_empty() {
            let of = match known {
                _ if all.len() == 1 => self.locked.to_string(),
                1 => "the one version that was asked about".into(),
                n => format!("any of the {n} versions that were asked about"),
            };
            lines.push(Line::new(
                format!("none is listed for {of}; that is no proof that there is none"),
                &cites,
            ));
        }
        let target = all.last().filter(|_| all.len() > 1);
        let summary = |m: &Self, id: &String| {
            let record = m.record(id).and_then(|(a, _)| a.summary.clone());
            (id.clone(), record)
        };
        let covers = |of: &Vec<String>, v: &str| of.iter().any(|x| x == v);
        let (mut open, mut fixed, mut passed) = (Vec::new(), Vec::new(), Vec::new());
        for (id, of) in &by_id {
            match target {
                Some(t) if covers(of, t) => open.push(id),
                _ if covers(of, self.locked) => fixed.push(id),
                _ => passed.push(id),
            }
        }
        if target.is_none() {
            let of = fixed.iter().map(|id| summary(self, id)).collect();
            self.group(
                &mut lines,
                format!("listed for {}", self.locked),
                of,
                &cites,
            );
        } else if let Some(t) = target {
            // "Not" and "only" need an answer about the versions they leave out.
            let known = |v: &str| !unknown.values().flatten().any(|x| x == v);
            let not = match known(t) {
                true => format!("listed for {} and not for {t}", self.locked),
                false => format!("listed for {}", self.locked),
            };
            let between = match known(t) && known(self.locked) {
                true => "listed only for versions between",
                false => "listed for versions between",
            };
            for (title, ids) in [
                (format!("listed for {t}"), open),
                (not, fixed),
                (between.to_string(), passed),
            ] {
                let of = ids.iter().map(|id| summary(self, id)).collect();
                self.group(&mut lines, title, of, &cites);
            }
        }
        for (why, of) in unknown {
            lines.push(Line::new(
                format!("not known for {}: {why}", self.named(&of)),
                &[],
            ));
        }
        if known > 0 {
            let missing = "what was listed since is missing";
            lines.extend(self.old(oldest, "the oldest of these answers", missing, &cites));
        }
        Section {
            title: "Advisories",
            lines,
        }
    }

    // ------------------------------------------------------------ Given up

    /// What marks the package as given up. For a crate that is an advisory of RustSec, for any version of the step; for an npm
    /// package its owner's message on the version npm calls the latest.
    fn given_up(
        &mut self,
        registry: &Known<(&'a Releases, &'a Evidence)>,
        versions: &[Version],
    ) -> Section {
        let lines = match self.project.manager {
            Manager::Cargo => self.unmaintained(versions),
            _ => vec![self.deprecated(registry)],
        };
        Section {
            title: "Given up",
            lines,
        }
    }

    fn unmaintained(&mut self, versions: &[Version]) -> Vec<Line> {
        let mut lines = Vec::new();
        let (mut ids, mut unknown, mut list) = (Vec::new(), Vec::new(), None);
        // The locked version and the target, where a mark that is not listed for them is told.
        let ends = [
            Some(self.locked),
            versions.first().map(|v| v.version.as_str()),
        ];
        let versions = versions.iter().rev().map(|v| v.version.as_str());
        for v in std::iter::once(self.locked).chain(versions) {
            match self.listed(v) {
                Err(why) => unknown.push((v, why)),
                Ok((more, e)) => {
                    list = Some(self.cite(e, "advisories by version"));
                    ids.extend(more);
                }
            }
        }
        ids.sort();
        ids.dedup();
        let list: Vec<Cite> = list.into_iter().collect();
        let marks: Vec<&String> = ids.iter().filter(|id| self.is_mark(id)).collect();
        for id in &marks {
            let Some((a, row)) = self.record(id) else {
                continue;
            };
            let cite = self.cite(row, id);
            let text = [a.summary.as_deref(), row.text.as_deref()];
            let text: Vec<&str> = text.into_iter().flatten().collect();
            let (quote, shortened) = self.quote(&text.join("\n"));
            let lists = |v: &&str| self.listed(v).is_ok_and(|(all, _)| !all.contains(id));
            let not: Vec<&str> = ends.into_iter().flatten().filter(lists).collect();
            let not = match not.as_slice() {
                [] => String::new(),
                of => format!(", and is not listed for {}", of.join(" and ")),
            };
            let mut line = Line::new(
                format!("{id} says that it is unmaintained{not}{shortened}"),
                &[cite],
            );
            line.quote = Some(quote);
            lines.push(line);
        }
        let unread = ids.iter().filter(|id| {
            let record = self.record(id);
            record.is_none_or(|(a, _)| a.unmaintained.is_none())
        });
        let unread: Vec<&String> = unread.collect();
        if !unread.is_empty() {
            if self.may_ask(Asked::Osv) {
                self.open.set(true);
            }
            lines.push(Line::new(
                format!(
                    "not known whether {} says so: not read yet",
                    self.named(&unread)
                ),
                &list,
            ));
        }
        if let Some((_, why)) = unknown.first() {
            let of: Vec<&str> = unknown.iter().map(|(v, _)| *v).collect();
            lines.push(Line::new(
                format!("not known for {}: {why}", self.named(&of)),
                &[],
            ));
        }
        if lines.is_empty() {
            lines.push(Line::new(
                "no mark: no advisory listed for these versions says so, and crates.io's index has no such mark",
                &list,
            ));
        }
        lines
    }

    fn deprecated(&mut self, registry: &Known<(&'a Releases, &'a Evidence)>) -> Line {
        let (r, e) = match registry {
            Ok(x) => x,
            Err(why) => return Line::new(format!("not known: {why}"), &[]),
        };
        let cite = self.cite(e, "its versions");
        let mut all = r.releases.iter();
        let Some(latest) = all.find(|x| Some(&x.version) == r.latest.as_ref()) else {
            let why = match &r.latest {
                None => "npm names no latest version",
                Some(_) => "the version npm calls the latest is not among those steward keeps",
            };
            return Line::new(format!("not known: {why}"), &[cite]);
        };
        let Some((x, why)) = Some(latest).and_then(|x| Some((x, x.withdrawn.as_ref()?))) else {
            let text = "no mark: the version npm calls the latest is not deprecated";
            return Line::new(text, &[cite]);
        };
        let every = match r.releases.iter().all(|x| x.withdrawn.is_some()) {
            true => ", and every other one steward keeps",
            false => "",
        };
        let mut line = Line::new(
            format!(
                "its owner marked {} as deprecated, the version npm calls the latest{every}",
                x.version
            ),
            &[cite],
        );
        line.quote = Some(why.clone());
        line
    }

    // ------------------------------------------------------------ Release notes

    /// The answer about the notes of one version, whichever repository was asked: one that has them, then one that has the
    /// number from another time, then the newest.
    fn notes_row(&self, version: &str, published_ms: Option<i64>) -> Option<&'a Evidence> {
        if self.public.is_err() {
            return None;
        }
        let (ecosystem, _) = dependencies::registry(self.project.manager);
        let subject = Subject::new(ecosystem, &self.package.name, version);
        let rows = self.answers.notes.get(&subject)?.iter().copied();
        rows.max_by_key(|e| {
            let fits = match &e.facts {
                Facts::ReleaseNotes(n) if same_release(published_ms, n.published_ms) => 2,
                Facts::ReleaseNotes(_) => 1,
                _ => 0,
            };
            (fits, e.retrieved_at_ms)
        })
    }

    /// The stored notes of one version.
    fn notes_of(&self, version: &str, published_ms: Option<i64>) -> Known<(Notes, &'a Evidence)> {
        if let Err(why) = &self.public {
            return Err(format!("no source is asked about it: {why}"));
        }
        let Some(e) = self.notes_row(version, published_ms) else {
            let (ecosystem, _) = dependencies::registry(self.project.manager);
            let subject = Subject::new(ecosystem, &self.package.name, version);
            let github = Asked::GitHub.id();
            let mut failed = self.answers.failed.iter();
            let failed = failed.find(|f| f.source == github && f.subject == subject);
            let off = !self.opts.on(Asked::GitHub);
            return Err(match (&self.never, failed) {
                (Some(why), _) => format!("nothing is asked about this repository, {why}"),
                _ if off => "GitHub releases are turned off in the settings".into(),
                (None, Some(f)) => attempt(f),
                (None, None) => self.no_notes(),
            });
        };
        let repository = github::asked_for(&e.url).unwrap_or_default().to_string();
        match &e.facts {
            Facts::ReleaseNotes(n) if same_release(published_ms, n.published_ms) => Ok((
                Notes {
                    tag: n.tag.clone(),
                    title: n.title.clone(),
                    url: n.url.clone(),
                    repository,
                    text: e.text.clone(),
                },
                e,
            )),
            Facts::ReleaseNotes(_) => Err(format!(
                "github.com/{repository} has a release of that number from another time, which can be another package's"
            )),
            _ => Err(self.searched(e, &repository)),
        }
    }

    /// What it means that a version has no notes, by how far the search went.
    fn searched(&self, e: &Evidence, repository: &str) -> String {
        if e.http_status == 404 {
            return format!("GitHub has no public repository {repository}");
        }
        let about = Subject::new(&e.subject.ecosystem, &e.subject.package, "");
        let row = self.answers.by_question.get(&(e.url.as_str(), &about));
        match row.map(|e| &e.facts) {
            Some(Facts::Searched { releases: 0, .. }) => {
                format!("github.com/{repository} has no releases")
            }
            Some(Facts::Searched {
                releases,
                all: true,
            }) => {
                format!(
                    "none of the {releases} releases of github.com/{repository} is clearly of it"
                )
            }
            Some(Facts::Searched { releases, .. }) => format!(
                "none of the newest {releases} releases of github.com/{repository} is clearly of it"
            ),
            _ => format!("none of the newest releases of github.com/{repository} is clearly of it"),
        }
    }

    /// Why no notes were asked for.
    fn no_notes(&self) -> String {
        let who = match self.registry() {
            Ok((r, _)) if r.repository.is_some() => return self.not_asked(),
            Err(_) => return self.not_asked(),
            Ok(_) if self.project.manager == Manager::Cargo => "crates.io's index",
            Ok(_) => "npm",
        };
        format!(
            "{who} names no repository on GitHub, and steward guesses none; `{} --notes-from OWNER/REPOSITORY` asks the \
             one you name",
            self.command()
        )
    }

    fn notes(&mut self, versions: &[Version]) -> Section {
        let mut lines = Vec::new();
        let mut cites = Vec::new();
        for v in versions {
            if let Some(e) = self.notes_row(&v.version, v.published_ms) {
                let cite = self.cite(e, "release notes");
                if !cites.contains(&cite) {
                    cites.push(cite);
                }
            }
        }
        let with: Vec<(&Version, &Notes)> = versions
            .iter()
            .filter_map(|v| Some((v, v.notes.as_ref()?)))
            .collect();
        if !with.is_empty() {
            let mut from: Vec<&str> = with.iter().map(|(_, n)| n.repository.as_str()).collect();
            from.sort_unstable();
            from.dedup();
            lines.push(Line::new(
                format!(
                    "found for {} of {} versions, on github.com/{}",
                    with.len(),
                    versions.len(),
                    from.join(", github.com/")
                ),
                &cites,
            ));
            let each = with
                .iter()
                .map(|(v, n)| format!("{}: {}", v.version, n.url));
            // With `all` each stands behind its version.
            if !self.all {
                self.list(&mut lines, each.collect(), &cites);
            }
        }
        let mut missing: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for v in versions {
            if let Some(why) = &v.notes_missing {
                missing.entry(why).or_default().push(&v.version);
            }
        }
        for (why, of) in missing {
            let of = if of.len() == versions.len() {
                "none".to_string()
            } else {
                format!("none for {}", self.named(&of))
            };
            lines.push(Line::new(format!("{of}: {why}"), &cites));
        }
        Section {
            title: "Release notes",
            lines,
        }
    }

    // ------------------------------------------------------------ Words

    fn lock_file(&self) -> String {
        let lock = self.project.lock.as_ref();
        lock.map_or("the lock file".into(), |l| l.file.clone())
    }

    /// `a, b, c, d, e and 7 more`.
    fn named<T: AsRef<str>>(&self, all: &[T]) -> String {
        const NAMED: usize = 5;
        let shown = if self.all { all.len() } else { NAMED };
        let first: Vec<&str> = all.iter().take(shown).map(AsRef::as_ref).collect();
        match all.len().saturating_sub(shown) {
            0 => first.join(", "),
            more => format!("{} and {more} more", first.join(", ")),
        }
    }

    /// A text a source wrote, cut for a first screen, and what to say when it was.
    fn quote(&self, text: &str) -> (String, &'static str) {
        const LINES: usize = 10;
        const LENGTH: usize = 800;
        let first: Vec<&str> = text.lines().take(LINES).collect();
        let mut first = first.join("\n");
        first.truncate(first.floor_char_boundary(LENGTH));
        if self.all || first.len() >= text.trim_end().len() {
            return (text.into(), "");
        }
        (first, "; this is the beginning, and `--all` shows the rest")
    }

    /// A line for each, up to the number a first screen has.
    fn list(&self, lines: &mut Vec<Line>, each: Vec<String>, cites: &[Cite]) {
        let shown = if self.all { each.len() } else { LISTED };
        let more = each.len().saturating_sub(shown);
        let first = each.into_iter().take(shown);
        lines.extend(first.map(|t| Line::new(format!("- {t}"), cites)));
        if more > 0 {
            lines.push(Line::new(format!("- and {more} more"), cites));
        }
    }

    /// A title with its entries below it, each with what a source wrote about it. Nothing without one.
    fn group(
        &self,
        lines: &mut Vec<Line>,
        title: String,
        each: Vec<(String, Option<String>)>,
        cites: &[Cite],
    ) {
        if each.is_empty() {
            return;
        }
        lines.push(Line::new(format!("{} {title}", each.len()), cites));
        let first = lines.len();
        let (names, texts): (Vec<String>, Vec<Option<String>>) = each.into_iter().unzip();
        self.list(lines, names, cites);
        let shown = if self.all { usize::MAX } else { LISTED };
        for (line, text) in lines[first..].iter_mut().zip(texts).take(shown) {
            line.quote = text;
        }
    }
}

/// What a failed attempt to ask says. A parser quotes what it did not expect, which is a source's text: that part is left out.
fn attempt(f: &FailedAttempt) -> String {
    let day = format_day(f.failed_at_ms);
    let why = f
        .why
        .split(['"', '`'])
        .next()
        .unwrap_or_default()
        .trim_end();
    match f.asked {
        true => format!("the last attempt on {day} failed: {why}"),
        false => format!("the check on {day} did not ask it: {why}"),
    }
}

/// The manifest of a member's folder.
fn manifest(manager: Manager, member: &str) -> String {
    let file = match manager {
        Manager::Cargo => "Cargo.toml",
        _ => "package.json",
    };
    match member {
        "." => file.into(),
        m => format!("{m}/{file}"),
    }
}
