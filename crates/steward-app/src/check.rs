//! The online check (ADR-019, ADR-022): what it would ask, the asking, and what came back for
//! each installed component. It runs only when the user starts it. [`plan`] contacts nothing
//! and lists every package name, installed version and repository [`run`] may send; the only
//! other things `run` sends are versions and advisory ids the sources themselves returned.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::mpsc;

use anyhow::{Result, bail};
use serde::Serialize;
use steward_core::evidence::{AdvisoryRef, Evidence, EvidenceKind, Facts, Lines, Subject};
use steward_core::text::parse_utc;
use steward_core::version::{Scheme, compare};
use steward_core::{CapabilityStatus, Component, OsInfo, ScanReport, ecosystem};
use steward_discovery::langpkg::pep503;
use steward_discovery::unix::{APT_CANDIDATES, APT_ORIGINS};
use steward_discovery::windows::CHOCO_ORIGINS;
use steward_online::fetch::Session;
use steward_online::parse::{self, OsvQuery};
use steward_online::{Source, Transport, github, lines};
use steward_store::Store;

use crate::latest;
use crate::products::{self, Product};
use crate::settings::Settings;

/// Queries per OSV batch. OSV accepts 1,000; smaller batches stay well inside the request
/// timeout (a batch with Ubuntu's kernel in it took 4 s).
const OSV_BATCH: usize = 100;
/// Pages followed per OSV query. Ubuntu's kernel has thousands of advisories, 1,000 a page.
const OSV_PAGES: usize = 30;
/// Advisory records read per check, at one per second. The next check reads the rest.
const MAX_ADVISORIES: usize = 40;
/// Answers nobody asked for again this long after they expired are deleted.
const KEEP_EXPIRED_MS: i64 = 90 * DAY_MS;
const DAY_MS: i64 = 24 * 3600 * 1000;
/// A package and its release notes are published at most this far apart. Minutes are usual;
/// Node.js dates a release two days before it publishes the notes.
const SAME_RELEASE_MS: i64 = 3 * DAY_MS;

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
    fn excludes(&self, name: &str) -> bool {
        let name = pep503(name);
        self.exclude
            .iter()
            .any(|p| match p.trim().strip_suffix('*') {
                Some(prefix) => name.starts_with(&pep503(prefix)),
                None => name == pep503(p.trim()),
            })
    }

    fn on(&self, source: Source) -> bool {
        !self.disabled.contains(&source)
    }
}

/// An installed component, or the operating system, that the check asks about.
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
    /// `candidate` in the terms advisories use, when that is known.
    candidate_for_advisories: Option<String>,
    /// Set for runtimes and the operating system: their newer versions and support dates come
    /// from whole documents.
    product: Option<Product>,
    /// OSV's (ecosystem, package) names for it. Empty when OSV does not cover it; two for an
    /// installed Go, whose standard library and tools are separate packages there.
    osv: Vec<(String, String)>,
    /// What the scan could not tell.
    missing: Option<String>,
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
    /// Why the source advises against the newer or the installed version, if it does. An
    /// installed pre-release, or one older than the releases steward keeps, is not looked up.
    pub newer_withdrawn: Option<String>,
    pub installed_withdrawn: Option<String>,
    /// Advisories that cover the installed version. `None`: not known.
    pub advisories: Option<Vec<String>>,
    /// Those of them that do not cover the newer version. `None`: not known.
    pub fixed_by_newer: Option<Vec<String>>,
    /// Runtimes: the newest release of a later release line than the installed one.
    pub newest_line: Option<String>,
    /// Runtimes: a newer release of the installed line that its vendor marks as a security
    /// release.
    pub security_release: Option<String>,
    pub support: Option<Support>,
    /// Release notes of `newer`, or why there are none. They inform; nothing is missing
    /// without them.
    pub notes: Option<Notes>,
    pub notes_missing: Option<String>,
    /// Why there is not enough information, if there is not.
    pub missing: Vec<String>,
    /// Rows of the evidence table this came from.
    pub evidence: Vec<i64>,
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
    pub usage: Vec<Usage>,
    /// Advisory records left for the next check.
    pub advisories_unread: usize,
    /// Repositories with release notes left for the next check: named by a registry only
    /// during this one, or beyond GitHub's share of requests.
    pub notes_unread: usize,
    pub duration_ms: u64,
}

