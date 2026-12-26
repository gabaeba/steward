//! The online check (ADR-019, ADR-022): what it would ask, the asking, and what came back for
//! each installed component. It runs only when the user starts it. [`plan`] contacts nothing
//! and lists every package name, installed version and repository [`run`] may send; the only
//! other things `run` sends are versions and advisory ids the sources themselves returned. It
//! also asks for steward's own feed (ADR-028), which sends nothing about the machine. Registered
//! repositories take part only in [`plan_with`], and only with what [`crate::dependencies`] allows.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ops::RangeInclusive;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering::SeqCst;
use std::sync::mpsc;
use std::time::Duration;

use anyhow::{Result, bail};
use serde::Serialize;
use steward_core::evidence::{
    Advisory, AdvisoryRef, Evidence, EvidenceKind, Facts, Lines, ReleaseLine, Releases, Subject,
};
use steward_core::repo::{Manager, Use, short};
use steward_core::text::{clean, format_day, parse_utc};
use steward_core::version::{Scheme, compare, is_major, is_prerelease};
use steward_core::{CapabilityStatus, Component, OsInfo, ScanReport, ecosystem};
use steward_discovery::langpkg::pep503;
use steward_discovery::unix::{
    APT_CANDIDATES, APT_ORIGINS, from_distribution, from_security_archive,
};
use steward_discovery::windows::CHOCO_ORIGINS;
use steward_online::fetch::{STOPPED, Session};
use steward_online::parse::{self, OsvQuery};
use steward_online::{
    Request, Response, Source, Transport, TransportError, github, lines, steward,
};
use steward_store::{FailedAttempt, Store};

use crate::dependencies::{self, Chosen, Dependency, Named, Step};
use crate::latest;
use crate::products::{self, Product};
use crate::settings::Settings;
use crate::update::{self, Latest};
use crate::workflows;

/// Queries per OSV batch. OSV accepts 1,000; smaller batches stay well inside the request
/// timeout (a batch with Ubuntu's kernel in it took 4 s).
const OSV_BATCH: usize = 100;
/// Pages followed per OSV query. Ubuntu's kernel has thousands of advisories, 1,000 a page.
const OSV_PAGES: usize = 30;
/// Advisory records read per check, at one per second. The next check reads the rest.
const MAX_ADVISORIES: usize = 40;
/// Requests to GitHub for the tags of actions, of all it gets in a check: the rest is for releases, which would never be
/// asked for in a repository with many actions.
const MAX_TAG_REQUESTS: u32 = 20;
/// Answers nobody asked for again this long after they expired are deleted.
const KEEP_EXPIRED_MS: i64 = 90 * DAY_MS;
pub(crate) const DAY_MS: i64 = 24 * 3600 * 1000;
/// A package and its release notes are published at most this far apart. Minutes are usual;
/// Node.js dates a release two days before it publishes the notes.
const SAME_RELEASE_MS: i64 = 3 * DAY_MS;

/// Pages of releases read for one package. They are part of GitHub's share of requests.
const STEP_PAGES: usize = 5;

/// [`ItemReport::ecosystem`] of runtimes and of the operating system.
pub const RUNTIME: &str = "runtime";
pub const OPERATING_SYSTEM: &str = "os";

#[derive(Debug, Clone, Default, PartialEq)]
pub struct CheckOptions {
    /// Ask again even when a stored answer is still fresh.
    pub refresh: bool,
    pub disabled: Vec<Source>,
    /// See [`crate::settings::CheckSettings::exclude`].
    pub exclude: Vec<String>,
}

impl CheckOptions {
    pub fn from_settings(s: &Settings, refresh: bool) -> Self {
        Self {
            refresh,
            disabled: s
                .check
                .disabled_sources
                .iter()
                .filter_map(|id| Source::parse(id))
                .collect(),
            exclude: s.check.exclude.clone(),
        }
    }

    /// Compares as PyPI does, so `acme_tool` also keeps `Acme-Tool` in. Elsewhere that can
    /// only exclude a name too many.
    pub(crate) fn excludes(&self, name: &str) -> bool {
        let name = pep503(name);
        self.exclude
            .iter()
            .any(|p| match p.trim().strip_suffix('*') {
                Some(prefix) => name.starts_with(&pep503(prefix)),
                None => name == pep503(p.trim()),
            })
    }

    pub(crate) fn on(&self, source: Source) -> bool {
        !self.disabled.contains(&source)
    }
}

/// An installed component, the operating system or a repository's package that the check asks about.
#[derive(Debug, Clone, PartialEq)]
struct Item {
    environment: String,
    key: String,
    name: String,
    ecosystem: String,
    package: String,
    /// The installed version in the terms advisories use (dpkg: of the source package).
    version: String,
    scheme: Scheme,
    /// The registry that knows the latest version. `None`: the scan recorded the candidate
    /// version, or that there is none.
    registry: Option<Source>,
    candidate: Option<String>,
    /// The archives apt would install `candidate` from, and the day of their index.
    origin: Option<String>,
    as_of_ms: Option<i64>,
    /// `candidate` in the terms advisories use, when that is known and the distribution's
    /// advisories cover it.
    candidate_for_advisories: Option<String>,
    /// Set for runtimes and the operating system: their newer versions and support dates come
    /// from whole documents.
    product: Option<Product>,
    /// OSV's (ecosystem, package) names for it. Empty when OSV does not cover it; two for an
    /// installed Go, whose standard library and tools are separate packages there.
    osv: Vec<(String, String)>,
    /// What the scan could not tell.
    missing: Option<Missing>,
    /// Set for a package in a repository's lock file. `registry` is then `None` when only another
    /// package needs it.
    used: Option<UsedBy>,
    /// The check is about this package alone, for its migration plan.
    step: Option<Step>,
    /// Then the versions after the locked one, newest first, with their dates.
    between: Vec<(String, Option<i64>)>,
}

/// Where a repository's lock file has a package, and who asks for it.
#[derive(Debug, Clone, PartialEq)]
struct UsedBy {
    repository: String,
    project: String,
    manager: Manager,
    members: Vec<Use>,
    /// See [`dependencies::Locked`].
    pinned_elsewhere: bool,
}

/// Components the check does not ask about, with the reason.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct NotAsked {
    pub reason: String,
    pub names: Vec<String>,
}

/// One package a source would be asked about.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Ask {
    pub ecosystem: String,
    pub package: String,
    /// Versions sent along. Registries get none.
    pub versions: Vec<String>,
    /// A stored answer is still fresh, so this is not sent.
    pub fresh: bool,
}

/// A whole public document, the same for everybody: asking for it sends no name and no version.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Document {
    pub url: &'static str,
    /// The installed products it is read for.
    pub used_for: Vec<&'static str>,
    /// The stored answers are still fresh, so it is not asked for.
    pub fresh: bool,
}

/// Everything one host would be sent.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Disclosure {
    pub source: &'static str,
    pub title: &'static str,
    pub host: &'static str,
    /// Whether the check contacts the host at all. [`run`] obeys this.
    pub contacted: bool,
    /// For GitHub the package is a repository, `owner/name`.
    pub asks: Vec<Ask>,
    pub document: Option<Document>,
}

/// What a check would do. Building it contacts nothing.
#[derive(Debug)]
pub struct Plan {
    /// Environment selectors with the start of the scan they are checked from.
    pub environments: Vec<(String, i64)>,
    pub disclosures: Vec<Disclosure>,
    pub not_asked: Vec<NotAsked>,
    pub named: Named,
    pub made_at_ms: i64,
    items: Vec<Item>,
}

/// How long the installed release line is supported, according to endoflife.date.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Support {
    pub line: String,
    /// What ends, in the source's words: `Security Support`, `Premier Support`.
    pub what: Option<String>,
    pub ended: bool,
    pub ends_ms: Option<i64>,
    /// The vendor's own list of supported lines leaves this one out too.
    pub dropped_by_vendor: bool,
}

/// The newest release of a later release line than the installed one.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LaterLine {
    pub version: String,
    pub published_ms: Option<i64>,
    /// The day of the line's first release.
    pub started_ms: Option<i64>,
    /// Its vendor marks it as a security release of its own line, which says nothing about the
    /// installed one.
    pub security: bool,
}

/// What an answer, or a missing one, is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Topic {
    /// Which versions there are.
    Versions,
    /// Whether one of them is newer than the installed one.
    Comparison,
    ReleaseDate,
    Advisories,
    Support,
    ReleaseNotes,
}

/// Something no source could tell, and why.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Missing {
    pub about: Topic,
    pub why: String,
}

/// A row of the evidence table.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Cited {
    pub about: Topic,
    pub id: i64,
}

/// Where the newer version's release notes are. Their text is in the evidence row.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Notes {
    pub tag: String,
    pub url: String,
    pub evidence: i64,
}

/// What is known about one component after a check.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct ItemReport {
    pub environment: String,
    pub key: String,
    pub name: String,
    pub ecosystem: String,
    pub package: String,
    pub installed: String,
    /// A version newer than the installed one, and when its source published it. For a runtime,
    /// the newest of the installed release line.
    pub newer: Option<String>,
    pub newer_published_ms: Option<i64>,
    /// Only endoflife.date, which volunteers keep, gives that day.
    pub community_date: bool,
    /// `newer` is a new major version. `None`: its version numbers do not say.
    pub major: Option<bool>,
    pub prerelease: bool,
    /// The distribution's own archive that has `newer`, as apt names it. It gives no release
    /// date, only when its index was made.
    pub archive: Option<String>,
    pub archive_as_of_ms: Option<i64>,
    /// Why the source advises against the newer or the installed version, if it does. An
    /// installed pre-release, or one older than the releases steward keeps, is not looked up.
    pub newer_withdrawn: Option<String>,
    pub installed_withdrawn: Option<String>,
    /// When `newer` is advised against: the newest version between it and the installed one
    /// that is not.
    pub good_version: Option<String>,
    /// The registry still offers the installed version.
    pub installed_offered: bool,
    /// Advisories that cover the installed version. `None`: not known.
    pub advisories: Option<Vec<String>>,
    /// Those of them that do not cover the newer version, and those that cover only the newer
    /// version. `None`: not known. The newer version is `newer`, or `newest_line` when the
    /// installed line has nothing newer.
    pub fixed_by_newer: Option<Vec<String>>,
    pub added_by_newer: Option<Vec<String>>,
    pub newest_line: Option<LaterLine>,
    /// A newer release that its vendor marks as a security release: Node.js in its index, a
    /// distribution by publishing it in its security archive.
    pub security_release: Option<String>,
    pub support: Option<Support>,
    /// Release notes of the newer version, or why there are none. They inform; nothing is missing
    /// without them.
    pub notes: Option<Notes>,
    pub notes_missing: Option<String>,
    pub missing: Vec<Missing>,
    pub evidence: Vec<Cited>,
    /// Sources whose last attempt failed while an earlier answer of theirs is still used. Only
    /// from stored answers ([`stored_reports`]); a check reports its failures in `missing`.
    pub failed: Vec<Failed>,
    /// Set for a package of a registered repository: `installed` is the locked version, and `newer`
    /// the newest one its requirements allow, or else the newest of all.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dependency: Option<Dependency>,
}

