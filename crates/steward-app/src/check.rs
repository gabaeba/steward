//! The online check (ADR-019, ADR-022): what it would ask, the asking, and what came back for
//! each installed component. It runs only when the user starts it. [`plan`] contacts nothing
//! and lists every package name and installed version [`run`] may send; the only other things
//! `run` sends are versions and advisory ids the sources themselves returned.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::mpsc;

use anyhow::{Result, bail};
use serde::Serialize;
use steward_core::evidence::{AdvisoryRef, Evidence, EvidenceKind, Facts, Subject};
use steward_core::text::parse_utc;
use steward_core::version::{Scheme, compare};
use steward_core::{CapabilityStatus, Component, ScanReport, ecosystem};
use steward_discovery::langpkg::pep503;
use steward_discovery::unix::{APT_CANDIDATES, APT_ORIGINS};
use steward_online::fetch::Session;
use steward_online::parse::{self, OsvQuery};
use steward_online::{Source, Transport};
use steward_store::Store;

use crate::latest;
use crate::settings::Settings;

/// Queries per OSV batch. OSV accepts 1,000; smaller batches stay well inside the request
/// timeout (a batch with Ubuntu's kernel in it took 4 s).
const OSV_BATCH: usize = 100;
/// Pages followed per OSV query. Ubuntu's kernel has thousands of advisories, 1,000 a page.
const OSV_PAGES: usize = 30;
/// Advisory records read per check, at one per second. The next check reads the rest.
const MAX_ADVISORIES: usize = 40;
/// Answers nobody asked for again this long after they expired are deleted.
const KEEP_EXPIRED_MS: i64 = 90 * 24 * 3600 * 1000;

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

/// An installed component the check asks about.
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
    /// OSV's name for the ecosystem, when it covers it.
    osv: Option<String>,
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

/// Everything one host would be sent.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Disclosure {
    pub source: &'static str,
    pub title: &'static str,
    pub host: &'static str,
    /// Whether the check contacts the host at all. [`run`] obeys this.
    pub contacted: bool,
    pub asks: Vec<Ask>,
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

/// What is known about one component after a check.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ItemReport {
    pub environment: String,
    pub key: String,
    pub name: String,
    pub ecosystem: String,
    pub package: String,
    pub installed: String,
    /// A version newer than the installed one, and when its source published it.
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

    // Source → (ecosystem, package) → versions sent. Registries sort before OSV.
    let mut asks: BTreeMap<Source, BTreeMap<(String, String), BTreeSet<String>>> = BTreeMap::new();
    for (i, newer) in &items {
        if let Some(source) = i.registry.filter(|s| opts.on(*s)) {
            let key = (i.ecosystem.clone(), i.package.clone());
            asks.entry(source).or_default().entry(key).or_default();
        }
        if let Some(eco) = i.osv.as_ref().filter(|_| opts.on(Source::Osv)) {
            let versions = asks
                .entry(Source::Osv)
                .or_default()
                .entry((eco.clone(), i.package.clone()))
                .or_default();
            versions.insert(i.version.clone());
            versions.extend(i.newer_for_advisories(newer.as_deref()).map(str::to_string));
        }
    }
    let mut disclosures: Vec<Disclosure> = Vec::new();
    // Packages whose registry is asked: it can name a version OSV is then asked about.
    let mut may_change = HashSet::new();
    for (source, packages) in asks {
        let mut list = Vec::new();
        for ((ecosystem, package), versions) in packages {
            let questions: Vec<Question> = if source == Source::Osv {
                let q = |v: &String| osv_question(&ecosystem, &package, v);
                versions.iter().map(q).collect()
            } else {
                registry_question(source, &ecosystem, &package)
                    .into_iter()
                    .collect()
            };
            let mut fresh = !opts.refresh;
            for (url, subject) in &questions {
                fresh = fresh
                    && store
                        .evidence(url, subject)?
                        .is_some_and(|e| e.is_fresh(now_ms));
            }
            if source == Source::Osv {
                fresh = fresh && !may_change.contains(&(ecosystem.clone(), package.clone()));
            } else if !fresh && let Some(eco) = parse::osv_ecosystem(&ecosystem, None) {
                may_change.insert((eco, package.clone()));
            }
            list.push(Ask {
                ecosystem,
                package,
                versions: versions.into_iter().collect(),
                fresh,
            });
        }
        disclosures.push(Disclosure {
            source: source.id(),
            title: source.title(),
            host: source.host(),
            contacted: list.iter().any(|a| !a.fresh),
            asks: list,
        });
    }
    // The last check can have left advisory records to read.
    if let Some(osv) = disclosures
        .iter_mut()
        .find(|d| d.source == Source::Osv.id())
    {
        osv.contacted |= !wanted_advisories(store, &none, &items)?.is_empty();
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
    // Binaries of the Go distribution have no module to ask about.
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
        osv,
        missing: (!candidates_known)
            .then(|| "the scan could not read which updates are available".to_string()),
    })
}