/// One question: the address and the subject, as in the evidence table.
type Question = (String, Subject);
/// An answer, or why there is none.
type Answer<T> = std::result::Result<T, String>;
/// Questions that could not be answered in this run.
type Failures = HashMap<Question, String>;

/// Reads the latest scan of each environment and works out what a check would ask.
pub fn plan(store: &Store, selectors: &[String], opts: &CheckOptions, now_ms: i64) -> Result<Plan> {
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

    // What the stored answers already say about newer versions. A registry asked again may
    // name another one, which the disclosure says in words.
    let none = Failures::new();
    let items = with_newer(store, &none, opts, items)?;

    let fresh = |(url, subject): &Question| -> Result<bool> {
        let stored = store.evidence(url, subject)?;
        Ok(!opts.refresh && stored.is_some_and(|e| e.is_fresh(now_ms)))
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
                let key = (i.ecosystem.clone(), i.package.clone());
                let asks = asks.entry(source).or_default();
                asks.insert(key, (BTreeSet::new(), is_fresh));
            }
        }
        for name in i.osv.iter().filter(|_| opts.on(Source::Osv)) {
            let asks = asks.entry(Source::Osv).or_default();
            let a = asks.entry(name.clone()).or_insert((BTreeSet::new(), true));
            let newer = i.newer_for_advisories(newer.as_deref());
            for v in [Some(i.version.as_str()), newer].into_iter().flatten() {
                a.0.insert(v.to_string());
                a.1 &= settled && fresh(&osv_question(&name.0, &name.1, v))?;
            }
        }
        if !opts.on(Source::GitHub) || (settled && newer.is_none()) {
            continue;
        }
        // Only a repository known by now can be listed, so only such a one will be asked.
        let Some(repository) = i.repository(store, &none)? else {
            continue;
        };
        let notes = newer
            .as_deref()
            .filter(|_| settled)
            .and_then(|v| i.notes_question(&repository, v));
        let is_fresh = match notes {
            Some(q) => fresh(&q)?,
            None => false,
        };
        let asks = asks.entry(Source::GitHub).or_default();
        let a = asks
            .entry((Source::GitHub.id().to_string(), repository))
            .or_insert((BTreeSet::new(), true));
        a.1 &= is_fresh;
    }
    // The last check can have left advisory records to read.
    let unread = !wanted_advisories(store, &none, &items)?.is_empty();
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
    Ok(Plan {
        environments,
        disclosures,
        not_asked: not_asked
            .into_iter()
            .map(|(reason, names)| NotAsked { reason, names })
            .collect(),
        items: items.into_iter().map(|(i, _)| i).collect(),
    })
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
    let candidate = c.candidate.as_ref().map(|x| x.version.clone());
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
        // packages where the two already differ: there the source version is not known.
        candidate_for_advisories: candidate.clone().filter(|_| c.package_version.is_none()),
        candidate,
        product: None,
        osv: osv
            .into_iter()
            .map(|eco| (eco, package.to_string()))
            .collect(),
        missing: (!candidates_known)
            .then(|| "the scan could not read which updates are available".to_string()),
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
        candidate_for_advisories: None,
        product: Some(product),
        osv: Vec::new(),
        missing: None,
    }
}