/// The last attempt to ask a source failed, and its earlier answer is still used. One per
/// source: a failure whose request was sent before one not sent, then the latest, with the
/// oldest answer still used.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Failed {
    /// The source's title.
    pub source: String,
    pub failed_at_ms: i64,
    pub why: String,
    /// The request was sent. False when the check had already given up on the source or used
    /// its share of requests.
    pub asked: bool,
    pub answer_retrieved_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Usage {
    pub source: &'static str,
    pub host: &'static str,
    pub requests: u32,
    /// Answers that confirmed a stored one (HTTP 304).
    pub not_modified: u32,
    /// Response bodies after decompression.
    pub bytes: u64,
    /// Why the source got no more requests, if it was given up on.
    pub stopped: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct CheckReport {
    pub items: Vec<ItemReport>,
    /// The packages of the repositories the check named.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub dependencies: Vec<ItemReport>,
    pub usage: Vec<Usage>,
    /// Advisory records left for the next check.
    pub advisories_unread: usize,
    /// Repositories with release notes left for the next check: named by a registry only
    /// during this one, or beyond GitHub's share of requests.
    pub notes_unread: usize,
    pub duration_ms: u64,
    /// The check was stopped before it ended: questions not asked by then are missing.
    pub stopped: bool,
    /// steward's own latest release against the running one. `None` when the settings turn
    /// the source off. Never stored.
    pub steward: Option<Latest>,
}

/// One question: the address and the subject, as in the evidence table.
pub(crate) type Question = (String, Subject);
/// An answer, or why there is none.
type Answer<T> = std::result::Result<T, String>;
/// Questions that could not be answered in this run.
type Failures = HashMap<Question, String>;

/// What the latest scan of each environment has that online sources can be asked about.
struct Scanned {
    environments: Vec<(String, i64)>,
    items: Vec<Item>,
    not_asked: Vec<NotAsked>,
}

fn scanned(store: &Store, selectors: &[String], opts: &CheckOptions) -> Result<Scanned> {
    let mut environments = Vec::new();
    let mut items = Vec::new();
    let mut not_asked: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for selector in selectors {
        let (env, scans) = latest(store, selector, 1)?;
        if environments.iter().any(|(e, _)| *e == env.selector()) {
            continue;
        }
        if !scans[0].origins_known {
            bail!(
                "the latest scan of {selector} is from a steward that did not tell private \
                 packages from public ones; run `steward scan{}` first",
                crate::wsl_hint(&env)
            );
        }
        let report = &scans[0].report;
        environments.push((env.selector(), report.started_at_ms));
        if let Some(os) = &report.os {
            match os_item(&env.selector(), os, opts) {
                Ok(i) => items.push(i),
                Err(reason) => not_asked.entry(reason).or_default().push(os.display()),
            }
        }
        for c in &report.components {
            match item(&env.selector(), c, report, opts) {
                Ok(i) => items.push(i),
                Err(reason) => not_asked.entry(reason).or_default().push(c.name.clone()),
            }
        }
    }

    Ok(Scanned {
        environments,
        items,
        not_asked: not_asked
            .into_iter()
            .map(|(reason, names)| NotAsked { reason, names })
            .collect(),
    })
}

/// Reads the latest scan of each environment and works out what a check would ask.
pub fn plan(store: &Store, selectors: &[String], opts: &CheckOptions, now_ms: i64) -> Result<Plan> {
    plan_with(store, selectors, Named::default(), opts, now_ms)
}

/// [`plan`], also for the packages of the repositories in `named`.
pub fn plan_with(
    store: &Store,
    selectors: &[String],
    named: Named,
    opts: &CheckOptions,
    now_ms: i64,
) -> Result<Plan> {
    named.made_with(opts)?;
    let Scanned {
        environments,
        mut items,
        not_asked,
    } = scanned(store, selectors, opts)?;
    items.extend(dependency_items(&named));

    // What the stored answers already say about newer versions. A registry asked again may
    // name another one, which the disclosure says in words.
    let none = Failures::new();
    let reader = Reader {
        store,
        failures: &none,
        opts,
        window: None,
        command: CHECK,
    };
    let items = reader.with_newer(items)?;

    let fresh = |(url, subject): &Question| -> Result<bool> {
        let stored = store.evidence(url, subject)?;
        // An answer an earlier steward read does not have what a plan needs.
        let whole = |e: &Evidence| named.step.is_none() || !lacks_runtime(e);
        Ok(!opts.refresh && stored.is_some_and(|e| e.is_fresh(now_ms) && whole(&e)))
    };
    // A document asked for again answers for every product it is read for.
    let mut stale_documents = HashSet::new();
    for (i, _) in items.iter().filter(|(i, _)| i.product.is_some()) {
        for (source, q) in i.questions(opts) {
            if !fresh(&q)? {
                stale_documents.insert(source);
            }
        }
    }
    // Source → (ecosystem, package) → (versions sent, whether every answer is fresh).
    type Asks = BTreeMap<(String, String), (BTreeSet<String>, bool)>;
    let mut asks: BTreeMap<Source, Asks> = BTreeMap::new();
    let mut documents: BTreeMap<Source, BTreeSet<&'static str>> = BTreeMap::new();
    for (i, newer) in &items {
        // False when a source is asked again: it can name another newer version, which OSV and
        // GitHub are then asked about.
        let mut settled = true;
        for (source, q) in i.questions(opts) {
            if let Some(p) = &i.product {
                documents.entry(source).or_default().insert(p.name);
                settled &= !stale_documents.contains(&source);
            } else {
                let is_fresh = fresh(&q)?;
                settled &= is_fresh;
                // GitHub is asked about repositories, whatever is in them.
                let ecosystem = match source {
                    Source::GitHub => source.id(),
                    _ => &i.ecosystem,
                };
                let key = (ecosystem.to_string(), i.package.clone());
                let asks = asks.entry(source).or_default();
                asks.entry(key).or_insert((BTreeSet::new(), true)).1 &= is_fresh;
            }
        }
        // Before GitHub has answered, OSV.dev may be asked about an action, and after it only when GitHub knows it.
        let known =
            !i.is_action() || opts.on(Source::GitHub) && (!settled || reader.is_known(i)?);
        for name in i.osv.iter().filter(|_| opts.on(Source::Osv) && known) {
            let asks = asks.entry(Source::Osv).or_default();
            let a = asks.entry(name.clone()).or_insert((BTreeSet::new(), true));
            for v in i.versions_for_advisories(newer.as_deref()) {
                a.0.extend((!v.is_empty()).then(|| v.to_string()));
                a.1 &= settled && fresh(&osv_question(&name.0, &name.1, v))?;
            }
        }
        // For a plan also a version above the one its registry calls the latest counts.
        let nothing = newer.is_none() && i.between.is_empty();
        if !opts.on(Source::GitHub) || (settled && nothing) {
            continue;
        }
        // Only a repository known by now can be listed, so only such a one will be asked.
        let Some(repository) = reader.repository(i)? else {
            continue;
        };
        let mut is_fresh = settled;
        for q in i.notes_questions(&repository, newer.as_deref()) {
            is_fresh &= fresh(&q)?;
        }
        let asks = asks.entry(Source::GitHub).or_default();
        let a = asks
            .entry((Source::GitHub.id().to_string(), repository))
            .or_insert((BTreeSet::new(), true));
        a.1 &= is_fresh;
    }
    // One address answers for a crate itself and for what it needs.
    for l in named.needing().filter(|_| opts.on(Source::CratesIo)) {
        if let Some(q) = needs_question(&l.name, &l.version) {
            let asks = asks.entry(Source::CratesIo).or_default();
            let key = (ecosystem::CRATES_IO.to_string(), l.name.clone());
            asks.entry(key).or_insert((BTreeSet::new(), true)).1 &= fresh(&q)?;
        }
    }
    // The last check can have left advisory records to read.
    let unread = !reader.wanted_advisories(&items)?.is_empty();
    let mut disclosures: Vec<Disclosure> = Vec::new();
    for source in Source::ALL {
        let asks: Vec<Ask> = asks
            .remove(&source)
            .unwrap_or_default()
            .into_iter()
            .map(|((ecosystem, package), (versions, fresh))| Ask {
                ecosystem,
                package,
                versions: versions.into_iter().collect(),
                fresh,
            })
            .collect();
        let document = documents
            .remove(&source)
            .zip(source.document())
            .map(|(products, url)| Document {
                url,
                used_for: products.into_iter().collect(),
                fresh: !stale_documents.contains(&source),
            });
        if asks.is_empty() && document.is_none() {
            continue;
        }
        disclosures.push(Disclosure {
            source: source.id(),
            title: source.title(),
            host: source.host(),
            contacted: asks.iter().any(|a| !a.fresh)
                || document.as_ref().is_some_and(|d| !d.fresh)
                || (source == Source::Osv && unread),
            asks,
            document,
        });
    }
    // Nothing is stored about it, so it is never fresh.
    if opts.on(Source::Steward) {
        disclosures.push(Disclosure {
            source: Source::Steward.id(),
            title: Source::Steward.title(),
            host: Source::Steward.host(),
            contacted: true,
            asks: Vec::new(),
            document: Some(Document {
                url: steward::FEED,
                used_for: vec!["steward"],
                fresh: false,
            }),
        });
    }
    Ok(Plan {
        environments,
        disclosures,
        not_asked,
        named,
        made_at_ms: now_ms,
        items: items.into_iter().map(|(i, _)| i).collect(),
    })
}

/// What the named repositories use, as check items: those their members ask for first, since a check
/// reads only so many advisory records.
fn dependency_items(named: &Named) -> Vec<Item> {
    let mut items = Vec::new();
    for c in &named.repositories {
        for p in &c.packages {
            let (ecosystem, source) = dependencies::registry(p.manager);
            let osv = parse::osv_ecosystem(ecosystem, None);
            items.push(Item {
                environment: c.entry.environment.clone(),
                key: format!(
                    "repo:{}:{}:{}@{}",
                    c.entry.name, p.project, p.name, p.version
                ),
                name: p.name.clone(),
                ecosystem: ecosystem.to_string(),
                package: p.name.clone(),
                version: p.version.clone(),
                scheme: p.manager.scheme(),
                registry: source.filter(|_| !p.used_by.is_empty() || named.step.is_some()),
                candidate: None,
                origin: None,
                as_of_ms: None,
                candidate_for_advisories: None,
                product: None,
                osv: osv.into_iter().map(|e| (e, p.name.clone())).collect(),
                missing: None,
                used: Some(UsedBy {
                    repository: c.entry.name.clone(),
                    project: p.project.clone(),
                    manager: p.manager,
                    members: p.used_by.clone(),
                    pinned_elsewhere: p.pinned_elsewhere,
                }),
                step: named.step.clone(),
                between: Vec::new(),
            });
        }
    }
    items.sort_by_key(|i| i.registry.is_none());
    items
}

/// The component as a check item, or the reason it is left out.
fn item(
    environment: &str,
    c: &Component,
    report: &ScanReport,
    opts: &CheckOptions,
) -> Answer<Item> {
    if let Some(product) = products::runtime(c) {
        return runtime_item(environment, c, product?, opts);
    }
    let Some(ecosystem) = c.ecosystem.as_deref() else {
        return Err(if c.source.starts_with("packages.") {
            "not known to be from a public registry or the distribution, so the name is never sent"
                .into()
        } else {
            "no online source yet: tools on the search path".into()
        });
    };
    let no_source = || format!("no online source yet: {ecosystem}");
    let registry = Source::registry(ecosystem);
    let osv = parse::osv_ecosystem(ecosystem, report.os.as_ref());
    let (Some(package), Some(scheme)) = (c.package_id.as_deref(), c.scheme) else {
        return Err(no_source());
    };
    if (registry.is_none() && osv.is_none()) || registry.is_some_and(|(_, s)| s != scheme) {
        return Err(no_source());
    }
    if opts.excludes(package) || opts.excludes(&c.name) {
        return Err("excluded in the settings".into());
    }
    let Some(version) = c.version.as_deref() else {
        return Err("no installed version known".into());
    };
    // Asked about a version it cannot read, OSV lists advisories for other versions.
    let version = c.package_version.as_deref().unwrap_or(version);
    if compare(scheme, version, version).is_none() {
        return Err("the installed version cannot be read".into());
    }
    let available = |id: &str| {
        let cap = report.capability(id);
        cap.is_some_and(|c| c.status == CapabilityStatus::Available)
    };
    // OSV lists nothing for a vendor's or a local package, which would read as "no advisory".
    if ecosystem == ecosystem::DEB && !available(APT_ORIGINS) {
        return Err("the scan could not tell which packages are the distribution's own".into());
    }
    if ecosystem == ecosystem::CHOCOLATEY && !available(CHOCO_ORIGINS) {
        return Err("the scan could not tell where Chocolatey packages come from".into());
    }
    let registry = registry.map(|(s, _)| s);
    if registry.is_some_and(|s| parse::package_url(s, package).is_none()) {
        return Err("not a name its registry could have".into());
    }
    let candidates_known = registry.is_some() || available(APT_CANDIDATES);
    let mut missing = (!candidates_known).then(|| Missing {
        about: Topic::Versions,
        why: "the scan could not read which updates are available".into(),
    });
    // A pinned archive can make apt propose an older version. Both are binary versions.
    let known = c.candidate.as_ref().filter(|x| {
        let order = compare(scheme, &x.version, c.version.as_deref().unwrap_or_default());
        if order.is_none() {
            missing = Some(Missing {
                about: Topic::Comparison,
                why: format!("the installed version and {} cannot be compared", x.version),
            });
        }
        order.is_some_and(|o| o.is_gt())
    });
    let candidate = known.map(|x| x.version.clone());
    let origin = known.and_then(|x| x.origin.clone());
    let as_of_ms = known.and_then(|x| x.as_of_ms);
    let own = origin.as_deref().is_some_and(from_distribution);
    Ok(Item {
        environment: environment.to_string(),
        key: c.key.clone(),
        name: c.name.clone(),
        ecosystem: ecosystem.to_string(),
        package: package.to_string(),
        version: version.to_string(),
        scheme,
        registry,
        // apt names the candidate's binary version. It is the source version too, except for
        // packages where the two already differ: there the source version is not known. A
        // vendor's version sorts above every fixed one and would read as fixing everything.
        candidate_for_advisories: candidate
            .clone()
            .filter(|_| own && c.package_version.is_none()),
        candidate,
        origin,
        as_of_ms,
        product: None,
        osv: osv
            .into_iter()
            .map(|eco| (eco, package.to_string()))
            .collect(),
        missing,
        used: None,
        step: None,
        between: Vec::new(),
    })
}

fn runtime_item(
    environment: &str,
    c: &Component,
    product: Product,
    opts: &CheckOptions,
) -> Answer<Item> {
    if opts.excludes(product.name) || opts.excludes(&c.name) {
        return Err("excluded in the settings".into());
    }
    let Some(version) = c.version.as_deref() else {
        return Err("no installed version known".into());
    };
    if product.scheme.is_some() && product.compare(version, version).is_none() {
        return Err("the installed version cannot be read".into());
    }
    let osv = match product.name {
        "go" => ["stdlib", "toolchain"]
            .map(|package| ("Go".to_string(), package.to_string()))
            .into(),
        _ => Vec::new(),
    };
    Ok(Item {
        key: c.key.clone(),
        name: c.name.clone(),
        version: version.to_string(),
        osv,
        ..product_item(environment, RUNTIME, product)
    })
}

fn os_item(environment: &str, os: &OsInfo, opts: &CheckOptions) -> Answer<Item> {
    let product = products::os(os)
        .ok_or("operating systems whose release steward cannot name on endoflife.date")?;
    if opts.excludes(product.name) {
        return Err("excluded in the settings".into());
    }
    Ok(Item {
        key: OPERATING_SYSTEM.to_string(),
        name: os.display(),
        version: os.version.clone().unwrap_or_default(),
        ..product_item(environment, OPERATING_SYSTEM, product)
    })
}

fn product_item(environment: &str, ecosystem: &str, product: Product) -> Item {
    Item {
        environment: environment.to_string(),
        key: String::new(),
        name: String::new(),
        ecosystem: ecosystem.to_string(),
        package: product.name.to_string(),
        version: String::new(),
        scheme: Scheme::Dotted,
        registry: None,
        candidate: None,
        origin: None,
        as_of_ms: None,
        candidate_for_advisories: None,
        product: Some(product),
        osv: Vec::new(),
        missing: None,
        used: None,
        step: None,
        between: Vec::new(),
    }
}

/// What one version of a crate asks of others. Its address is the one of the crate itself.
pub(crate) fn needs_question(name: &str, version: &str) -> Option<Question> {
    let url = parse::package_url(Source::CratesIo, name)?;
    Some((url, Subject::new(ecosystem::CRATES_IO, name, version)))
}

/// Whether an earlier steward read a registry's answer and did not keep what each release asks of Rust or Node.js.
fn lacks_runtime(e: &Evidence) -> bool {
    let has = [Source::Npm, Source::CratesIo]
        .iter()
        .any(|s| s.id() == e.source);
    has && matches!(&e.facts, Facts::Releases(r) if !r.runtime_read)
}

/// Whether a release on GitHub and one in a registry are the same by their dates: several packages of one repository can
/// reach the same version, months apart.
pub(crate) fn same_release(a: Option<i64>, b: Option<i64>) -> bool {
    a.zip(b)
        .is_some_and(|(a, b)| (a - b).abs() <= SAME_RELEASE_MS)
}

pub(crate) fn registry_question(
    source: Source,
    ecosystem: &str,
    package: &str,
) -> Option<Question> {
    let url = parse::package_url(source, package)?;
    Some((url, Subject::new(ecosystem, package, "")))
}

/// What a document says about one product. One row per product, so that a runtime installed
/// later is a question without an answer, not a 304 that says nothing about it.
fn document_question(source: Source, product: &str) -> Option<Question> {
    Some((
        source.document()?.to_string(),
        Subject::new("", product, ""),
    ))
}

pub(crate) fn osv_question(ecosystem: &str, package: &str, version: &str) -> Question {
    (
        parse::OSV_BATCH.to_string(),
        Subject::new(ecosystem, package, version),
    )
}

/// What each source says about a product's release lines, the vendor's list first, with the
/// row id.
type LineAnswers = Vec<(Source, Answer<(Lines, i64)>)>;

#[derive(Debug, Default)]
struct ProductReleases {
    newer: Option<String>,
    newer_published_ms: Option<i64>,
    newest_line: Option<LaterLine>,
    security_release: Option<String>,
    /// The newest release of the line, when it cannot be compared with the installed version.
    unreadable: Option<String>,
    /// Some source lists releases of the installed line.
    line_listed: bool,
}

/// The vendor's own list decides where it has the installed line; endoflife.date fills in the
/// rest: lines the vendor no longer lists, and dates.
fn product_releases(p: &Product, answers: &LineAnswers) -> ProductReleases {
    let mut out = ProductReleases::default();
    if p.scheme.is_none() {
        return out;
    }
    let newer = |v: &str| p.compare(v, &p.version).is_some_and(|o| o.is_gt());
    let newest = |l: &&Lines| -> Option<ReleaseLine> {
        let released = l.lines.iter().filter_map(|x| Some((x, x.latest.as_ref()?)));
        released
            .max_by(|(_, a), (_, b)| p.compare(a, b).unwrap_or(std::cmp::Ordering::Equal))
            .map(|(line, _)| line.clone())
    };
    let lists: Vec<&Lines> = answers
        .iter()
        .filter_map(|(_, a)| Some(&a.as_ref().ok()?.0))
        .collect();
    let own: Vec<ReleaseLine> = if p.one_line {
        lists.iter().filter_map(newest).collect()
    } else {
        lists.iter().filter_map(|l| p.line(l).cloned()).collect()
    };
    out.line_listed = !own.is_empty();
    let latest = own.iter().find_map(|l| l.latest.as_ref());
    out.unreadable = latest
        .filter(|v| p.compare(v, &p.version).is_none())
        .cloned();
    let published = |lines: &[ReleaseLine], version: &str| {
        let mut same = lines
            .iter()
            .filter(|l| l.latest.as_deref() == Some(version));
        same.find_map(|l| l.latest_published_ms)
    };
    if let Some(latest) = latest
        && newer(latest)
    {
        out.newer_published_ms = published(&own, latest);
        out.newer = Some(latest.clone());
    }
    let security = own.iter().find_map(|l| l.security.clone());
    out.security_release = security.filter(|v| newer(v));
    let later = lists
        .iter()
        .find_map(newest)
        .filter(|line| own.iter().all(|o| o.name != line.name));
    if let Some(line) = later
        && let Some(version) = line.latest.filter(|v| newer(v))
    {
        let everywhere: Vec<ReleaseLine> = lists
            .iter()
            .flat_map(|l| l.lines.iter().filter(|l| l.name == line.name).cloned())
            .collect();
        out.newest_line = Some(LaterLine {
            published_ms: published(&everywhere, &version),
            started_ms: everywhere.iter().find_map(|l| l.started_ms),
            security: everywhere
                .iter()
                .any(|l| l.security.as_deref() == Some(version.as_str())),
            version,
        });
    }
    out
}

/// Reads what the stored answers say. It contacts nothing and writes nothing.
struct Reader<'a> {
    store: &'a Store,
    failures: &'a Failures,
    opts: &'a CheckOptions,
    /// Answers retrieved at another time do not count. `None` during a check, which has just
    /// asked again for everything that expired.
    window: Option<RangeInclusive<i64>>,
    /// The command that asks what has no answer.
    command: &'static str,
}