fn registry_question(source: Source, ecosystem: &str, package: &str) -> Option<Question> {
    let url = parse::package_url(source, package)?;
    Some((url, Subject::new(ecosystem, package, "")))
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

/// Pairs each item with the version to compare its installed one with, when that is newer.
fn with_newer(
    store: &Store,
    failures: &Failures,
    opts: &CheckOptions,
    items: Vec<Item>,
) -> Result<Vec<(Item, Option<String>)>> {
    let newer = |i: &Item| -> Result<Option<String>> {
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
/// list hundreds of open ones) those the update fixes. OSV's `modified` time says whether a
/// stored record is current.
fn wanted_advisories(
    store: &Store,
    failures: &Failures,
    items: &[(Item, Option<String>)],
) -> Result<Vec<(Question, Option<Evidence>)>> {
    let (mut first, mut later) = (Vec::new(), Vec::new());
    for (i, newer) in items {
        let Some(eco) = &i.osv else { continue };
        let Ok((covering, _)) = listed(store, failures, (eco, &i.package, &i.version))? else {
            continue;
        };
        if i.registry.is_some() {
            first.extend(covering);
        } else if let Some(v) = i.newer_for_advisories(newer.as_deref())
            && let Ok((left, _)) = listed(store, failures, (eco, &i.package, v))?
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
    run.registries(plan)?;

    // The newer version decides what OSV is asked besides the installed one.
    let items = with_newer(run.store, &run.failures, opts, plan.items.clone())?;
    let mut unread = 0;
    let osv = plan
        .disclosures
        .iter()
        .find(|d| d.source == Source::Osv.id() && d.contacted);
    if let Some(osv) = osv {
        let mut session = Session::new(transport, Source::Osv);
        run.osv_queries(&mut session, osv, &items)?;
        unread = run.advisories(&mut session, &items)?;
        run.usage.push(usage(Source::Osv, &session));
    }
    let mut reports: Vec<ItemReport> = items
        .iter()
        .map(|(i, newer)| run.report(i, newer.as_deref()))
        .collect::<Result<_>>()?;
    let distributions = items.iter().map(|(i, _)| match i.registry {
        None => i.osv.as_deref(),
        Some(_) => None,
    });
    mark_uncovered_releases(&mut reports, distributions.collect());

    let now = transport.now_ms();
    run.store
        .delete_evidence_expired_before(now - KEEP_EXPIRED_MS)?;
    let mut usage = run.usage;
    usage.retain(|u| u.requests > 0);
    Ok(CheckReport {
        items: reports,
        usage,
        advisories_unread: unread,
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

/// Fetches a question's address, or confirms `stored` with the source. `read` turns a body
/// into facts and text.
fn get<T: Transport>(
    session: &mut Session<T>,
    (source, kind): (Source, EvidenceKind),
    (url, subject): &Question,
    stored: Option<Evidence>,
    read: impl FnOnce(&[u8]) -> Answer<(Facts, Option<String>)>,
) -> Answer<Evidence> {
    let (etag, modified) = stored.as_ref().map_or((None, None), |e| {
        (e.etag.as_deref(), e.last_modified.as_deref())
    });
    let r = session.fetch(url, None, etag, modified)?;
    let retrieved_at_ms = session.now_ms();
    let expires_at_ms = session.expires_at_ms(&r);
    if r.status == 304 {
        let stored = stored.ok_or("HTTP 304 without a stored answer")?;
        return Ok(Evidence {
            http_status: 304,
            etag: r.etag.or(stored.etag),
            last_modified: r.last_modified.or(stored.last_modified),
            retrieved_at_ms,
            expires_at_ms,
            ..stored
        });
    }
    let found = r.status == 200;
    let (facts, text) = if found {
        read(&r.body)?
    } else {
        (Facts::NotFound, None)
    };
    Ok(Evidence {
        id: 0,
        source: source.id().to_string(),
        kind,
        url: url.clone(),
        subject: subject.clone(),
        facts,
        text,
        http_status: r.status,
        content_sha256: r.body_sha256(),
        etag: r.etag.filter(|_| found),
        last_modified: r.last_modified.filter(|_| found),
        retrieved_at_ms,
        expires_at_ms,
    })
}

impl<T: Transport> Run<'_, T> {
    fn keep(&mut self, q: Question, r: Answer<Evidence>) -> Result<()> {
        match r {
            Ok(e) => self.store.save_evidence(&[e])?,
            Err(why) => {
                self.failures.insert(q, why);
            }
        }
        Ok(())
    }

    /// Asks every registry, one thread per host. Only this thread writes to the store.
    fn registries(&mut self, plan: &Plan) -> Result<()> {
        let mut asks: BTreeMap<Source, Vec<(Question, Option<Evidence>)>> = BTreeMap::new();
        for d in &plan.disclosures {
            let Some(source) = Source::parse(d.source).filter(|s| *s != Source::Osv) else {
                continue;
            };
            for a in d.asks.iter().filter(|a| !a.fresh) {
                let Some(q) = registry_question(source, &a.ecosystem, &a.package) else {
                    continue;
                };
                let stored = self.store.evidence(&q.0, &q.1)?;
                asks.entry(source).or_default().push((q, stored));
            }
        }
        let transport = self.transport;
        let (tx, rx) = mpsc::channel();
        std::thread::scope(|scope| {
            let mut threads = Vec::new();
            for (source, questions) in asks {
                let tx = tx.clone();
                threads.push(scope.spawn(move || {
                    let mut session = Session::new(transport, source);
                    for (q, stored) in questions {
                        let what = (source, EvidenceKind::ObservedFact);
                        let r = get(&mut session, what, &q, stored, |body| {
                            Ok((parse::releases(source, body)?, None))
                        });
                        // The receiver is gone when storing an answer failed.
                        if tx.send((q, r)).is_err() {
                            break;
                        }
                    }
                    usage(source, &session)
                }));
            }
            drop(tx);
            for (q, r) in rx {
                self.keep(q, r)?;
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
            let Some(eco) = &i.osv else { continue };
            if !listed.contains(&(eco.as_str(), i.package.as_str())) {
                continue;
            }
            let newer = i.newer_for_advisories(newer.as_deref());
            for v in [Some(i.version.as_str()), newer].into_iter().flatten() {
                let (url, subject) = osv_question(eco, &i.package, v);
                let stored = self.store.evidence(&url, &subject)?;
                if self.opts.refresh || stored.is_none_or(|e| !e.is_fresh(now)) {
                    subjects.insert(subject);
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
        for (q, stored) in wanted.into_iter().take(MAX_ADVISORIES) {
            let what = (Source::Osv, EvidenceKind::VendorClaim);
            let r = get(session, what, &q, stored, parse::osv_advisory);
            left -= usize::from(r.is_ok());
            self.keep(q, r)?;
        }
        Ok(left)
    }

    fn report(&self, i: &Item, newer: Option<&str>) -> Result<ItemReport> {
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
        let Some(eco) = &i.osv else {
            out.missing
                .push("no advisory source covers this distribution".into());
            return Ok(out);
        };
        if !self.opts.on(Source::Osv) {
            out.missing.push(off(Source::Osv));
            return Ok(out);
        }
        let listed = |v: &str| listed(self.store, &self.failures, (eco, &i.package, v));
        match listed(&i.version)? {
            Err(why) => out.missing.push(why),
            Ok((covering, id)) => {
                out.evidence.push(id);
                out.advisories = Some(covering.iter().map(|a| a.id.clone()).collect());
                if let Some(v) = i.newer_for_advisories(newer) {
                    match listed(v)? {
                        Err(why) => out.missing.push(why),
                        Ok((left, id)) => {
                            out.evidence.push(id);
                            let fixed = not_in(covering, &left);
                            out.fixed_by_newer = Some(fixed.into_iter().map(|a| a.id).collect());
                        }
                    }
                }
            }
        }
        Ok(out)
    }
}

impl Item {
    /// The newer version in the terms advisories use, when that is known.
    fn newer_for_advisories<'a>(&'a self, newer: Option<&'a str>) -> Option<&'a str> {
        if self.registry.is_some() {
            newer
        } else {
            self.candidate_for_advisories.as_deref()
        }
    }
}

impl ItemReport {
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