fn registry_question(source: Source, ecosystem: &str, package: &str) -> Option<Question> {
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

fn osv_question(ecosystem: &str, package: &str, version: &str) -> Question {
    (
        parse::OSV_BATCH.to_string(),
        Subject::new(ecosystem, package, version),
    )
}

/// The stored answer to a question, or why asking for it failed. An expired answer its source
/// did not confirm does not count once asking failed.
fn answer(store: &Store, failures: &Failures, q: &Question) -> Result<Answer<Evidence>> {
    if let Some(why) = failures.get(q) {
        return Ok(Err(why.clone()));
    }
    Ok(store
        .evidence(&q.0, &q.1)?
        .ok_or_else(|| "not asked".to_string()))
}

/// What each source says about a product's release lines, the vendor's list first, with the
/// row id.
type LineAnswers = Vec<(Source, Answer<(Lines, i64)>)>;

fn product_lines(
    store: &Store,
    failures: &Failures,
    opts: &CheckOptions,
    i: &Item,
) -> Result<LineAnswers> {
    let mut out = Vec::new();
    for (source, q) in i.questions(opts) {
        let found = answer(store, failures, &q)?.and_then(|e| match e.facts {
            Facts::Lines(l) => Ok((l, e.id)),
            _ => Err(format!("{} does not list {}", source.title(), i.package)),
        });
        out.push((source, found));
    }
    Ok(out)
}

#[derive(Debug, Default)]
struct ProductReleases {
    newer: Option<String>,
    newer_published_ms: Option<i64>,
    newest_line: Option<String>,
    security_release: Option<String>,
    /// The newest release of the line, when it cannot be compared with the installed version.
    unreadable: Option<String>,
}

/// The vendor's own list decides where it has the installed line; endoflife.date fills in the
/// rest: lines the vendor no longer lists, and dates.
fn product_releases(p: &Product, answers: &LineAnswers) -> ProductReleases {
    let mut out = ProductReleases::default();
    if p.scheme.is_none() {
        return out;
    }
    let newer = |v: &str| p.compare(v, &p.version).is_some_and(|o| o.is_gt());
    let lists: Vec<&Lines> = answers
        .iter()
        .filter_map(|(_, a)| Some(&a.as_ref().ok()?.0))
        .collect();
    let own: Vec<_> = lists.iter().filter_map(|l| p.line(l)).collect();
    let latest = own.iter().find_map(|l| l.latest.as_ref());
    out.unreadable = latest
        .filter(|v| p.compare(v, &p.version).is_none())
        .cloned();
    if let Some(latest) = latest
        && newer(latest)
    {
        out.newer_published_ms = own
            .iter()
            .filter(|l| l.latest.as_ref() == Some(latest))
            .find_map(|l| l.latest_published_ms);
        out.newer = Some(latest.clone());
    }
    let security = own.iter().find_map(|l| l.security.clone());
    out.security_release = security.filter(|v| newer(v));
    let newest = lists.iter().find_map(|l| {
        let released = l.lines.iter().filter_map(|x| Some((x, x.latest.as_ref()?)));
        released.max_by(|(_, a), (_, b)| p.compare(a, b).unwrap_or(std::cmp::Ordering::Equal))
    });
    out.newest_line = newest
        .filter(|(line, v)| newer(v) && own.iter().all(|o| o.name != line.name))
        .map(|(_, v)| v.clone());
    out
}

/// Pairs each item with the version to compare its installed one with, when that is newer.
fn with_newer(
    store: &Store,
    failures: &Failures,
    opts: &CheckOptions,
    items: Vec<Item>,
) -> Result<Vec<(Item, Option<String>)>> {
    let newer = |i: &Item| -> Result<Option<String>> {
        if let Some(p) = &i.product {
            let answers = product_lines(store, failures, opts, i)?;
            return Ok(product_releases(p, &answers).newer);
        }
        let Some(source) = i.registry else {
            return Ok(i.candidate.clone());
        };
        let question = registry_question(source, &i.ecosystem, &i.package);
        let Some(q) = question.filter(|_| opts.on(source)) else {
            return Ok(None);
        };
        let Ok(Evidence {
            facts: Facts::Releases(r),
            ..
        }) = answer(store, failures, &q)?
        else {
            return Ok(None);
        };
        Ok(r.latest
            .filter(|l| compare(i.scheme, l, &i.version).is_some_and(|o| o.is_gt())))
    };
    items
        .into_iter()
        .map(|i| {
            let n = newer(&i)?;
            Ok((i, n))
        })
        .collect()
}

/// The advisories OSV lists for a version, with their evidence id.
fn listed(
    store: &Store,
    failures: &Failures,
    (ecosystem, package, version): (&str, &str, &str),
) -> Result<Answer<(Vec<AdvisoryRef>, i64)>> {
    let found = answer(store, failures, &osv_question(ecosystem, package, version))?;
    Ok(found.and_then(|e| match e.facts {
        Facts::Advisories { ids } => Ok((ids, e.id)),
        _ => Err("unexpected stored answer".into()),
    }))
}

/// Advisory records worth explaining that are not stored yet, or changed since: for language
/// packages every advisory that covers the installed version, for distribution packages (which
/// list hundreds of open ones) and for Go itself those the update fixes. OSV's `modified` time says whether a
/// stored record is current.
fn wanted_advisories(
    store: &Store,
    failures: &Failures,
    items: &[(Item, Option<String>)],
) -> Result<Vec<(Question, Option<Evidence>)>> {
    let (mut first, mut later) = (Vec::new(), Vec::new());
    let names = items
        .iter()
        .flat_map(|(i, newer)| i.osv.iter().map(move |name| (i, newer, name)));
    for (i, newer, (eco, package)) in names {
        let Ok((covering, _)) = listed(store, failures, (eco, package, &i.version))? else {
            continue;
        };
        if i.registry.is_some() {
            first.extend(covering);
        } else if let Some(v) = i.newer_for_advisories(newer.as_deref())
            && let Ok((left, _)) = listed(store, failures, (eco, package, v))?
        {
            later.extend(not_in(covering, &left));
        }
    }
    let mut seen = HashSet::new();
    let mut wanted = Vec::new();
    for a in first.into_iter().chain(later) {
        let Some(url) = parse::advisory_url(&a.id) else {
            continue;
        };
        if !seen.insert(a.id) {
            continue;
        }
        let q = (url, Subject::default());
        let stored = store.evidence(&q.0, &q.1)?;
        // The list gives microseconds, the record nanoseconds.
        let listed = parse_utc(&a.modified);
        let current = stored.as_ref().is_some_and(|e| match &e.facts {
            Facts::Advisory(x) => listed.is_some() && parse_utc(&x.modified) == listed,
            _ => false,
        });
        if !current {
            wanted.push((q, stored));
        }
    }
    Ok(wanted)
}

struct Run<'a, T> {
    store: &'a mut Store,
    transport: &'a T,
    opts: &'a CheckOptions,
    failures: Failures,
    usage: Vec<Usage>,
}