const CHECK: &str = "steward check";

/// The reports of the latest scans from stored answers alone.
pub struct StoredReports {
    /// Environment selectors with the start of the scan.
    pub environments: Vec<(String, i64)>,
    pub items: Vec<ItemReport>,
    pub not_asked: Vec<NotAsked>,
}

/// What a check reported, or would now, from the stored answers. Contacts nothing. Answers
/// older than `max_age_ms` do not count.
pub fn stored_reports(
    store: &Store,
    selectors: &[String],
    opts: &CheckOptions,
    max_age_ms: i64,
    now_ms: i64,
) -> Result<StoredReports> {
    let scanned = scanned(store, selectors, opts)?;
    let reader = Reader {
        store,
        failures: &Failures::new(),
        opts,
        window: Some(now_ms - max_age_ms..=now_ms),
        command: CHECK,
    };
    let items = reader.with_newer(scanned.items)?;
    Ok(StoredReports {
        items: reader.reports(&items, now_ms)?,
        environments: scanned.environments,
        not_asked: scanned.not_asked,
    })
}

/// [`stored_reports`] for the packages of the repositories in `named`.
pub fn stored_dependencies(
    store: &Store,
    named: &Named,
    opts: &CheckOptions,
    max_age_ms: i64,
    now_ms: i64,
) -> Result<Vec<ItemReport>> {
    let reader = Reader {
        store,
        failures: &Failures::new(),
        opts,
        window: Some(now_ms - max_age_ms..=now_ms),
        command: "steward check --repo",
    };
    let items = reader.with_newer(dependency_items(named))?;
    reader.reports(&items, now_ms)
}

impl Reader<'_> {
    /// The stored answer to a question, or why there is none that counts: asking for it failed,
    /// or it is too old. Outside a check a stored answer counts even when the last attempt to
    /// renew it failed; [`Reader::reports`] says so.
    fn answer(&self, q: &Question) -> Result<Answer<Evidence>> {
        if let Some(why) = self.failures.get(q) {
            return Ok(Err(why.clone()));
        }
        let stored = self.store.evidence(&q.0, &q.1)?;
        let Some(e) = stored else {
            let attempt = self.last_attempt(q, None)?;
            return Ok(Err(attempt.unwrap_or_else(|| {
                format!("not asked yet: run `{}`", self.command)
            })));
        };
        if let Some(w) = &self.window
            && !w.contains(&e.retrieved_at_ms)
        {
            let title = Source::parse(&e.source).map_or("its source", Source::title);
            let day = format_day(e.retrieved_at_ms);
            let mut why = format!(
                "the last answer of {title} is from {day}, too long ago: run `{}`",
                self.command
            );
            if let Some(attempt) = self.last_attempt(q, Some(e.retrieved_at_ms))? {
                why.push_str(&format!("; {attempt}"));
            }
            return Ok(Err(why));
        }
        Ok(Ok(e))
    }

    /// Outside a check, the stored failed attempt to ask a question in words, when it is newer
    /// than the answer retrieved at `answered_ms`. A check has its own failures.
    fn last_attempt(&self, q: &Question, answered_ms: Option<i64>) -> Result<Option<String>> {
        if self.window.is_none() {
            return Ok(None);
        }
        let failed = self.store.failed_attempt(&q.0, &q.1)?;
        let newer = failed.filter(|f| answered_ms.is_none_or(|ms| f.failed_at_ms > ms));
        Ok(newer.map(|f| {
            let day = format_day(f.failed_at_ms);
            if f.asked {
                format!("the last attempt on {day} failed: {}", f.why)
            } else {
                format!("the check on {day} did not ask it: {}", f.why)
            }
        }))
    }

    fn product_lines(&self, i: &Item) -> Result<LineAnswers> {
        let mut out = Vec::new();
        for (source, q) in i.questions(self.opts) {
            let found = self.answer(&q)?.and_then(|e| match e.facts {
                Facts::Lines(l) => Ok((l, e.id)),
                _ => Err(format!("{} does not list {}", source.title(), i.package)),
            });
            out.push((source, found));
        }
        Ok(out)
    }

    /// Pairs each item with the version to compare its installed one with, when that is newer.
    /// For a runtime, the newest of its release line, or else of a later one.
    fn with_newer(&self, items: Vec<Item>) -> Result<Vec<(Item, Option<String>)>> {
        let newer = |i: &Item| -> Result<Option<String>> {
            if let Some(p) = &i.product {
                let found = product_releases(p, &self.product_lines(i)?);
                return Ok(found.newer.or(found.newest_line.map(|l| l.version)));
            }
            let Some(source) = i.registry else {
                return Ok(i.candidate.clone());
            };
            let question = registry_question(source, &i.ecosystem, &i.package);
            let Some(q) = question.filter(|_| self.opts.on(source)) else {
                return Ok(None);
            };
            let Ok(Evidence {
                facts: Facts::Releases(r),
                ..
            }) = self.answer(&q)?
            else {
                return Ok(None);
            };
            // The latest can be one the project rules out, and then it could not move to it.
            if i.is_action() {
                let newest = r.latest.clone();
                return Ok(i.stands_for(&r).ok().and_then(|v| {
                    newest.filter(|n| compare(i.scheme, n, &v).is_some_and(|o| o.is_gt()))
                }));
            }
            let used = i.used.as_ref();
            if used.is_some_and(|u| u.latest_can_be_excluded(&r, i).is_some()) {
                return Ok(None);
            }
            let is_newer = |l: &String| compare(i.scheme, l, &i.version).is_some_and(|o| o.is_gt());
            let allowed = i.used.as_ref().and_then(|u| u.newest_allowed(&r, i).ok());
            Ok(allowed.filter(is_newer).or(r.latest.filter(is_newer)))
        };
        items
            .into_iter()
            .map(|mut i| {
                let n = newer(&i)?;
                if i.step.is_some() {
                    i.between = self.between(&i)?;
                }
                Ok((i, n))
            })
            .collect()
    }

    /// See [`Item::between`].
    fn between(&self, i: &Item) -> Result<Vec<(String, Option<i64>)>> {
        let registry = i.registry.filter(|s| self.opts.on(*s));
        let question = registry.and_then(|s| registry_question(s, &i.ecosystem, &i.package));
        let answer = question.map(|q| self.answer(&q)).transpose()?;
        let Some(Ok(Evidence {
            facts: Facts::Releases(r),
            ..
        })) = answer
        else {
            return Ok(Vec::new());
        };
        // Also those above the one its registry calls the latest: a plan can lead there.
        let after = |v: &str| compare(i.scheme, v, &i.version).is_some_and(|o| o.is_gt());
        let of = r.releases.into_iter().filter(|x| after(&x.version));
        Ok(of.map(|x| (x.version, x.published_ms)).collect())
    }

    /// Whether GitHub has answered about an action and writes its name as the file does. OSV.dev tells capitals apart, and a
    /// renamed repository can have its advisories under either name, so under another one its answer says nothing.
    fn is_known(&self, i: &Item) -> Result<bool> {
        let Some(q) = registry_question(Source::GitHub, &i.ecosystem, &i.package) else {
            return Ok(false);
        };
        Ok(match self.answer(&q)?.map(|e| e.facts) {
            Ok(Facts::Releases(r)) => r.repository.as_ref() == Some(&i.package),
            _ => false,
        })
    }

    /// The advisories OSV lists for a version, with their evidence id.
    fn listed(
        &self,
        ecosystem: &str,
        package: &str,
        version: &str,
    ) -> Result<Answer<(Vec<AdvisoryRef>, i64)>> {
        let found = self.answer(&osv_question(ecosystem, package, version))?;
        Ok(found.and_then(|e| match e.facts {
            Facts::Advisories { ids } => Ok((ids, e.id)),
            _ => Err("unexpected stored answer".into()),
        }))
    }

    /// An advisory record steward has read, with its evidence id.
    fn record(&self, id: &str) -> Result<Option<(Advisory, i64)>> {
        let Some(url) = parse::advisory_url(id) else {
            return Ok(None);
        };
        let stored = self.store.evidence(&url, &Subject::default())?;
        Ok(stored.and_then(|e| match e.facts {
            Facts::Advisory(a) => Some((a, e.id)),
            _ => None,
        }))
    }

    /// Other names of the same problem. Empty when its record was not read.
    fn aliases(&self, id: &str) -> Result<Vec<String>> {
        Ok(self.record(id)?.map(|(a, _)| a.aliases).unwrap_or_default())
    }

    /// The advisories that cover only `before`, and those that cover only `after`. One that
    /// covers the other version under an alias is in neither: the databases disagree.
    fn difference(
        &self,
        before: &[AdvisoryRef],
        after: &[AdvisoryRef],
    ) -> Result<(Vec<String>, Vec<String>)> {
        let only = |list: &[AdvisoryRef], other: &[AdvisoryRef]| -> Result<Vec<String>> {
            let mut out = Vec::new();
            for a in not_in(list.to_vec(), other) {
                let aliases = self.aliases(&a.id)?;
                if !other.iter().any(|o| aliases.contains(&o.id)) {
                    out.push(a.id);
                }
            }
            // Only one of the two records may have been read yet.
            for o in other {
                if out.is_empty() {
                    break;
                }
                let aliases = self.aliases(&o.id)?;
                out.retain(|id| !aliases.contains(id));
            }
            Ok(out)
        };
        let (fixed, added) = (only(before, after)?, only(after, before)?);
        Ok((fixed, added))
    }

    /// Advisory records worth explaining that are not stored yet, or changed since: for language
    /// packages, also those of a repository, every advisory that covers the installed version, for
    /// distribution packages
    /// (which list hundreds of open ones) and for Go itself those the update fixes, and always
    /// those it brings. OSV's `modified` time says whether a stored record is current.
    fn wanted_advisories(
        &self,
        items: &[(Item, Option<String>)],
    ) -> Result<Vec<(Question, Option<Evidence>)>> {
        let (mut first, mut later) = (Vec::new(), Vec::new());
        let mut of_actions = HashSet::new();
        let mut of_step = HashSet::new();
        let names = items
            .iter()
            .flat_map(|(i, newer)| i.osv.iter().map(move |name| (i, newer, name)));
        for (i, newer, (eco, package)) in names {
            let version = if i.is_action() { "" } else { &i.version };
            let Ok((covering, _)) = self.listed(eco, package, version)? else {
                continue;
            };
            if let Some(v) = i.newer_for_advisories(newer.as_deref())
                && let Ok((left, _)) = self.listed(eco, package, v)?
            {
                if i.registry.is_none() {
                    later.extend(not_in(covering.clone(), &left));
                }
                later.extend(not_in(left, &covering));
            }
            if i.registry.is_some() || i.used.is_some() {
                if i.is_action() {
                    of_actions.extend(covering.iter().map(|a| a.id.clone()));
                }
                if i.step.is_some() {
                    of_step.extend(covering.iter().map(|a| a.id.clone()));
                    for (v, _) in &i.between {
                        if let Ok((more, _)) = self.listed(eco, package, v)? {
                            of_step.extend(more.iter().map(|a| a.id.clone()));
                            later.extend(more);
                        }
                    }
                }
                first.extend(covering);
            }
        }
        let mut seen = HashSet::new();
        let mut wanted = Vec::new();
        for a in first.into_iter().chain(later) {
            let Some(url) = parse::advisory_url(&a.id) else {
                continue;
            };
            let of_action = of_actions.contains(&a.id);
            let of_step = of_step.contains(&a.id);
            if !seen.insert(a.id) {
                continue;
            }
            let q = (url, Subject::default());
            let mut stored = self.store.evidence(&q.0, &q.1)?;
            // One that an earlier steward read does not say what it covers of an action. Asked whole again, since a "not
            // modified" would keep it.
            if of_action {
                stored = stored
                    .filter(|e| matches!(&e.facts, Facts::Advisory(x) if x.affected.is_some()));
            }
            // The same for what says that a package is given up.
            if of_step {
                stored = stored
                    .filter(|e| matches!(&e.facts, Facts::Advisory(x) if x.unmaintained.is_some()));
            }
            let current = stored.as_ref().is_some_and(|e| match &e.facts {
                Facts::Advisory(x) => is_current(x, &a.modified),
                _ => false,
            });
            if !current {
                wanted.push((q, stored));
            }
        }
        Ok(wanted)
    }

    /// The GitHub repository an item is published from. Only its registry's metadata or a Go
    /// module's path can say so; Node.js is the one steward knows. Of the packages of a repository GitHub is asked only
    /// about actions, whose names are repositories, and about the one package a check is for (ADR-040).
    fn repository(&self, i: &Item) -> Result<Option<String>> {
        if i.is_action() {
            return Ok(Some(i.package.clone()));
        }
        if let Some(named) = i.step.as_ref().and_then(|s| s.notes_from.as_ref()) {
            return Ok(Some(named.clone()));
        }
        if i.used.is_some() && i.step.is_none() {
            return Ok(None);
        }
        if i.is_node() {
            return Ok(Some("nodejs/node".to_string()));
        }
        if i.registry == Some(Source::GoProxy) {
            return Ok(github::repository_of_module(&i.package));
        }
        let question = i
            .registry
            .and_then(|s| registry_question(s, &i.ecosystem, &i.package));
        let Some(q) = question else {
            return Ok(None);
        };
        Ok(match self.answer(&q)?.map(|e| e.facts) {
            Ok(Facts::Releases(r)) => r.repository,
            _ => None,
        })
    }

    fn reports(&self, items: &[(Item, Option<String>)], now_ms: i64) -> Result<Vec<ItemReport>> {
        let mut reports: Vec<ItemReport> = items
            .iter()
            .map(|(i, newer)| self.report(i, newer.as_deref(), now_ms))
            .collect::<Result<_>>()?;
        let distributions = items.iter().map(|(i, _)| {
            let (ecosystem, _) = i.osv.first().filter(|_| i.is_distribution_package())?;
            Some(ecosystem.as_str())
        });
        mark_uncovered_releases(&mut reports, distributions.collect());
        if self.window.is_some() {
            self.add_failed(&mut reports)?;
        }
        Ok(reports)
    }

    /// Adds the sources whose last attempt failed to the reports that still use an earlier
    /// answer of theirs. Release notes and advisory records decide no label and are left out,
    /// as in [`crate::updates::updates`].
    fn add_failed(&self, reports: &mut [ItemReport]) -> Result<()> {
        // Evidence row id → the failed attempt to renew it and when it was retrieved.
        let mut renewing: HashMap<i64, (FailedAttempt, i64)> = HashMap::new();
        for f in self.store.all_failed_attempts()? {
            let Some(e) = self.store.evidence(&f.url, &f.subject)? else {
                continue;
            };
            let decides = !matches!(e.facts, Facts::ReleaseNotes(_) | Facts::Advisory(_));
            if decides && f.failed_at_ms > e.retrieved_at_ms {
                renewing.insert(e.id, (f, e.retrieved_at_ms));
            }
        }
        for r in reports {
            for cited in &r.evidence {
                let Some((f, answered)) = renewing.get(&cited.id) else {
                    continue;
                };
                // OSV's lists are dropped when one of them is missing or the release is not
                // covered, but they stay cited.
                if cited.about == Topic::Advisories && r.advisories.is_none() {
                    continue;
                }
                let source =
                    Source::parse(&f.source).map_or(f.source.clone(), |s| s.title().into());
                let entry = Failed {
                    source: source.clone(),
                    failed_at_ms: f.failed_at_ms,
                    why: f.why.clone(),
                    asked: f.asked,
                    answer_retrieved_ms: *answered,
                };
                match r.failed.iter_mut().find(|x| x.source == source) {
                    None => r.failed.push(entry),
                    Some(x) => {
                        let oldest = x.answer_retrieved_ms.min(*answered);
                        // A request that was sent and failed is the last attempt; one not sent
                        // later adds nothing.
                        if (entry.asked, entry.failed_at_ms) > (x.asked, x.failed_at_ms) {
                            *x = entry;
                        }
                        x.answer_retrieved_ms = oldest;
                    }
                }
            }
        }
        Ok(())
    }

    /// `newer` as in [`Reader::with_newer`].
    fn report(&self, i: &Item, newer: Option<&str>, now_ms: i64) -> Result<ItemReport> {
        let off = |s: Source| format!("{} is turned off in the settings", s.title());
        let mut out = ItemReport {
            environment: i.environment.clone(),
            key: i.key.clone(),
            name: i.name.clone(),
            ecosystem: i.ecosystem.clone(),
            package: i.package.clone(),
            installed: i.version.clone(),
            ..ItemReport::default()
        };
        out.missing.extend(i.missing.clone());
        out.dependency = i.used.as_ref().map(|u| Dependency {
            repository: u.repository.clone(),
            manager: Some(u.manager),
            project: u.project.clone(),
            used_by: u.members.clone(),
            ..Dependency::default()
        });
        if i.is_action() {
            out.newer = newer.map(str::to_string);
            self.read_action(i, newer, &mut out)?;
            return Ok(out);
        }
        if let Some(p) = &i.product {
            for s in p.sources().filter(|s| !self.opts.on(*s)) {
                out.lacks(p.topic(s), off(s));
            }
            out.read_product(p, self.product_lines(i)?, now_ms);
        } else {
            out.newer = newer.map(str::to_string);
        }
        if let Some(source) = i.registry {
            let question = registry_question(source, &i.ecosystem, &i.package);
            match question.filter(|_| self.opts.on(source)) {
                None => out.lacks(Topic::Versions, off(source)),
                Some(q) => match self.answer(&q)? {
                    Err(why) => out.lacks(Topic::Versions, why),
                    Ok(e) => {
                        out.cite(Topic::Versions, e.id);
                        out.read_releases(i.scheme, source, &e.facts);
                        if let (Some(u), Some(d), Facts::Releases(r)) =
                            (&i.used, &mut out.dependency, &e.facts)
                        {
                            // Nobody's requirement allows or forbids anything when only other packages need it.
                            let allowed = (!u.members.is_empty()).then(|| u.newest_allowed(r, i));
                            match allowed {
                                Some(Ok(v)) => d.allowed = Some(v),
                                Some(Err(why)) => d.allowed_unknown = Some(why),
                                None => {}
                            }
                            if let Some(why) = u.latest_can_be_excluded(r, i) {
                                out.missing.push(Missing {
                                    about: Topic::Versions,
                                    why: why.into(),
                                });
                            }
                            d.newest = r.latest.clone();
                            d.locked_listed = r.releases.iter().any(|x| x.version == i.version);
                        }
                    }
                },
            }
        }
        if let Some(v) = newer.filter(|_| i.used.is_none()) {
            let published_ms = match &out.newer {
                Some(_) => out.newer_published_ms,
                None => out.newest_line.as_ref().and_then(|l| l.published_ms),
            };
            match self.notes(i, v, published_ms)? {
                Ok(n) => {
                    out.cite(Topic::ReleaseNotes, n.evidence);
                    out.notes = Some(n);
                }
                Err(why) => out.notes_missing = Some(why),
            }
            if i.is_distribution_package() {
                out.read_archive(i, v);
            }
        }
        if i.osv.is_empty() {
            // The advisories of Windows or a Linux distribution are those of what is installed
            // on it, and Node.js marks its security releases itself.
            let parts = i.ecosystem == OPERATING_SYSTEM
                && i.product.as_ref().is_some_and(|p| p.scheme.is_none());
            if !parts && !i.is_node() {
                out.lacks(
                    Topic::Advisories,
                    "no source steward asks lists security advisories for it".into(),
                );
            }
            return Ok(out);
        }
        if !self.opts.on(Source::Osv) {
            out.lacks(Topic::Advisories, off(Source::Osv));
            return Ok(out);
        }
        self.read_advisories(i, i.newer_for_advisories(newer), &mut out)?;
        Ok(out)
    }

    /// What is known about an action: from GitHub's tags what its reference is and which version is the newest, from the
    /// release of that one since when, and from OSV.dev's records, by their ranges, what covers either.
    fn read_action(&self, i: &Item, newer: Option<&str>, out: &mut ItemReport) -> Result<()> {
        const OSV_NEEDS: &str =
            "OSV.dev is asked about an action only when GitHub confirms how its name is written";
        let off = |s: Source| format!("{} is turned off in the settings", s.title());
        let named = short(&i.version);
        out.installed = named.clone();
        if let Some(d) = &mut out.dependency {
            d.reference = Some(i.version.clone());
        }
        let question = registry_question(Source::GitHub, &i.ecosystem, &i.package);
        let answer = match question.filter(|_| self.opts.on(Source::GitHub)) {
            None => Err(off(Source::GitHub)),
            Some(q) => self.answer(&q)?.and_then(|e| match e.facts {
                Facts::Releases(r) => Ok((r, e.id)),
                _ => Err("GitHub has no public repository of that name".into()),
            }),
        };
        let (tags, id) = match answer {
            Ok(x) => x,
            Err(why) => {
                out.lacks(Topic::Versions, why);
                out.lacks(Topic::Advisories, OSV_NEEDS.into());
                return Ok(());
            }
        };
        out.cite(Topic::Versions, id);
        let version = i.stands_for(&tags);
        if let Some(d) = &mut out.dependency {
            d.newest = tags.latest.clone();
            // It names one version, so no other is allowed.
            d.allowed = version.clone().ok();
            d.stands_for = version.clone().ok();
            d.locked_listed = version.is_ok();
        }
        match &version {
            Ok(v) if *v != i.version => out.installed = format!("{named} ({v})"),
            Ok(_) => {}
            Err(why) => out.lacks(
                Topic::Comparison,
                format!("which version {named} is not known: {why}"),
            ),
        }
        out.installed_offered = version.is_ok();
        if tags.latest.is_none() {
            let why = "none of the tags GitHub gives is a version that is no pre-release";
            out.lacks(Topic::Versions, why.into());
        } else if newer.is_none() && version.is_ok() && tags.older_left_out {
            let why = "it has more tags than the 100 GitHub gives at once, and a newer version can be among the others";
            out.lacks(Topic::Versions, why.into());
        }
        if let (Some(n), Ok(v)) = (newer, &version) {
            out.major = is_major(i.scheme, v, n);
            self.read_release(i, n, out)?;
        }
        if !self.opts.on(Source::Osv) {
            out.lacks(Topic::Advisories, off(Source::Osv));
            return Ok(());
        }
        if tags.repository.as_ref() != Some(&i.package) {
            out.lacks(
                Topic::Advisories,
                match &tags.repository {
                    Some(r) => format!(
                        "GitHub calls it {r}, and OSV.dev lists advisories only under the name as GitHub writes it"
                    ),
                    None => OSV_NEEDS.into(),
                },
            );
            return Ok(());
        }
        self.read_action_advisories(i, &tags, version.ok().as_deref(), newer, out)
    }

    /// When an action's newer version was released, and its notes.
    fn read_release(&self, i: &Item, newer: &str, out: &mut ItemReport) -> Result<()> {
        let Some(q) = i.notes_question(&i.package, newer) else {
            return Ok(());
        };
        let why = match self.answer(&q)? {
            Ok(Evidence {
                facts: Facts::ReleaseNotes(n),
                id,
                ..
            }) => {
                out.cite(Topic::Versions, id);
                out.cite(Topic::ReleaseNotes, id);
                out.newer_published_ms = n.published_ms;
                out.notes = Some(Notes {
                    tag: n.tag,
                    url: n.url,
                    evidence: id,
                });
                if n.published_ms.is_some() {
                    return Ok(());
                }
                format!("GitHub gives no release date for {newer}")
            }
            Ok(_) => format!(
                "{newer} is a tag, and none of the newest releases of its repository is of it"
            ),
            Err(why) => why,
        };
        out.notes_missing = out.notes.is_none().then(|| why.clone());
        out.lacks(Topic::ReleaseDate, why);
        Ok(())
    }

    /// OSV.dev cannot compare the versions of actions, so its records are read for the ranges they cover.
    fn read_action_advisories(
        &self,
        i: &Item,
        tags: &Releases,
        version: Option<&str>,
        newer: Option<&str>,
        out: &mut ItemReport,
    ) -> Result<()> {
        let mut all = Vec::new();
        for (eco, package) in &i.osv {
            match self.listed(eco, package, "")? {
                Ok((ids, id)) => {
                    out.cite(Topic::Advisories, id);
                    all.extend(ids);
                }
                Err(why) => {
                    out.lacks(Topic::Advisories, why);
                    return Ok(());
                }
            }
        }
        let mut found = Vec::new();
        for a in all {
            // One that changed since says what it covered then.
            let record = self.record(&a.id)?;
            let Some((record, row)) = record.filter(|(r, _)| is_current(r, &a.modified)) else {
                found.push(Covered {
                    id: a.id,
                    used: None,
                    newer: None,
                });
                continue;
            };
            if record.withdrawn {
                continue;
            }
            out.cite(Topic::Advisories, row);
            let covers = |reference: &str, version: &str| {
                workflows::covers(&record, &i.package, tags, reference, version)
            };
            found.push(Covered {
                id: a.id,
                used: version.and_then(|v| covers(&i.version, v)),
                newer: newer.and_then(|n| covers(n, n)),
            });
        }
        let ids = |of: &dyn Fn(&Covered) -> bool| -> Vec<String> {
            let of = found.iter().filter(|f| of(f));
            of.map(|f| f.id.clone()).collect()
        };
        let open = ids(&|f| f.used.is_none());
        if open.is_empty() {
            out.advisories = Some(ids(&|f| f.used == Some(true)));
        } else {
            let why = format!(
                "whether {} is covered by {}",
                out.installed,
                open.join(", ")
            );
            out.lacks(Topic::Advisories, why);
        }
        if newer.is_none() {
            return Ok(());
        }
        let newer_open = ids(&|f| f.newer.is_none());
        if open.is_empty() && newer_open.is_empty() {
            out.fixed_by_newer = Some(ids(&|f| f.used == Some(true) && f.newer == Some(false)));
            out.added_by_newer = Some(ids(&|f| f.used == Some(false) && f.newer == Some(true)));
        } else if open.is_empty() {
            let why = format!(
                "whether the newer version is covered by {}",
                newer_open.join(", ")
            );
            out.lacks(Topic::Advisories, why);
        }
        Ok(())
    }

    fn read_advisories(&self, i: &Item, newer: Option<&str>, out: &mut ItemReport) -> Result<()> {
        // With one of several lists missing, the others would read as the whole answer.
        let mut covering = Some(Vec::new());
        let mut differences = newer.map(|_| (Vec::new(), Vec::new()));
        let mut missing = BTreeSet::new();
        for (eco, package) in &i.osv {
            let (all, id) = match self.listed(eco, package, &i.version)? {
                Ok(x) => x,
                Err(why) => {
                    missing.insert(why);
                    (covering, differences) = (None, None);
                    continue;
                }
            };
            out.cite(Topic::Advisories, id);
            if let Some(c) = &mut covering {
                c.extend(all.iter().map(|a| a.id.clone()));
            }
            let Some(v) = newer else { continue };
            match self.listed(eco, package, v)? {
                Ok((left, id)) => {
                    out.cite(Topic::Advisories, id);
                    if let Some((fixed, added)) = &mut differences {
                        let (f, a) = self.difference(&all, &left)?;
                        fixed.extend(f);
                        added.extend(a);
                    }
                }
                Err(why) => {
                    missing.insert(why);
                    differences = None;
                }
            }
        }
        out.advisories = covering;
        if let Some((fixed, added)) = differences {
            for id in fixed.iter().chain(&added) {
                if let Some((_, row)) = self.record(id)? {
                    out.cite(Topic::Advisories, row);
                }
            }
            (out.fixed_by_newer, out.added_by_newer) = (Some(fixed), Some(added));
        }
        for why in missing {
            out.lacks(Topic::Advisories, why);
        }
        Ok(())
    }

    /// The stored release notes of a newer version, or why there are none.
    fn notes(&self, i: &Item, newer: &str, published_ms: Option<i64>) -> Result<Answer<Notes>> {
        if !self.opts.on(Source::GitHub) {
            return Ok(Err("GitHub releases are turned off in the settings".into()));
        }
        let repository = self.repository(i)?;
        let Some((repository, q)) =
            repository.and_then(|r| i.notes_question(&r, newer).map(|q| (r, q)))
        else {
            return Ok(Err("no GitHub repository is known for it".into()));
        };
        if let Some(why) = self.failures.get(&q) {
            return Ok(Err(why.clone()));
        }
        Ok(match self.store.evidence(&q.0, &q.1)? {
            None => Err(self.last_attempt(&q, None)?.unwrap_or_else(|| {
                format!(
                    "github.com/{repository} was not known when the list was made; the next check can ask"
                )
            })),
            Some(e) => match e.facts {
                Facts::ReleaseNotes(n) if !same_release(published_ms, n.published_ms) => {
                    Err(format!(
                        "github.com/{repository} has a {newer} from another time, which can be another package's"
                    ))
                }
                Facts::ReleaseNotes(n) => Ok(Notes {
                    tag: n.tag,
                    url: n.url,
                    evidence: e.id,
                }),
                _ => Err(format!(
                    "github.com/{repository} has no recent release for {newer}"
                )),
            },
        })
    }
}