/// Asks what `plan` lists and stores every answer as it arrives, so an interrupted check
/// keeps what it already has.
pub fn run<T: Transport>(
    store: &mut Store,
    plan: &Plan,
    opts: &CheckOptions,
    transport: &T,
) -> Result<CheckReport> {
    let started = transport.now_ms();
    let mut run = Run {
        store,
        transport,
        opts,
        failures: HashMap::new(),
        usage: Vec::new(),
    };
    run.registries_and_documents(plan)?;

    // The newer version decides what OSV is asked besides the installed one.
    let items = with_newer(run.store, &run.failures, opts, plan.items.clone())?;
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
    let github = plan
        .disclosures
        .iter()
        .find(|d| d.source == Source::GitHub.id() && d.contacted);
    if let Some(github) = github {
        let last = run.store.last_answer_ms(Source::GitHub.id())?;
        let mut session = Session::new(transport, Source::GitHub).after(last);
        run.release_notes(&mut session, github, &items)?;
        run.usage.push(usage(Source::GitHub, &session));
    }
    let notes_unread = run.notes_unread(&items)?;
    let now = transport.now_ms();
    let mut reports: Vec<ItemReport> = items
        .iter()
        .map(|(i, newer)| run.report(i, newer.as_deref(), now))
        .collect::<Result<_>>()?;
    let distributions = items.iter().map(|(i, _)| {
        let from_distribution = i.registry.is_none() && i.product.is_none();
        let (ecosystem, _) = i.osv.first().filter(|_| from_distribution)?;
        Some(ecosystem.as_str())
    });
    mark_uncovered_releases(&mut reports, distributions.collect());

    run.store
        .delete_evidence_expired_before(now - KEEP_EXPIRED_MS)?;
    let mut usage = run.usage;
    usage.retain(|u| u.requests > 0);
    Ok(CheckReport {
        items: reports,
        usage,
        advisories_unread: unread,
        notes_unread,
        duration_ms: u64::try_from(now - started).unwrap_or(0),
    })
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
            (r.advisories, r.fixed_by_newer) = (None, None);
            r.missing.push(format!(
                "OSV.dev lists nothing for any package of {d}, so it may not cover this release"
            ));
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
        Source::GitHub => github::notes(body, &s.package, &s.version),
        _ => Ok((parse::releases(source, &s.package, body)?, None)),
    };
    subjects.iter().map(one).collect()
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
    let (etag, modified) = first.filter(|_| same).unwrap_or_default();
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
    fn keep(&mut self, url: &str, about: Vec<Subject>, r: Answer<Vec<Evidence>>) -> Result<()> {
        let why = match r {
            Ok(answers) => return Ok(self.store.save_evidence(&answers)?),
            Err(why) => why,
        };
        let now = self.transport.now_ms();
        for s in about {
            // A document is asked again for one product while its answers about others still hold.
            let stored = self.store.evidence(url, &s)?;
            if self.opts.refresh || stored.is_none_or(|e| !e.is_fresh(now)) {
                self.failures.insert((url.to_string(), s), why.clone());
            }
        }
        Ok(())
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
            let Some(source) = Source::parse(d.source) else {
                continue;
            };
            let mut questions: Vec<(String, Vec<Subject>)> = Vec::new();
            if let Some(doc) = d.document.as_ref().filter(|doc| !doc.fresh) {
                let question = |p: &&str| document_question(source, p);
                let about = doc.used_for.iter().filter_map(question).map(|q| q.1);
                questions.push((doc.url.to_string(), about.collect()));
            }
            // OSV and GitHub have no registry address: they are asked later.
            for a in d.asks.iter().filter(|a| !a.fresh) {
                let q = registry_question(source, &a.ecosystem, &a.package);
                questions.extend(q.map(|(url, subject)| (url, vec![subject])));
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
        let transport = self.transport;
        let (tx, rx) = mpsc::channel();
        std::thread::scope(|scope| {
            let mut threads = Vec::new();
            for (source, last, questions) in paced {
                let tx = tx.clone();
                threads.push(scope.spawn(move || {
                    let mut session = Session::new(transport, source).after(last);
                    for (url, subjects) in questions {
                        let about = subjects.iter().map(|(s, _)| s.clone()).collect();
                        let r = get(&mut session, source, &url, subjects);
                        // The receiver is gone when storing an answer failed.
                        if tx.send((url, about, r)).is_err() {
                            break;
                        }
                    }
                    usage(source, &session)
                }));
            }
            drop(tx);
            for (url, about, r) in rx {
                self.keep(&url, about, r)?;
            }
            self.usage
                .extend(threads.into_iter().filter_map(|t| t.join().ok()));
            Ok(())
        })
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
            let newer = i.newer_for_advisories(newer.as_deref());
            for (eco, package) in &i.osv {
                if !listed.contains(&(eco.as_str(), package.as_str())) {
                    continue;
                }
                for v in [Some(i.version.as_str()), newer].into_iter().flatten() {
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
            let answer = if page == OSV_PAGES {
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
            page += 1;
            let (results, response) = match answer {
                Ok(x) => x,
                Err(why) => {
                    for (n, _) in open {
                        let q = (parse::OSV_BATCH.to_string(), batch[n].clone());
                        self.failures.insert(q, why.clone());
                    }
                    return Ok(());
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
        let wanted = wanted_advisories(self.store, &self.failures, items)?;
        let mut left = wanted.len();
        for ((url, subject), stored) in wanted.into_iter().take(MAX_ADVISORIES) {
            let r = get(session, Source::Osv, &url, vec![(subject.clone(), stored)]);
            left -= usize::from(r.is_ok());
            self.keep(&url, vec![subject], r)?;
        }
        Ok(left)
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
        for (i, newer) in items {
            let Some(newer) = newer else { continue };
            // The registry can have named another repository than the one listed.
            let Some(repository) = i
                .repository(self.store, &self.failures)?
                .filter(|r| listed.contains(r.as_str()))
            else {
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
            let r = get(session, Source::GitHub, &url, subjects);
            self.keep(&url, about, r)?;
        }
        Ok(())
    }

    fn notes_unread(&self, items: &[(Item, Option<String>)]) -> Result<usize> {
        let mut unread = BTreeSet::new();
        for (i, newer) in items {
            let Some(newer) = newer.as_deref().filter(|_| self.opts.on(Source::GitHub)) else {
                continue;
            };
            let Some(repository) = i.repository(self.store, &self.failures)? else {
                continue;
            };
            if let Some((url, subject)) = i.notes_question(&repository, newer)
                && self.store.evidence(&url, &subject)?.is_none()
            {
                unread.insert(repository);
            }
        }
        Ok(unread.len())
    }

    fn report(&self, i: &Item, newer: Option<&str>, now_ms: i64) -> Result<ItemReport> {
        let off = |s: Source| format!("{} is turned off in the settings", s.title());
        let mut out = ItemReport {
            environment: i.environment.clone(),
            key: i.key.clone(),
            name: i.name.clone(),
            ecosystem: i.ecosystem.clone(),
            package: i.package.clone(),
            installed: i.version.clone(),
            newer: newer.map(str::to_string),
            newer_published_ms: None,
            newer_withdrawn: None,
            installed_withdrawn: None,
            advisories: None,
            fixed_by_newer: None,
            newest_line: None,
            security_release: None,
            support: None,
            notes: None,
            notes_missing: None,
            missing: i.missing.iter().cloned().collect(),
            evidence: Vec::new(),
        };
        if let Some(source) = i.registry {
            let question = registry_question(source, &i.ecosystem, &i.package);
            match question.filter(|_| self.opts.on(source)) {
                None => out.missing.push(off(source)),
                Some(q) => match answer(self.store, &self.failures, &q)? {
                    Err(why) => out.missing.push(why),
                    Ok(e) => {
                        out.evidence.push(e.id);
                        out.read_releases(i.scheme, source, &e.facts);
                    }
                },
            }
        }
        if let Some(p) = &i.product {
            let turned_off = p.sources().filter(|s| !self.opts.on(*s));
            out.missing.extend(turned_off.map(off));
            let answers = product_lines(self.store, &self.failures, self.opts, i)?;
            out.read_product(p, answers, now_ms);
        }
        if let Some(v) = newer {
            match self.notes(i, v, out.newer_published_ms)? {
                Ok(n) => {
                    out.evidence.push(n.evidence);
                    out.notes = Some(n);
                }
                Err(why) => out.notes_missing = Some(why),
            }
        }
        if i.osv.is_empty() {
            // The advisories of an operating system are those of its packages, and Node.js
            // marks its security releases itself.
            if i.ecosystem != OPERATING_SYSTEM && !i.is_node() {
                out.missing
                    .push("no source steward asks lists security advisories for it".into());
            }
            return Ok(out);
        }
        if !self.opts.on(Source::Osv) {
            out.missing.push(off(Source::Osv));
            return Ok(out);
        }
        self.read_advisories(i, i.newer_for_advisories(newer), &mut out)?;
        Ok(out)
    }

    fn read_advisories(&self, i: &Item, newer: Option<&str>, out: &mut ItemReport) -> Result<()> {
        // With one of several lists missing, the others would read as the whole answer.
        let (mut covering, mut fixed) = (Some(Vec::new()), newer.map(|_| Vec::new()));
        let mut missing = BTreeSet::new();
        for (eco, package) in &i.osv {
            let listed = |v: &str| listed(self.store, &self.failures, (eco, package, v));
            let ids =
                |all: &[AdvisoryRef]| -> Vec<String> { all.iter().map(|a| a.id.clone()).collect() };
            let (all, id) = match listed(&i.version)? {
                Ok(x) => x,
                Err(why) => {
                    missing.insert(why);
                    (covering, fixed) = (None, None);
                    continue;
                }
            };
            out.evidence.push(id);
            if let Some(c) = &mut covering {
                c.extend(ids(&all));
            }
            let Some(v) = newer else { continue };
            match listed(v)? {
                Ok((left, id)) => {
                    out.evidence.push(id);
                    if let Some(f) = &mut fixed {
                        f.extend(ids(&not_in(all, &left)));
                    }
                }
                Err(why) => {
                    missing.insert(why);
                    fixed = None;
                }
            }
        }
        (out.advisories, out.fixed_by_newer) = (covering, fixed);
        out.missing.extend(missing);
        Ok(())
    }

    /// The stored release notes of a newer version, or why there are none.
    fn notes(&self, i: &Item, newer: &str, published_ms: Option<i64>) -> Result<Answer<Notes>> {
        if !self.opts.on(Source::GitHub) {
            return Ok(Err("GitHub releases are turned off in the settings".into()));
        }
        let repository = i.repository(self.store, &self.failures)?;
        let Some((repository, q)) =
            repository.and_then(|r| i.notes_question(&r, newer).map(|q| (r, q)))
        else {
            return Ok(Err("no GitHub repository is known for it".into()));
        };
        if let Some(why) = self.failures.get(&q) {
            return Ok(Err(why.clone()));
        }
        Ok(match self.store.evidence(&q.0, &q.1)? {
            None => Err(format!(
                "github.com/{repository} was not known when the list was made; the next check can ask"
            )),
            Some(e) => match e.facts {
                // Several packages of one repository can reach the same version, months apart.
                Facts::ReleaseNotes(n)
                    if !published_ms
                        .zip(n.published_ms)
                        .is_some_and(|(a, b)| (a - b).abs() <= SAME_RELEASE_MS) =>
                {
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

    fn is_node(&self) -> bool {
        self.product.as_ref().is_some_and(|p| p.name == "nodejs")
    }

    /// The GitHub repository it is published from. Only its registry's metadata or a Go
    /// module's path can say so; Node.js is the one steward knows.
    fn repository(&self, store: &Store, failures: &Failures) -> Result<Option<String>> {
        if self.is_node() {
            return Ok(Some("nodejs/node".to_string()));
        }
        if self.registry == Some(Source::GoProxy) {
            return Ok(github::repository_of_module(&self.package));
        }
        let question = self
            .registry
            .and_then(|s| registry_question(s, &self.ecosystem, &self.package));
        let Some(q) = question else {
            return Ok(None);
        };
        Ok(match answer(store, failures, &q)?.map(|e| e.facts) {
            Ok(Facts::Releases(r)) => r.repository,
            _ => None,
        })
    }

    /// Node.js maintains several lines at once, so its release is asked for by its tag. For a
    /// package the tag is not known, and the repository's newest releases are searched.
    fn notes_question(&self, repository: &str, newer: &str) -> Option<Question> {
        let tag = self.is_node().then(|| format!("v{newer}"));
        let url = github::releases_url(repository, tag.as_deref())?;
        Some((url, Subject::new(&self.ecosystem, &self.package, newer)))
    }

    /// The newer version in the terms advisories use, when that is known.
    fn newer_for_advisories<'a>(&'a self, newer: Option<&'a str>) -> Option<&'a str> {
        if self.registry.is_some() || self.product.is_some() {
            newer
        } else {
            self.candidate_for_advisories.as_deref()
        }
    }
}

impl ItemReport {
    fn read_product(&mut self, p: &Product, answers: LineAnswers, now_ms: i64) {
        let found = product_releases(p, &answers);
        for (source, answer) in answers {
            let (lines, id) = match answer {
                Ok(x) => x,
                Err(why) => {
                    self.missing.push(why);
                    continue;
                }
            };
            self.evidence.push(id);
            if source != Source::EndOfLife {
                continue;
            }
            let Some(line) = p.line(&lines) else {
                self.missing.push(format!(
                    "endoflife.date does not list {} {}",
                    self.package, self.installed
                ));
                continue;
            };
            // Support lasts until the end of its last day.
            let over = line.ends_ms.is_some_and(|day| day + DAY_MS <= now_ms);
            self.support = Some(Support {
                line: line.name.clone(),
                what: lines.support.clone(),
                ended: over || line.ended == Some(true),
                ends_ms: line.ends_ms,
            });
        }
        if let Some(latest) = &found.unreadable {
            self.missing.push(format!(
                "versions {} and {latest} cannot be compared",
                self.installed
            ));
        }
        if p.scheme.is_none() && self.ecosystem == RUNTIME {
            self.missing.push(
                "its releases are listed under other version numbers than the installed one".into(),
            );
        }
        if let Some(newer) = &found.newer
            && found.newer_published_ms.is_none()
        {
            self.missing
                .push(format!("no source gives a release date for {newer}"));
        }
        self.newer_published_ms = found.newer_published_ms;
        self.newest_line = found.newest_line;
        self.security_release = found.security_release;
    }

    fn read_releases(&mut self, scheme: Scheme, source: Source, facts: &Facts) {
        let title = source.title();
        let Facts::Releases(r) = facts else {
            self.missing
                .push(format!("{title} does not have this package"));
            return;
        };
        let release = |v: &str| r.releases.iter().find(|x| x.version == v);
        self.installed_withdrawn = release(&self.installed).and_then(|x| x.withdrawn.clone());
        let Some(latest) = &r.latest else {
            self.missing
                .push(format!("{title} names no latest version"));
            return;
        };
        if let Some(newer) = &self.newer {
            let newest = release(newer);
            self.newer_withdrawn = newest.and_then(|x| x.withdrawn.clone());
            self.newer_published_ms = newest.and_then(|x| x.published_ms);
            if self.newer_published_ms.is_none() {
                self.missing
                    .push(format!("{title} gives no release date for {newer}"));
            }
        } else if compare(scheme, latest, &self.installed).is_none() {
            self.missing.push(format!(
                "versions {} and {latest} cannot be compared",
                self.installed
            ));
        }
    }
}

/// The advisories of `all` whose ids are not in `other`.
fn not_in(mut all: Vec<AdvisoryRef>, other: &[AdvisoryRef]) -> Vec<AdvisoryRef> {
    let other: HashSet<&str> = other.iter().map(|a| a.id.as_str()).collect();
    all.retain(|a| !other.contains(a.id.as_str()));
    all
}