/// Whether a record is the one OSV.dev lists as changed at `listed`. The list gives microseconds, the record nanoseconds.
fn is_current(record: &Advisory, listed: &str) -> bool {
    let listed = parse_utc(listed);
    listed.is_some() && parse_utc(&record.modified) == listed
}

/// Whether an advisory covers the version of an action that is used, and the newer one. `None`: not known.
struct Covered {
    id: String,
    used: Option<bool>,
    newer: Option<bool>,
}

/// OSV answers "no advisories" for a distribution release it does not know. A release it does
/// know always has some: when none of its packages has one, the answers mean nothing.
fn mark_uncovered_releases(reports: &mut [ItemReport], distributions: Vec<Option<&str>>) {
    let listed: HashSet<&str> = std::iter::zip(reports.iter(), &distributions)
        .filter(|(r, _)| r.advisories.as_ref().is_some_and(|a| !a.is_empty()))
        .filter_map(|(_, d)| *d)
        .collect();
    for (r, d) in std::iter::zip(reports, distributions) {
        if let Some(d) = d
            && r.advisories.is_some()
            && !listed.contains(d)
        {
            (r.advisories, r.fixed_by_newer, r.added_by_newer) = (None, None, None);
            r.lacks(
                Topic::Advisories,
                format!(
                    "OSV.dev lists nothing for any package of {d}, so it may not cover this release"
                ),
            );
        }
    }
}

struct Run<'a, T> {
    store: &'a mut Store,
    transport: &'a T,
    opts: &'a CheckOptions,
    stop: &'a AtomicBool,
    failures: Failures,
    usage: Vec<Usage>,
}

/// Asks what `plan` lists and stores every answer as it arrives, so an interrupted check
/// keeps what it already has. Nothing is sent about repositories when a file that decided the list
/// changed since, or when `opts` are not the ones it was made with. Once `stop` is set nothing more is sent and waits end; a request
/// already sent finishes and its answer is stored.
pub fn run<T: Transport>(
    store: &mut Store,
    plan: &Plan,
    opts: &CheckOptions,
    transport: &T,
    stop: &AtomicBool,
) -> Result<CheckReport> {
    plan.named.unchanged(opts)?;
    let transport = &Stoppable {
        inner: transport,
        stop,
    };
    let started = transport.now_ms();
    let mut run = Run {
        store,
        transport,
        opts,
        stop,
        failures: HashMap::new(),
        usage: Vec::new(),
    };
    run.registries_and_documents(plan)?;
    let github = plan
        .disclosures
        .iter()
        .find(|d| d.source == Source::GitHub.id() && d.contacted);
    // One session, so that its share of requests holds for the tags of actions and for releases together.
    let last = run.store.last_answer_ms(Source::GitHub.id())?;
    let mut github = github.map(|d| (d, Session::new(transport, Source::GitHub).after(last)));
    if let Some((disclosed, session)) = &mut github {
        run.tags(session, disclosed, &plan.items)?;
    }

    // The newer version decides what OSV is asked besides the installed one.
    let items = run.reader().with_newer(plan.items.clone())?;
    let mut unread = 0;
    let osv = plan
        .disclosures
        .iter()
        .find(|d| d.source == Source::Osv.id() && d.contacted);
    if let Some(osv) = osv {
        let last = run.store.last_answer_ms(Source::Osv.id())?;
        let mut session = Session::new(transport, Source::Osv).after(last);
        run.osv_queries(&mut session, osv, &items)?;
        unread = run.advisories(&mut session, &items)?;
        run.usage.push(usage(Source::Osv, &session));
    }
    if let Some((disclosed, mut session)) = github {
        run.step_notes(&mut session, disclosed, &items)?;
        run.release_notes(&mut session, disclosed, &items)?;
        run.usage.push(usage(Source::GitHub, &session));
    }
    let asks_steward = plan
        .disclosures
        .iter()
        .any(|d| d.source == Source::Steward.id() && d.contacted);
    let steward = asks_steward.then(|| {
        let mut session = Session::new(transport, Source::Steward);
        let latest = update::latest(&mut session, update::INSTALLED);
        run.usage.push(usage(Source::Steward, &session));
        latest
    });
    let notes_unread = run.notes_unread(&items)?;
    let now = transport.now_ms();
    let reports = run.reader().reports(&items, now)?;
    let (dependencies, reports) = reports.into_iter().partition(|r| r.dependency.is_some());

    run.store
        .delete_evidence_expired_before(now - KEEP_EXPIRED_MS)?;
    let mut usage = run.usage;
    usage.retain(|u| u.requests > 0);
    Ok(CheckReport {
        items: reports,
        dependencies,
        usage,
        advisories_unread: unread,
        notes_unread,
        duration_ms: u64::try_from(now - started).unwrap_or(0),
        stopped: stop.load(SeqCst),
        steward,
    })
}

/// Longest part of a wait between two looks at the stop flag.
const WAIT_SLICE: Duration = Duration::from_millis(200);

/// A transport that sends nothing once `stop` is set and cuts every wait short then.
struct Stoppable<'a, T> {
    inner: &'a T,
    stop: &'a AtomicBool,
}

impl<T: Transport> Transport for Stoppable<'_, T> {
    fn send(&self, request: &Request) -> std::result::Result<Response, TransportError> {
        // After any pace wait, right before sending.
        if self.stop.load(SeqCst) {
            return Err(TransportError::Stopped);
        }
        self.inner.send(request)
    }

    fn now_ms(&self) -> i64 {
        self.inner.now_ms()
    }

    fn wait(&self, time: Duration) {
        let mut left = time;
        while !left.is_zero() && !self.stop.load(SeqCst) {
            let slice = left.min(WAIT_SLICE);
            self.inner.wait(slice);
            left -= slice;
        }
    }
}

fn usage<T: Transport>(source: Source, s: &Session<T>) -> Usage {
    Usage {
        source: source.id(),
        host: source.host(),
        requests: s.requests,
        not_modified: s.not_modified,
        bytes: s.bytes,
        stopped: s.stopped().map(str::to_string),
    }
}

/// The subjects one address is asked about, each with its stored answer.
type Subjects = Vec<(Subject, Option<Evidence>)>;

/// What kind of statement a source's answers are (ADR-021). endoflife.date is kept by
/// volunteers, not by the vendors.
fn kind(source: Source) -> EvidenceKind {
    match source {
        Source::Osv | Source::GitHub => EvidenceKind::VendorClaim,
        Source::EndOfLife => EvidenceKind::CommunityReport,
        _ => EvidenceKind::ObservedFact,
    }
}

/// Facts and text for each subject, from one answer.
fn read(source: Source, subjects: &Subjects, body: &[u8]) -> Answer<Vec<(Facts, Option<String>)>> {
    if source.document().is_some() {
        let products: Vec<&str> = subjects.iter().map(|(s, _)| s.package.as_str()).collect();
        let facts = lines::read(source, body, &products)?;
        return Ok(facts.into_iter().map(|f| (f, None)).collect());
    }
    let one = |(s, _): &(Subject, _)| match source {
        Source::Osv => parse::osv_advisory(body),
        Source::GitHub if s.version.is_empty() => Ok((github::tags(body)?, None)),
        Source::GitHub if s.ecosystem == ecosystem::GITHUB_ACTIONS => {
            github::release_of_tag(body, &s.version)
        }
        Source::GitHub => github::notes(body, &s.package, &s.version),
        Source::CratesIo if !s.version.is_empty() => Ok((parse::needs(body, &s.version)?, None)),
        _ => Ok((parse::releases(source, &s.package, body)?, None)),
    };
    subjects.iter().map(one).collect()
}

/// [`get`], and whether a request was sent: a source given up on earlier in the check, or whose
/// share of requests is used, is not asked. Nothing is asked once the check is stopped.
fn ask<T: Transport>(
    session: &mut Session<T>,
    source: Source,
    url: &str,
    subjects: Subjects,
    stop: &AtomicBool,
) -> (Answer<Vec<Evidence>>, bool) {
    if stop.load(SeqCst) {
        return (Err(STOPPED.into()), false);
    }
    let before = session.requests;
    let r = get(session, source, url, subjects);
    (r, session.requests > before)
}

/// Fetches an address, or confirms the stored answers with the source: one answer per subject.
fn get<T: Transport>(
    session: &mut Session<T>,
    source: Source,
    url: &str,
    subjects: Subjects,
) -> Answer<Vec<Evidence>> {
    // "Not modified" has to hold for every subject, so all must come from the same document.
    let validators = |e: &Evidence| (e.etag.clone(), e.last_modified.clone());
    let mut stored = subjects.iter().map(|(_, e)| e.as_ref().map(validators));
    let first = stored.next().flatten();
    let same = stored.all(|other| other == first);
    // It would also keep what an earlier steward read of the answer, without what this one looks for.
    let whole = subjects.iter().flat_map(|(_, e)| e).any(lacks_runtime);
    let (etag, modified) = first.filter(|_| same && !whole).unwrap_or_default();
    let r = session.fetch(url, None, etag.as_deref(), modified.as_deref())?;
    let retrieved_at_ms = session.now_ms();
    let expires_at_ms = session.expires_at_ms(&r);
    if r.status == 304 {
        if etag.is_none() && modified.is_none() {
            return Err("HTTP 304 without a stored answer".into());
        }
        let stored = subjects.into_iter().filter_map(|(_, e)| e);
        let confirmed = stored.map(|stored| Evidence {
            http_status: 304,
            etag: r.etag.clone().or(stored.etag),
            last_modified: r.last_modified.clone().or(stored.last_modified),
            retrieved_at_ms,
            expires_at_ms,
            ..stored
        });
        return Ok(confirmed.collect());
    }
    let found = r.status == 200;
    let answers = if found {
        read(source, &subjects, &r.body)?
    } else {
        vec![(Facts::NotFound, None); subjects.len()]
    };
    let content_sha256 = r.body_sha256();
    Ok(std::iter::zip(subjects, answers)
        .map(|((subject, _), (facts, text))| Evidence {
            id: 0,
            source: source.id().to_string(),
            kind: kind(source),
            url: url.to_string(),
            subject,
            facts,
            text,
            http_status: r.status,
            content_sha256: content_sha256.clone(),
            etag: r.etag.clone().filter(|_| found),
            last_modified: r.last_modified.clone().filter(|_| found),
            retrieved_at_ms,
            expires_at_ms,
        })
        .collect())
}

impl<T: Transport> Run<'_, T> {
    fn reader(&self) -> Reader<'_> {
        Reader {
            store: self.store,
            failures: &self.failures,
            opts: self.opts,
            window: None,
            command: CHECK,
        }
    }

    /// Stores the answers, or remembers the failure for each question that needed one. `asked`:
    /// the request was sent. A question the stop kept from being asked is remembered for this run
    /// only.
    fn keep(
        &mut self,
        source: Source,
        url: &str,
        about: Vec<Subject>,
        (r, asked): (Answer<Vec<Evidence>>, bool),
    ) -> Result<()> {
        let why = match r {
            Ok(answers) => return Ok(self.store.save_evidence(&answers)?),
            Err(why) => why,
        };
        let now = self.transport.now_ms();
        let mut attempts = Vec::new();
        for s in about {
            // A document is asked again for one product while its answers about others still hold.
            let stored = self.store.evidence(url, &s)?;
            if self.opts.refresh || stored.is_none_or(|e| !e.is_fresh(now)) {
                self.failures
                    .insert((url.to_string(), s.clone()), why.clone());
                // Also for `steward updates`, which keeps using a recent answer. A question not
                // asked because of the stop is no failure of the source; one that failed before
                // the stop, or while its request was on its way, is.
                if why == STOPPED {
                    continue;
                }
                attempts.push(FailedAttempt {
                    source: source.id().to_string(),
                    url: url.to_string(),
                    subject: s,
                    why: clean(&why),
                    failed_at_ms: now,
                    asked,
                });
            }
        }
        Ok(self.store.save_failed_attempts(&attempts)?)
    }

    fn with_stored(&self, url: &str, about: Vec<Subject>) -> Result<Subjects> {
        let stored = |s: Subject| {
            let e = self.store.evidence(url, &s)?;
            Ok((s, e))
        };
        about.into_iter().map(stored).collect()
    }

    /// Asks every registry and for every document, one thread per host. Only this thread
    /// writes to the store.
    fn registries_and_documents(&mut self, plan: &Plan) -> Result<()> {
        // Source → (address, what it is asked about).
        let mut asks: BTreeMap<Source, Vec<(String, Subjects)>> = BTreeMap::new();
        for d in &plan.disclosures {
            // steward's feed is asked at the end and never stored. GitHub is asked by itself, before OSV.dev and after it.
            let apart = [Source::Steward, Source::GitHub];
            let Some(source) = Source::parse(d.source).filter(|s| !apart.contains(s)) else {
                continue;
            };
            let mut questions: Vec<(String, Vec<Subject>)> = Vec::new();
            if let Some(doc) = d.document.as_ref().filter(|doc| !doc.fresh) {
                let question = |p: &&str| document_question(source, p);
                let about = doc.used_for.iter().filter_map(question).map(|q| q.1);
                questions.push((doc.url.to_string(), about.collect()));
            }
            // OSV has no registry address: it is asked later.
            let own = plan.items.iter().filter(|i| i.registry == Some(source));
            let own: HashSet<&str> = own.map(|i| i.package.as_str()).collect();
            for a in d.asks.iter().filter(|a| !a.fresh) {
                let q = registry_question(source, &a.ecosystem, &a.package);
                let Some((url, subject)) = q else { continue };
                let itself = own.contains(a.package.as_str()).then_some(subject);
                let needing = plan.named.needing();
                let needing = needing.filter(|l| source == Source::CratesIo && l.name == a.package);
                let needs = needing.filter_map(|l| Some(needs_question(&l.name, &l.version)?.1));
                questions.push((url, itself.into_iter().chain(needs).collect()));
            }
            for (url, about) in questions {
                let subjects = self.with_stored(&url, about)?;
                asks.entry(source).or_default().push((url, subjects));
            }
        }
        let mut paced = Vec::new();
        for (source, questions) in asks {
            let last = self.store.last_answer_ms(source.id())?;
            paced.push((source, last, questions));
        }
        let (transport, stop) = (self.transport, self.stop);
        let (tx, rx) = mpsc::channel();
        std::thread::scope(|scope| {
            let mut threads = Vec::new();
            for (source, last, questions) in paced {
                let tx = tx.clone();
                threads.push(scope.spawn(move || {
                    let mut session = Session::new(transport, source).after(last);
                    for (url, subjects) in questions {
                        let about = subjects.iter().map(|(s, _)| s.clone()).collect();
                        let r = ask(&mut session, source, &url, subjects, stop);
                        // The receiver is gone when storing an answer failed.
                        if tx.send((source, url, about, r)).is_err() {
                            break;
                        }
                    }
                    usage(source, &session)
                }));
            }
            drop(tx);
            for (source, url, about, r) in rx {
                self.keep(source, &url, about, r)?;
            }
            self.usage
                .extend(threads.into_iter().filter_map(|t| t.join().ok()));
            Ok(())
        })
    }

    /// Asks GitHub for the tags of the actions the plan lists. They say what may be asked of OSV.dev, and which release is
    /// worth asking for.
    fn tags(
        &mut self,
        session: &mut Session<T>,
        disclosed: &Disclosure,
        items: &[Item],
    ) -> Result<()> {
        let asks = disclosed.asks.iter().filter(|a| !a.fresh);
        let listed: HashSet<&str> = asks.map(|a| a.package.as_str()).collect();
        let now = self.transport.now_ms();
        let mut queue = BTreeMap::new();
        let actions = items.iter().filter(|i| i.is_action());
        for i in actions.filter(|i| listed.contains(i.package.as_str())) {
            for (_, (url, subject)) in i.questions(self.opts) {
                let stored = self.store.evidence(&url, &subject)?;
                if self.opts.refresh || stored.as_ref().is_none_or(|e| !e.is_fresh(now)) {
                    queue.insert(url, (subject, stored));
                }
            }
        }
        // As for release notes: what was never answered first.
        let mut queue: Vec<_> = queue.into_iter().collect();
        queue.sort_by_key(|(_, (_, stored))| stored.as_ref().map(|e| e.retrieved_at_ms));
        for (url, (subject, stored)) in queue {
            let r = if session.requests < MAX_TAG_REQUESTS {
                let about = vec![(subject.clone(), stored)];
                ask(session, Source::GitHub, &url, about, self.stop)
            } else {
                let why = "a check asks GitHub about the tags of at most 20 actions; the next one goes on";
                (Err(why.to_string()), false)
            };
            self.keep(Source::GitHub, &url, vec![subject], r)?;
        }
        Ok(())
    }

    fn osv_queries(
        &mut self,
        session: &mut Session<T>,
        disclosed: &Disclosure,
        items: &[(Item, Option<String>)],
    ) -> Result<()> {
        // Only what the plan listed, even when an answer expired since.
        let listed: HashSet<(&str, &str)> = disclosed
            .asks
            .iter()
            .filter(|a| !a.fresh)
            .map(|a| (a.ecosystem.as_str(), a.package.as_str()))
            .collect();
        let now = self.transport.now_ms();
        let mut subjects = BTreeSet::new();
        for (i, newer) in items {
            if i.is_action() && !self.reader().is_known(i)? {
                continue;
            }
            for (eco, package) in &i.osv {
                if !listed.contains(&(eco.as_str(), package.as_str())) {
                    continue;
                }
                for v in i.versions_for_advisories(newer.as_deref()) {
                    let (url, subject) = osv_question(eco, package, v);
                    let stored = self.store.evidence(&url, &subject)?;
                    if self.opts.refresh || stored.is_none_or(|e| !e.is_fresh(now)) {
                        subjects.insert(subject);
                    }
                }
            }
        }
        let subjects: Vec<Subject> = subjects.into_iter().collect();
        for batch in subjects.chunks(OSV_BATCH) {
            self.osv_batch(session, batch)?;
        }
        Ok(())
    }

    /// One batch of queries with all its pages. A query whose pages could not all be read has
    /// no answer: a cut list would read as fewer advisories.
    fn osv_batch(&mut self, session: &mut Session<T>, batch: &[Subject]) -> Result<()> {
        let mut found: Vec<Vec<AdvisoryRef>> = vec![Vec::new(); batch.len()];
        let mut open: Vec<(usize, Option<String>)> = (0..batch.len()).map(|n| (n, None)).collect();
        let mut page = 0;
        while !open.is_empty() {
            let queries: Vec<OsvQuery> = open
                .iter()
                .map(|(n, token)| OsvQuery {
                    ecosystem: batch[*n].ecosystem.clone(),
                    package: batch[*n].package.clone(),
                    version: batch[*n].version.clone(),
                    page_token: token.clone(),
                })
                .collect();
            let before = session.requests;
            let answer = if self.stop.load(SeqCst) {
                Err(STOPPED.to_string())
            } else if page == OSV_PAGES {
                Err("more advisories than steward reads for one version".to_string())
            } else {
                let body = parse::osv_batch_body(&queries);
                session
                    .fetch(parse::OSV_BATCH, Some(&body), None, None)
                    .and_then(|r| match r.status {
                        200 => Ok((parse::osv_batch(&r.body, queries.len())?, r)),
                        s => Err(format!("HTTP {s}")),
                    })
            };
            // Their first page was sent earlier.
            let asked = page > 0 || session.requests > before;
            page += 1;
            let (results, response) = match answer {
                Ok(x) => x,
                Err(why) => {
                    let about = open.into_iter().map(|(n, _)| batch[n].clone()).collect();
                    return self.keep(Source::Osv, parse::OSV_BATCH, about, (Err(why), asked));
                }
            };
            let hash = response.body_sha256();
            let mut next = Vec::new();
            let mut complete = Vec::new();
            for ((n, _), (ids, token)) in open.into_iter().zip(results) {
                found[n].extend(ids);
                if token.is_some() {
                    next.push((n, token));
                    continue;
                }
                complete.push(Evidence {
                    id: 0,
                    source: Source::Osv.id().to_string(),
                    kind: EvidenceKind::VendorClaim,
                    url: parse::OSV_BATCH.to_string(),
                    subject: batch[n].clone(),
                    facts: Facts::Advisories {
                        ids: std::mem::take(&mut found[n]),
                    },
                    text: None,
                    http_status: response.status,
                    content_sha256: hash.clone(),
                    etag: None,
                    last_modified: None,
                    retrieved_at_ms: session.now_ms(),
                    expires_at_ms: session.expires_at_ms(&response),
                });
            }
            self.store.save_evidence(&complete)?;
            open = next;
        }
        Ok(())
    }

    /// Reads advisory records, up to the limit. Returns how many are left for the next check.
    fn advisories(
        &mut self,
        session: &mut Session<T>,
        items: &[(Item, Option<String>)],
    ) -> Result<usize> {
        let wanted = self.reader().wanted_advisories(items)?;
        let mut left = wanted.len();
        for ((url, subject), stored) in wanted.into_iter().take(MAX_ADVISORIES) {
            let r = ask(
                session,
                Source::Osv,
                &url,
                vec![(subject.clone(), stored)],
                self.stop,
            );
            left -= usize::from(r.0.is_ok());
            self.keep(Source::Osv, &url, vec![subject], r)?;
        }
        Ok(left)
    }

    /// Reads the release notes of the versions a migration plan is about and that have no fresh answer, page by page from the
    /// newest release on, until a page goes back beyond the oldest of them. What was found stays also when a later page fails.
    fn step_notes(
        &mut self,
        session: &mut Session<T>,
        disclosed: &Disclosure,
        items: &[(Item, Option<String>)],
    ) -> Result<()> {
        let asks = disclosed.asks.iter().filter(|a| !a.fresh);
        let listed: HashSet<&str> = asks.map(|a| a.package.as_str()).collect();
        let now = self.transport.now_ms();
        // Several lock files can have the package, each in a version of its own. With the date of the oldest one.
        let mut steps: BTreeMap<String, (BTreeSet<Subject>, i64)> = BTreeMap::new();
        for (i, _) in items.iter().filter(|(i, _)| i.step.is_some()) {
            // The registry can have named another repository than the one listed.
            let repository = self.reader().repository(i)?;
            let Some(repository) = repository.filter(|r| listed.contains(r.as_str())) else {
                continue;
            };
            for (v, published_ms) in &i.between {
                let Some((url, subject)) = i.notes_question(&repository, v) else {
                    continue;
                };
                let stored = self.store.evidence(&url, &subject)?;
                if self.opts.refresh || stored.is_none_or(|e| !e.is_fresh(now)) {
                    let step = steps.entry(repository.clone());
                    let step = step.or_insert((BTreeSet::new(), i64::MAX));
                    step.0.insert(subject);
                    step.1 = step.1.min(published_ms.unwrap_or(i64::MIN));
                }
            }
        }
        for (repository, (subjects, since)) in steps {
            let Some(url) = github::page_url(&repository, 1) else {
                continue;
            };
            let (mut releases, mut hashes, mut last) = (Vec::new(), Vec::new(), None);
            let (mut failed, mut asked, mut whole) = (None, false, false);
            for page in (1..=STEP_PAGES).filter_map(|n| github::page_url(&repository, n)) {
                let before = session.requests;
                let answer = if self.stop.load(SeqCst) {
                    Err(STOPPED.to_string())
                } else {
                    session.fetch(&page, None, None, None)
                };
                asked = session.requests > before;
                let read = answer.and_then(|r| match r.status {
                    200 => Ok((github::page(&r.body)?, r)),
                    _ => Ok(((Vec::new(), false), r)),
                });
                let ((found, more), r) = match read {
                    Ok(x) => x,
                    Err(why) => {
                        failed = Some(why);
                        break;
                    }
                };
                let oldest = found.iter().filter_map(github::Release::published_ms).min();
                releases.extend(found);
                hashes.push(r.body_sha256());
                last = Some(r);
                whole = !more;
                if !more || oldest.is_some_and(|ms| ms < since.saturating_sub(SAME_RELEASE_MS)) {
                    break;
                }
            }
            let (mut answers, mut open) = (Vec::new(), Vec::new());
            // What a version without notes means depends on how far the search went.
            let about: BTreeSet<Subject> = subjects
                .iter()
                .map(|s| Subject::new(&s.ecosystem, &s.package, ""))
                .filter(|_| failed.is_none())
                .collect();
            for subject in subjects.into_iter().chain(about) {
                let found = if subject.version.is_empty() {
                    let releases = releases.len();
                    Ok((
                        Facts::Searched {
                            releases,
                            all: whole,
                        },
                        None,
                    ))
                } else {
                    github::notes_of(&releases, &subject.package, &subject.version)
                };
                match (found, &last) {
                    // It can be on a page that was not read.
                    (Ok((Facts::NotFound, _)), _) if failed.is_some() => open.push(subject),
                    (Ok((facts, text)), Some(r)) => answers.push(Evidence {
                        id: 0,
                        source: Source::GitHub.id().to_string(),
                        kind: kind(Source::GitHub),
                        url: url.clone(),
                        subject,
                        facts,
                        text,
                        http_status: r.status,
                        // Of several pages the hash of their hashes.
                        content_sha256: match hashes.as_slice() {
                            [one] => one.clone(),
                            all => Response {
                                body: all.join("\n").into(),
                                ..Response::default()
                            }
                            .body_sha256(),
                        },
                        etag: None,
                        last_modified: None,
                        retrieved_at_ms: session.now_ms(),
                        expires_at_ms: session.expires_at_ms(r),
                    }),
                    (Err(why), _) => {
                        failed.get_or_insert(why);
                        open.push(subject);
                    }
                    (Ok(_), None) => open.push(subject),
                }
            }
            self.store.save_evidence(&answers)?;
            if let Some(why) = failed {
                self.keep(Source::GitHub, &url, open, (Err(why), asked))?;
            }
        }
        Ok(())
    }

    /// Reads the release notes of the newer versions from the repositories the plan lists.
    /// What does not fit in GitHub's share of requests is left for the next check.
    fn release_notes(
        &mut self,
        session: &mut Session<T>,
        disclosed: &Disclosure,
        items: &[(Item, Option<String>)],
    ) -> Result<()> {
        let asks = disclosed.asks.iter().filter(|a| !a.fresh);
        let listed: HashSet<&str> = asks.map(|a| a.package.as_str()).collect();
        let now = self.transport.now_ms();
        // Packages from one repository share its list of releases.
        let mut asks: BTreeMap<String, BTreeSet<Subject>> = BTreeMap::new();
        for (i, newer) in items.iter().filter(|(i, _)| i.step.is_none()) {
            let Some(newer) = newer else { continue };
            // The registry can have named another repository than the one listed.
            let repository = self.reader().repository(i)?;
            let Some(repository) = repository.filter(|r| listed.contains(r.as_str())) else {
                continue;
            };
            let Some((url, subject)) = i.notes_question(&repository, newer) else {
                continue;
            };
            let stored = self.store.evidence(&url, &subject)?;
            if self.opts.refresh || stored.is_none_or(|e| !e.is_fresh(now)) {
                asks.entry(url).or_default().insert(subject);
            }
        }
        let mut queue = Vec::new();
        for (url, about) in asks {
            let about: Vec<Subject> = about.into_iter().collect();
            let subjects = self.with_stored(&url, about.clone())?;
            queue.push((url, about, subjects));
        }
        // What was never answered first, then the oldest answers: with more repositories than
        // requests, every one gets its turn.
        queue.sort_by_key(|(_, _, subjects)| {
            let answered =
                |(_, e): &(Subject, Option<Evidence>)| e.as_ref().map(|e| e.retrieved_at_ms);
            subjects.iter().map(answered).min().flatten()
        });
        for (url, about, subjects) in queue {
            let r = ask(session, Source::GitHub, &url, subjects, self.stop);
            self.keep(Source::GitHub, &url, about, r)?;
        }
        Ok(())
    }

    fn notes_unread(&self, items: &[(Item, Option<String>)]) -> Result<usize> {
        let mut unread = BTreeSet::new();
        for (i, newer) in items.iter().filter(|_| self.opts.on(Source::GitHub)) {
            let newer = newer.as_deref();
            if newer.is_none() && i.between.is_empty() {
                continue;
            }
            let Some(repository) = self.reader().repository(i)? else {
                continue;
            };
            for (url, subject) in i.notes_questions(&repository, newer) {
                if self.store.evidence(&url, &subject)?.is_none() {
                    unread.insert(repository.clone());
                }
            }
        }
        Ok(unread.len())
    }
}

impl Item {
    /// Where its newer versions are looked up, leaving out sources that are turned off.
    fn questions(&self, opts: &CheckOptions) -> Vec<(Source, Question)> {
        let mut out = Vec::new();
        if let Some(s) = self.registry {
            let q = registry_question(s, &self.ecosystem, &self.package);
            out.extend(q.map(|q| (s, q)));
        }
        if let Some(p) = &self.product {
            out.extend(
                p.sources()
                    .filter_map(|s| Some((s, document_question(s, p.name)?))),
            );
        }
        out.retain(|(s, _)| opts.on(*s));
        out
    }

    /// From the distribution's package manager, not from a registry and not a runtime.
    fn is_distribution_package(&self) -> bool {
        self.registry.is_none() && self.product.is_none() && self.used.is_none()
    }

    fn is_action(&self) -> bool {
        let used = self.used.as_ref();
        used.is_some_and(|u| u.manager == Manager::GithubActions)
    }

    /// See [`workflows::stands_for`]. Of an action `version` is the reference.
    fn stands_for(&self, tags: &Releases) -> Answer<String> {
        let pinned = self.used.as_ref().is_some_and(|u| u.pinned_elsewhere);
        workflows::stands_for(tags, &self.version, pinned)
    }

    fn is_node(&self) -> bool {
        self.product.as_ref().is_some_and(|p| p.name == "nodejs")
    }

    /// Node.js maintains several lines at once, so its release is asked for by its tag. For a
    /// package the tag is not known, and the repository's newest releases are searched.
    fn notes_question(&self, repository: &str, newer: &str) -> Option<Question> {
        let tag = self.is_node().then(|| format!("v{newer}"));
        let url = github::releases_url(repository, tag.as_deref())?;
        Some((url, Subject::new(&self.ecosystem, &self.package, newer)))
    }

    /// [`Self::notes_question`] for the newer version, and for a migration plan for every version it is about.
    fn notes_questions(&self, repository: &str, newer: Option<&str>) -> Vec<Question> {
        let one = newer.filter(|_| self.step.is_none());
        let versions = one
            .into_iter()
            .chain(self.between.iter().map(|(v, _)| v.as_str()));
        versions
            .filter_map(|v| self.notes_question(repository, v))
            .collect()
    }

    /// The versions OSV is asked about: the installed one and the newer one, and for a migration plan those between. None of
    /// an action, whose advisories it lists by name.
    fn versions_for_advisories<'a>(&'a self, newer: Option<&'a str>) -> Vec<&'a str> {
        if self.is_action() {
            return vec![""];
        }
        let newer = self.newer_for_advisories(newer);
        let mut all: Vec<&str> = [Some(self.version.as_str()), newer]
            .into_iter()
            .flatten()
            .collect();
        let between = self.between.iter().map(|(v, _)| v.as_str());
        all.extend(between.filter(|v| Some(*v) != newer));
        all
    }

    /// The newer version in the terms advisories use, when that is known.
    fn newer_for_advisories<'a>(&'a self, newer: Option<&'a str>) -> Option<&'a str> {
        if self.is_distribution_package() {
            self.candidate_for_advisories.as_deref()
        } else {
            newer
        }
    }
}

impl UsedBy {
    /// See [`dependencies::newest_allowed`].
    fn newest_allowed(&self, r: &Releases, i: &Item) -> Answer<String> {
        dependencies::newest_allowed(r, self.manager, &i.version, &self.members)
    }

    /// See [`dependencies::latest_can_be_excluded`].
    fn latest_can_be_excluded(&self, r: &Releases, i: &Item) -> Option<&'static str> {
        dependencies::latest_can_be_excluded(r, self.manager, &i.version, &self.members)
    }
}

impl ItemReport {
    fn lacks(&mut self, about: Topic, why: String) {
        self.missing.push(Missing { about, why });
    }

    fn cite(&mut self, about: Topic, id: i64) {
        self.evidence.push(Cited { about, id });
    }

    fn read_product(&mut self, p: &Product, answers: LineAnswers, now_ms: i64) {
        let found = product_releases(p, &answers);
        let dropped_by_vendor = answers.iter().any(|(s, a)| {
            *s == Source::GoReleases && a.as_ref().is_ok_and(|(l, _)| p.line(l).is_none())
        });
        let vendor_dates = answers.iter().any(|(s, a)| {
            let dated =
                |l: &ReleaseLine| l.latest == found.newer && l.latest_published_ms.is_some();
            *s != Source::EndOfLife && a.as_ref().is_ok_and(|(l, _)| l.lines.iter().any(dated))
        });
        for (source, answer) in answers {
            let (lines, id) = match answer {
                Ok(x) => x,
                Err(why) => {
                    self.lacks(p.topic(source), why);
                    continue;
                }
            };
            self.cite(p.topic(source), id);
            if source != Source::EndOfLife {
                continue;
            }
            let Some(line) = p.line(&lines) else {
                let about = if found.line_listed || p.scheme.is_none() {
                    Topic::Support
                } else {
                    Topic::Versions
                };
                let why = format!(
                    "endoflife.date does not list {} {}",
                    self.package, self.installed
                );
                self.lacks(about, why);
                continue;
            };
            // Support lasts until the end of its last day.
            let over = line.ends_ms.is_some_and(|day| day + DAY_MS <= now_ms);
            self.support = Some(Support {
                line: line.name.clone(),
                what: lines.support.clone(),
                ended: over || line.ended == Some(true),
                ends_ms: line.ends_ms,
                dropped_by_vendor,
            });
        }
        if let Some(latest) = &found.unreadable {
            let why = format!(
                "versions {} and {latest} cannot be compared",
                self.installed
            );
            self.lacks(Topic::Comparison, why);
        }
        if p.scheme.is_none() && self.ecosystem == RUNTIME {
            self.lacks(
                Topic::Comparison,
                "its releases are listed under other version numbers than the installed one".into(),
            );
        }
        if let Some(newer) = &found.newer {
            if found.newer_published_ms.is_none() {
                let why = format!("no source gives a release date for {newer}");
                self.lacks(Topic::ReleaseDate, why);
            }
            // Within a line the version numbers promise no break, whatever they look like.
            let major = p.scheme.and_then(|s| is_major(s, &p.version, newer));
            self.major = Some(major.unwrap_or(false));
            self.community_date = found.newer_published_ms.is_some() && !vendor_dates;
        }
        self.newer = found.newer;
        self.newer_published_ms = found.newer_published_ms;
        self.newest_line = found.newest_line;
        self.security_release = found.security_release;
    }

    fn read_releases(&mut self, scheme: Scheme, source: Source, facts: &Facts) {
        let title = source.title();
        let Facts::Releases(r) = facts else {
            self.lacks(
                Topic::Versions,
                format!("{title} does not have this package"),
            );
            return;
        };
        let release = |v: &str| r.releases.iter().find(|x| x.version == v);
        let installed = release(&self.installed);
        self.installed_withdrawn = installed.and_then(|x| x.withdrawn.clone());
        self.installed_offered = installed.is_some_and(|x| x.withdrawn.is_none());
        if r.latest.is_none() {
            self.lacks(Topic::Versions, format!("{title} names no latest version"));
        }
        let Some(newer) = self.newer.clone() else {
            if let Some(latest) = &r.latest
                && compare(scheme, latest, &self.installed).is_none()
            {
                let why = format!(
                    "versions {} and {latest} cannot be compared",
                    self.installed
                );
                self.lacks(Topic::Comparison, why);
            }
            return;
        };
        self.major = is_major(scheme, &self.installed, &newer);
        self.prerelease = is_prerelease(scheme, &newer) == Some(true);
        let newest = release(&newer);
        self.newer_withdrawn = newest.and_then(|x| x.withdrawn.clone());
        self.newer_published_ms = newest.and_then(|x| x.published_ms);
        if self.newer_published_ms.is_none() {
            let why = format!("{title} gives no release date for {newer}");
            self.lacks(Topic::ReleaseDate, why);
        }
        if self.newer_withdrawn.is_some() {
            // Newest first.
            let between = |v: &str| {
                compare(scheme, v, &self.installed).is_some_and(|o| o.is_gt())
                    && compare(scheme, v, &newer).is_some_and(|o| o.is_lt())
            };
            let mut good = r.releases.iter().filter(|x| x.withdrawn.is_none());
            self.good_version = good
                .find(|x| between(&x.version))
                .map(|x| x.version.clone());
        }
    }

    /// What the archives of an apt candidate say about it.
    fn read_archive(&mut self, i: &Item, newer: &str) {
        let origin = i
            .origin
            .as_deref()
            .unwrap_or("an archive apt does not name");
        if !from_distribution(origin) {
            let why = format!(
                "the newer version is not the distribution's own ({origin}), so its advisories do not cover it"
            );
            self.lacks(Topic::Advisories, why);
            return;
        }
        self.archive = Some(origin.to_string());
        self.archive_as_of_ms = i.as_of_ms;
        self.security_release = from_security_archive(origin).then(|| newer.to_string());
        if i.candidate_for_advisories.is_none() {
            self.lacks(
                Topic::Advisories,
                "apt does not say which source version the newer package is built from, and advisories name that".into(),
            );
        }
    }
}

/// The advisories of `all` whose ids are not in `other`.
fn not_in(mut all: Vec<AdvisoryRef>, other: &[AdvisoryRef]) -> Vec<AdvisoryRef> {
    let other: HashSet<&str> = other.iter().map(|a| a.id.as_str()).collect();
    all.retain(|a| !other.contains(a.id.as_str()));
    all
}

/// The first line of [`disclosure_text`] when every answer is still fresh. A front end can say
/// how to ask again.
pub const ALL_FRESH: &str = "Nothing is sent: every stored answer is still fresh.\n";

/// Everything a check sends, and what it leaves out, in words: shown before anything is sent.
pub fn disclosure_text(plan: &Plan) -> String {
    let mut out = String::new();
    let contacted: Vec<_> = plan.disclosures.iter().filter(|d| d.contacted).collect();
    // GitHub can redirect steward's feed to the host it serves release files from.
    let redirects =
        |d: &Disclosure| Source::parse(d.source).map_or(&[][..], Source::redirect_hosts);
    let hosts: usize = contacted.iter().map(|d| 1 + redirects(d).len()).sum();
    for c in &plan.named.repositories {
        out.push_str(&repository_text(
            c,
            plan.named.step.as_ref(),
            plan.made_at_ms,
        ));
    }
    let names = contacted.iter().flat_map(|d| &d.asks).any(|a| !a.fresh);
    if names && plan.items.iter().any(|i| i.used.is_some()) {
        out.push_str(LOOKS_PUBLIC);
        let owner = |i: &Item| Some(i.used.as_ref()?.manager.owner(&i.package)?.len());
        let unknown = &plan.named.scopes_unknown;
        if !unknown.is_empty() && plan.items.iter().any(|i| owner(i).is_some()) {
            out.push_str(&format!(
                "steward does not know every npm scope and owner of Go modules that is private to {}: not \
                 read, not completely, by an earlier steward, or a registry stands in for npm's.\n",
                unknown.join(", ")
            ));
        }
    }
    match hosts {
        0 if plan.disclosures.is_empty() => out.push_str("Nothing to ask online.\n"),
        0 => out.push_str(ALL_FRESH),
        n => out.push_str(&format!(
            "An online check contacts {n} host{} over HTTPS and sends only this:\n",
            if n == 1 { "" } else { "s" }
        )),
    }
    for d in contacted {
        let title = if d.title == d.host {
            String::new()
        } else {
            format!(" ({})", d.title)
        };
        let host = [&[d.host][..], redirects(d)].concat().join(" and ");
        if d.source == Source::Steward.id() {
            out.push_str(&format!(
                "  {host}{title}:\n    steward's own latest version: one public file, sends no \
                 name; like every request, its User-Agent names steward's version\n"
            ));
            continue;
        }
        let actions = plan.items.iter().any(Item::is_action);
        out.push_str(&format!("  {host}{title}: {}\n", sent_to(d, actions)));
        if let Some(doc) = &d.document {
            let products: Vec<String> = doc.used_for.iter().map(|p| p.to_string()).collect();
            out.push_str(&wrapped(&products, ","));
        }
        let osv = d.source == "osv";
        let ask: Vec<_> = d.asks.iter().filter(|a| !a.fresh).collect();
        let mut ecosystems: Vec<&str> = ask.iter().map(|a| a.ecosystem.as_str()).collect();
        ecosystems.dedup();
        for e in ecosystems {
            let names: Vec<String> = ask
                .iter()
                .filter(|a| a.ecosystem == e)
                .map(|a| {
                    let versions = a.versions.join(" and ");
                    format!("{} {versions}", a.package).trim_end().to_string()
                })
                .collect();
            if osv && e == parse::ACTIONS {
                out.push_str(&format!(
                    "   {e}, only the name, and only when GitHub has a public repository of exactly that name:\n"
                ));
            } else if osv {
                out.push_str(&format!("   {e}:\n"));
            }
            out.push_str(&wrapped(&names, ","));
        }
    }
    let mut not_sent = |title: String, all: &[NotAsked]| {
        if all.is_empty() {
            return;
        }
        out.push_str(&title);
        for n in all {
            out.push_str(&format!("  {} {}\n", n.names.len(), n.reason));
            if !n.reason.starts_with("no online source") {
                out.push_str(&wrapped(&n.names, ","));
            }
        }
    };
    not_sent("Not sent:\n".into(), &plan.not_asked);
    for c in &plan.named.repositories {
        not_sent(format!("Not sent from {}:\n", c.entry.name), &c.not_sent);
    }
    out
}

/// Above every list with a repository's packages in it.
const LOOKS_PUBLIC: &str = "\
Read the names below before they are sent. A lock file can make a private package look public: one on
npmjs.com, one from a registry that stands in for npm's or crates.io, or one of a professional folder
whose path leads through a link. Names in `check.exclude` in the settings stay here.
";

/// What a check would do with one repository, or with one package of it.
fn repository_text(c: &Chosen, step: Option<&Step>, now_ms: i64) -> String {
    let e = &c.entry;
    let title = format!("Repository {} ({} {})", e.name, e.environment, e.path);
    if let Some(why) = &c.refused {
        return format!("{title}: nothing of it is sent, {why}.\n");
    }
    let (direct, others) = c.counts();
    if let Some(step) = step {
        let needing: BTreeSet<&str> = c.needing.iter().map(|l| l.name.as_str()).collect();
        let crates = match needing.len() {
            0 => String::new(),
            n => format!(
                ", and at the crates.io index about {n} package{} that need{} it",
                if n == 1 { "" } else { "s" },
                if n == 1 { "s" } else { "" }
            ),
        };
        let mut out = format!(
            "{title}, from {}:\n  only {}: at its registry, at OSV.dev and, when a repository is named below, for its release \
             notes{crates}. Nothing else of the repository.\n",
            c.reading_text(now_ms),
            step.package
        );
        if let Some(old) = c.old_text(now_ms) {
            out.push_str(&format!("  {old}\n"));
        }
        return out;
    }
    let mut out = format!(
        "{title}, from {}:\n  {direct} packages its projects ask for themselves, at their registry and \
         OSV.dev; {others} others, only at OSV.dev.\n",
        c.reading_text(now_ms)
    );
    if let Some(old) = c.old_text(now_ms) {
        out.push_str(&format!("  {old}\n"));
    }
    out
}

/// What one host is sent, in a few words. `actions`: some of it is about GitHub Actions.
fn sent_to(d: &Disclosure, actions: bool) -> String {
    if d.document.is_some() {
        return "one public list, the same for everybody, so no name is sent; read for".into();
    }
    let n = d.asks.iter().filter(|a| !a.fresh).count();
    let s = if n == 1 { "" } else { "s" };
    let mut out = match d.source {
        "osv" if n == 0 => "ids of advisories to read".to_string(),
        "osv" if d.asks.iter().all(|a| a.ecosystem == parse::ACTIONS) => {
            format!("{n} package name{s}, and ids of advisories to read")
        }
        "osv" => format!(
            "{n} package name{s} with versions, newer versions the\n    registries report, and ids of advisories to read"
        ),
        "github" => {
            let y = if n == 1 { "y" } else { "ies" };
            let tags = if actions {
                "the tags of actions and "
            } else {
                ""
            };
            format!("{n} repositor{y}, for {tags}the release notes of newer versions")
        }
        _ => format!("{n} package name{s}"),
    };
    let source = Source::parse(d.source);
    if let Some(max) = source.map(Source::max_requests).filter(|m| *m < u32::MAX) {
        out.push_str(&format!(" (at most {max} requests)"));
    }
    let interval = source.map_or(0, |s| s.interval().as_secs());
    let seconds = n as u64 * interval;
    if interval > 1 && n > 1 || seconds >= 60 && !matches!(d.source, "osv" | "github") {
        let pace = match interval {
            1 => "one a second".to_string(),
            i => format!("one every {i} seconds"),
        };
        out.push_str(&format!(", {pace}: up to {} min", seconds.div_ceil(60)));
    }
    let fresh = d.asks.len() - n;
    if fresh > 0 {
        out.push_str(&format!("; {fresh} answered recently, not asked again"));
    }
    out
}

/// `items` joined with `sep`, wrapped at about 100 columns and indented.
pub fn wrapped(items: &[String], sep: &str) -> String {
    let mut out = String::new();
    let mut width = 0;
    for (n, i) in items.iter().enumerate() {
        let last = n + 1 == items.len();
        let word = format!("{i}{}", if last { "" } else { sep });
        if width > 0 && width + word.len() > 96 {
            out.push('\n');
            width = 0;
        }
        out.push_str(if width == 0 { "    " } else { " " });
        out.push_str(&word);
        width += word.len() + 1;
    }
    out.push('\n');
    out
}

/// `ends 2028-04-30 (Security Support)`.
pub fn support_text(s: &Support) -> String {
    let mut out = match (s.ended, s.ends_ms) {
        (true, Some(ms)) => format!("ended {}", format_day(ms)),
        (true, None) => "ended".to_string(),
        (false, Some(ms)) => format!("ends {}", format_day(ms)),
        (false, None) => "supported, no end date known".to_string(),
    };
    // Labels that name no particular kind of support say nothing more.
    const PLAIN: [&str; 4] = [
        "Supported",
        "Support Status",
        "Service Status",
        "End of Life",
    ];
    if let Some(what) = s.what.as_deref().filter(|w| !PLAIN.contains(w)) {
        out.push_str(&format!(" ({what})"));
    }
    out
}
